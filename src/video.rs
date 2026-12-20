#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::fs::OpenOptions;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{
        self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError,
    };
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

    pub use super::{DecodedFrame, Message, OutputSize};

    pub struct Decoder {
        frames: Receiver<Message>,
        first_frame: Option<DecodedFrame>,
        stop: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
        temp_file: PathBuf,
    }

/// Ancho×alto nativos (ffprobe ligero). Preferir [`Decoder::start`] con
/// [`OutputSize::Source`] en el hot path para no escribir el temp dos veces.
pub fn probe_size(data: &[u8]) -> Result<(u32, u32), String> {
    let temp_file = create_temp_video(data)?;
    let result = probe_file(&temp_file);
    if let Err(e) = std::fs::remove_file(&temp_file)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("cannot remove temporary video {}: {e}", temp_file.display());
    }
    result
}

fn probe_file(path: &PathBuf) -> Result<(u32, u32), String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-probesize",
            "32768",
            "-analyzeduration",
            "0",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0:s=x",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("cannot start ffprobe: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "ffprobe failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim();
    let (w, h) = text
        .split_once('x')
        .ok_or_else(|| format!("ffprobe returned no width×height: {text:?}"))?;
    let width: u32 = w
        .trim()
        .parse()
        .map_err(|_| format!("ffprobe width is not a number: {w:?}"))?;
    let height: u32 = h
        .trim()
        .parse()
        .map_err(|_| format!("ffprobe height is not a number: {h:?}"))?;
    if width == 0 || height == 0 {
        return Err(format!(
            "ffprobe reported empty video size {width}x{height}"
        ));
    }
    Ok((width, height))
}

impl Decoder {
    /// Escribe el asset una sola vez, resuelve tamaño, arranca ffmpeg y espera el 1.er frame.
    /// Devuelve `(decoder, width, height)` de los frames RGBA.
    pub fn start(data: &[u8], size: OutputSize, repeat: bool) -> Result<(Self, u32, u32), String> {
        let temp_file = create_temp_video(data)?;
        let (width, height, do_scale) = match size {
            OutputSize::Exact(width, height) => {
                if width == 0 || height == 0 {
                    let _ = std::fs::remove_file(&temp_file);
                    return Err("video output size must be nonzero".into());
                }
                (width, height, true)
            }
            OutputSize::KnownNative(width, height) => {
                if width == 0 || height == 0 {
                    let _ = std::fs::remove_file(&temp_file);
                    return Err("video output size must be nonzero".into());
                }
                (width, height, false)
            }
            OutputSize::Source => match probe_file(&temp_file) {
                Ok((w, h)) => (w, h, false),
                Err(e) => {
                    let _ = std::fs::remove_file(&temp_file);
                    return Err(e);
                }
            },
        };
        let frame_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|size| size.checked_mul(4))
            .ok_or_else(|| {
                let _ = std::fs::remove_file(&temp_file);
                "video output size is too large".to_string()
            })?;
        let (sender, frames) = mpsc::sync_channel(2);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread_file = temp_file.clone();
        let worker = thread::Builder::new()
            .name("livenyan-video".into())
            .spawn(move || {
                decode_frames(
                    &thread_file,
                    width,
                    height,
                    frame_bytes,
                    repeat,
                    do_scale,
                    sender,
                    thread_stop,
                );
                if let Err(e) = std::fs::remove_file(&thread_file)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    log::warn!(
                        "cannot remove temporary video {}: {e}",
                        thread_file.display()
                    );
                }
            })
            .map_err(|e| {
                let _ = std::fs::remove_file(&temp_file);
                format!("cannot start video decoder thread: {e}")
            })?;
        let mut decoder = Self {
            frames,
            first_frame: None,
            stop,
            worker: Some(worker),
            temp_file,
        };
        match decoder.frames.recv_timeout(Duration::from_secs(5)) {
            Ok(Message::Frame(frame)) => decoder.first_frame = Some(frame),
            Ok(Message::Finished(Err(error))) => return Err(error),
            Ok(Message::Finished(Ok(()))) => {
                return Err("video ended before producing its first frame".into());
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                return Err("timed out waiting for the first decoded video frame".into());
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err("video decoder stopped before producing its first frame".into());
            }
        }
        Ok((decoder, width, height))
    }

    pub fn try_recv(&mut self) -> Result<Message, TryRecvError> {
        match self.first_frame.take() {
            Some(frame) => Ok(Message::Frame(frame)),
            None => self.frames.try_recv(),
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            log::warn!("video decoder thread panicked");
        }
        if let Err(e) = std::fs::remove_file(&self.temp_file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!(
                "cannot remove temporary video {}: {e}",
                self.temp_file.display()
            );
        }
    }
}

fn create_temp_video(data: &[u8]) -> Result<PathBuf, String> {
    for _ in 0..16 {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("livenyan-{}-{id}.wmv", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(data) {
                    let _ = std::fs::remove_file(&path);
                    return Err(format!(
                        "cannot write temporary video {}: {e}",
                        path.display()
                    ));
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "cannot create temporary video {}: {e}",
                    path.display()
                ));
            }
        }
    }
    Err("cannot allocate a unique temporary video path".into())
}

fn decode_frames(
    path: &PathBuf,
    width: u32,
    height: u32,
    frame_bytes: usize,
    repeat: bool,
    scale: bool,
    sender: SyncSender<Message>,
    stop: Arc<AtomicBool>,
) {
    let mut command = Command::new("ffmpeg");
    command.args([
        "-hide_banner",
        "-loglevel",
        "info",
        "-nostdin",
        "-probesize",
        "32768",
        "-analyzeduration",
        "0",
    ]);
    if repeat {
        command.args(["-stream_loop", "-1"]);
    }
    // Nativo: solo conversión de pixel format (más barato que scale+pad).
    let filter = if scale {
        format!(
            "scale={width}:{height}:force_original_aspect_ratio=decrease:flags=fast_bilinear,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,format=rgba,showinfo"
        )
    } else {
        "format=rgba,showinfo".into()
    };
    command
        .arg("-i")
        .arg(path)
        .args([
            "-an",
            "-sn",
            "-dn",
            "-vf",
            &filter,
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            let _ = send_message(
                &sender,
                Message::Finished(Err(format!("cannot start ffmpeg: {e}"))),
                &stop,
            );
            return;
        }
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = send_message(
            &sender,
            Message::Finished(Err("ffmpeg did not provide video frames".into())),
            &stop,
        );
        return;
    };
    let (pts_sender, pts_receiver) = mpsc::channel();
    let stderr = child
        .stderr
        .take()
        .map(|pipe| thread::spawn(move || read_frame_pts(pipe, pts_sender)));

    let mut error = None;
    let mut previous_frame: Option<Arc<[u8]>> = None;
    loop {
        if stop.load(Ordering::Acquire) {
            let _ = child.kill();
            break;
        }
        let mut frame = vec![0; frame_bytes];
        match stdout.read_exact(&mut frame) {
            Ok(()) => {
                let pts_seconds = match pts_receiver.recv_timeout(Duration::from_secs(5)) {
                    Ok(pts) => pts,
                    Err(RecvTimeoutError::Timeout) => {
                        error = Some("timed out waiting for decoded video timestamp".into());
                        let _ = child.kill();
                        break;
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        error = Some("ffmpeg did not report a timestamp for a video frame".into());
                        let _ = child.kill();
                        break;
                    }
                };
                let frame: Arc<[u8]> = Arc::from(frame);
                let duplicate = previous_frame.as_deref() == Some(frame.as_ref());
                previous_frame = Some(Arc::clone(&frame));
                if !send_message(
                    &sender,
                    Message::Frame(DecodedFrame {
                        pixels: frame,
                        pts_seconds,
                        duplicate,
                    }),
                    &stop,
                ) {
                    let _ = child.kill();
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => {
                error = Some(format!("cannot read decoded video frame: {e}"));
                break;
            }
        }
    }
    let status = child.wait();
    let stderr = stderr
        .and_then(|reader| reader.join().ok())
        .and_then(Result::ok)
        .unwrap_or_default();
    if stop.load(Ordering::Acquire) {
        return;
    }
    let result = match (error, status) {
        (Some(e), _) => Err(e),
        (None, Ok(status)) if status.success() => Ok(()),
        (None, Ok(status)) => Err(format!("ffmpeg exited with {status}: {}", stderr.trim())),
        (None, Err(e)) => Err(format!("cannot wait for ffmpeg: {e}")),
    };
    let _ = send_message(&sender, Message::Finished(result), &stop);
}

fn read_frame_pts<R: Read>(pipe: R, sender: Sender<f64>) -> Result<String, String> {
    const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;
    let mut output = String::new();
    for line in BufReader::new(pipe).lines() {
        let line = line.map_err(|e| format!("cannot read ffmpeg diagnostics: {e}"))?;
        if let Some(pts) = parse_showinfo_pts(&line) {
            sender
                .send(pts)
                .map_err(|_| "video decoder stopped while reading timestamps".to_string())?;
        }
        if line.contains("Parsed_showinfo") {
            continue;
        }
        output.push_str(&line);
        output.push('\n');
        if output.len() > MAX_DIAGNOSTIC_BYTES {
            let excess = output.len() - MAX_DIAGNOSTIC_BYTES;
            let truncate_at = output
                .char_indices()
                .find_map(|(index, _)| (index >= excess).then_some(index))
                .unwrap_or(output.len());
            output.drain(..truncate_at);
        }
    }
    Ok(output)
}

pub(super) fn parse_showinfo_pts(line: &str) -> Option<f64> {
    let (_, value) = line.split_once("pts_time:")?;
    let value = value.split_whitespace().next()?;
    let pts = value.parse::<f64>().ok()?;
    pts.is_finite().then_some(pts)
}

fn send_message(sender: &SyncSender<Message>, mut message: Message, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        match sender.try_send(message) {
            Ok(()) => return true,
            Err(TrySendError::Full(returned)) => {
                message = returned;
                thread::sleep(Duration::from_millis(5));
            }
            Err(TrySendError::Disconnected(_)) => return false,
        }
    }
}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedVideoEntry {
    pub key: String,
    pub output: String,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub has_audio: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DerivedVideoCatalog {
    entries: std::collections::HashMap<String, DerivedVideoEntry>,
}

impl DerivedVideoCatalog {
    pub fn normalize_key(path: &str) -> String {
        let mut s = path.replace('\\', "/");
        while let Some(rest) = s.strip_prefix("./") {
            s = rest.to_string();
        }
        s.to_lowercase()
    }

    pub fn from_entries(entries: Vec<DerivedVideoEntry>) -> Result<Self, String> {
        let mut map = std::collections::HashMap::with_capacity(entries.len());
        for mut entry in entries {
            let key = Self::normalize_key(&entry.key);
            if key.is_empty() || entry.output.trim().is_empty() {
                return Err("derived video entry has empty key or output".into());
            }
            if entry.width == 0 || entry.height == 0 {
                return Err(format!("derived video {key:?} has invalid dimensions"));
            }
            entry.key = key.clone();
            if map.insert(key.clone(), entry).is_some() {
                return Err(format!("duplicate derived video key: {key:?}"));
            }
        }
        Ok(Self { entries: map })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn get(&self, key: &str) -> Option<&DerivedVideoEntry> {
        self.entries.get(&Self::normalize_key(key))
    }

    pub fn resolve(&self, name: &str, exts: &[&str]) -> Option<&DerivedVideoEntry> {
        if name.is_empty() || self.entries.is_empty() {
            return None;
        }
        if let Some(found) = self.get(name) {
            return Some(found);
        }
        for ext in exts {
            if let Some(found) = self.get(&format!("{name}{ext}")) {
                return Some(found);
            }
        }
        if !name.contains(['\\', '/']) {
            let prefixed = format!("movie/{name}");
            if let Some(found) = self.get(&prefixed) {
                return Some(found);
            }
            for ext in exts {
                if let Some(found) = self.get(&format!("{prefixed}{ext}")) {
                    return Some(found);
                }
            }
        }
        None
    }
}

/// Control commands emitted by the VM for host-managed browser `<video>` playback.
#[derive(Debug, Clone, PartialEq)]
pub enum VideoCommand {
    Play {
        id: u32,
        output: String,
        repeat: bool,
        volume: f32,
        paused: bool,
    },
    Stop {
        id: u32,
    },
    StopAll,
    SetPaused {
        id: u32,
        paused: bool,
    },
    SetVolume {
        id: u32,
        volume: f32,
    },
    SetRepeat {
        id: u32,
        repeat: bool,
    },
}

#[derive(Debug)]
pub enum Message {
    Frame(DecodedFrame),
    Finished(Result<(), String>),
}

#[derive(Debug)]
pub struct DecodedFrame {
    pub pixels: std::sync::Arc<[u8]>,
    pub pts_seconds: f64,
    pub duplicate: bool,
}

/// Tamaño de salida del decoder.
pub enum OutputSize {
    /// Escalar/pad a este tamaño (tests / override explícito).
    Exact(u32, u32),
    /// Probe + frames a tamaño nativo (sin scale).
    Source,
    /// Tamaño nativo ya conocido (sin probe ni scale).
    KnownNative(u32, u32),
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{Decoder, probe_size};
#[cfg(all(test, not(target_arch = "wasm32")))]
use native::parse_showinfo_pts;

#[cfg(target_arch = "wasm32")]
pub fn probe_size(_data: &[u8]) -> Result<(u32, u32), String> {
    Err("external video probe (ffprobe) is not supported in browser".into())
}

#[cfg(target_arch = "wasm32")]
pub struct Decoder {
    finished: bool,
}

#[cfg(target_arch = "wasm32")]
impl Decoder {
    pub fn start(
        _data: &[u8],
        size: OutputSize,
        _repeat: bool,
    ) -> Result<(Self, u32, u32), String> {
        log::warn!("external video playback (ffmpeg) is not supported in browser; skipping movie");
        let (w, h) = match size {
            OutputSize::Exact(w, h) | OutputSize::KnownNative(w, h) if w > 0 && h > 0 => (w, h),
            _ => (0, 0),
        };
        Ok((Self { finished: false }, w, h))
    }

    pub fn try_recv(&mut self) -> Result<Message, std::sync::mpsc::TryRecvError> {
        if !self.finished {
            self.finished = true;
            Ok(Message::Finished(Ok(())))
        } else {
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{Decoder, Message, OutputSize};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn decoder_emits_scaled_rgba_frames() {
        if Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
        {
            eprintln!("ffmpeg is unavailable; skipping decoder integration test");
            return;
        }
        let path =
            std::env::temp_dir().join(format!("livenyan-video-test-{}.mkv", std::process::id()));
        let result = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=16x16:r=2:d=1",
                "-c:v",
                "ffv1",
                "-y",
            ])
            .arg(&path)
            .output()
            .expect("generate test video");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let data = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        let (mut decoder, w, h) = Decoder::start(&data, OutputSize::Exact(8, 8), false).unwrap();
        assert_eq!((w, h), (8, 8));
        let Message::Frame(frame) = decoder.try_recv().unwrap() else {
            panic!("decoder did not provide its prefetched first frame");
        };
        assert_eq!(frame.pixels.len(), 8 * 8 * 4);
        assert!(frame.pts_seconds.is_finite());
        assert!(!frame.duplicate);

        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match decoder.try_recv() {
                Ok(Message::Frame(next)) => {
                    assert!(next.pts_seconds > frame.pts_seconds);
                    assert!((next.pts_seconds - frame.pts_seconds - 0.5).abs() < 0.02);
                    assert!(next.duplicate);
                    break;
                }
                Ok(Message::Finished(result)) => {
                    panic!("video ended before the repeated output frame: {result:?}");
                }
                Err(std::sync::mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("timed out waiting for the next video frame: {error}"),
            }
        }
    }

    #[test]
    fn decoder_source_size_skips_rescale() {
        if Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
            || Command::new("ffprobe")
                .arg("-version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_err()
        {
            eprintln!("ffmpeg/ffprobe unavailable; skipping source-size test");
            return;
        }
        let path =
            std::env::temp_dir().join(format!("livenyan-video-src-{}.mkv", std::process::id()));
        let result = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:s=12x10:r=1:d=0.5",
                "-c:v",
                "ffv1",
                "-y",
            ])
            .arg(&path)
            .output()
            .expect("generate source-size test video");
        assert!(result.status.success());
        let data = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let (mut decoder, w, h) = Decoder::start(&data, OutputSize::Source, false).unwrap();
        assert_eq!((w, h), (12, 10));
        let Message::Frame(frame) = decoder.try_recv().unwrap() else {
            panic!("expected first frame");
        };
        assert_eq!(frame.pixels.len(), 12 * 10 * 4);
    }

    #[test]
    fn parses_ffmpeg_showinfo_timestamps() {
        assert_eq!(
            super::parse_showinfo_pts("[Parsed_showinfo_3] n: 1 pts: 3000 pts_time:0.033333"),
            Some(0.033333)
        );
        assert_eq!(
            super::parse_showinfo_pts("[Parsed_showinfo_3] config in time_base: 1/30"),
            None
        );
    }

    #[test]
    fn probe_size_reads_native_dimensions() {
        if Command::new("ffprobe")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
        {
            eprintln!("ffprobe is unavailable; skipping probe_size test");
            return;
        }
        let path =
            std::env::temp_dir().join(format!("livenyan-probe-test-{}.mkv", std::process::id()));
        let result = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=24x18:r=1:d=0.5",
                "-c:v",
                "ffv1",
                "-y",
            ])
            .arg(&path)
            .output()
            .expect("generate probe test video");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let data = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(super::probe_size(&data).unwrap(), (24, 18));
    }

    #[test]
    fn derived_video_catalog_normalizes_and_resolves_paths() {
        use super::{DerivedVideoCatalog, DerivedVideoEntry};

        let catalog = DerivedVideoCatalog::from_entries(vec![DerivedVideoEntry {
            key: "./MOVIE\\タイトル2.WMV".into(),
            output: ".retrom/media/livemaker/clip-0001-a1b2c3d4e5f6.mp4".into(),
            width: 800,
            height: 600,
            duration_ms: 12340,
            has_audio: true,
        }])
        .unwrap();

        assert_eq!(catalog.len(), 1);
        assert_eq!(
            catalog.get("movie/タイトル2.wmv").unwrap().output,
            ".retrom/media/livemaker/clip-0001-a1b2c3d4e5f6.mp4"
        );
        assert_eq!(
            catalog
                .resolve("MOVIE\\タイトル2", &[".wmv", ".avi", ".mpg"])
                .unwrap()
                .width,
            800
        );
        assert_eq!(
            catalog
                .resolve("タイトル2.wmv", &[".wmv", ".avi", ".mpg"])
                .unwrap()
                .height,
            600
        );
        assert!(catalog.resolve("unknown.wmv", &[".wmv"]).is_none());

        // Reject duplicate keys and zero dimensions.
        assert!(
            DerivedVideoCatalog::from_entries(vec![
                DerivedVideoEntry {
                    key: "movie/a.wmv".into(),
                    output: ".retrom/media/livemaker/clip-0001.mp4".into(),
                    width: 640,
                    height: 480,
                    duration_ms: 1000,
                    has_audio: false,
                },
                DerivedVideoEntry {
                    key: "MOVIE\\a.wmv".into(),
                    output: ".retrom/media/livemaker/clip-0002.mp4".into(),
                    width: 640,
                    height: 480,
                    duration_ms: 1000,
                    has_audio: false,
                },
            ])
            .is_err()
        );
        assert!(
            DerivedVideoCatalog::from_entries(vec![DerivedVideoEntry {
                key: "movie/bad.wmv".into(),
                output: ".retrom/media/livemaker/clip-0001.mp4".into(),
                width: 0,
                height: 480,
                duration_ms: 0,
                has_audio: false,
            }])
            .is_err()
        );
    }
}
