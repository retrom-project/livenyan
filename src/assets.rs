//! Caché de recursos con pool de hilos: decodifica GAL/audio/LSB en segundo plano
//! y hace prefetch de lo que el script va a necesitar.

use crate::archive::GameData;
use crate::clock::Instant;
use crate::gal;
use crate::lsb::Lsb;
#[cfg(feature = "desktop")]
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(feature = "desktop")]
use std::sync::Condvar;

/// PCM entrelazado i16.
#[derive(Debug)]
pub struct Pcm {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}

/// Parsed Standard MIDI File (`MThd`) ready for streaming synthesis via `rustysynth`.
pub struct MidiAsset {
    pub file: Arc<rustysynth::MidiFile>,
    pub raw_bytes: usize,
}

impl MidiAsset {
    /// Total duration of the MIDI sequence in milliseconds.
    pub fn duration_ms(&self) -> f64 {
        let len = self.file.get_length();
        if len.is_finite() && len > 0.0 {
            len * 1000.0
        } else {
            0.0
        }
    }
}

#[derive(Clone)]
pub enum Asset {
    Image(Arc<gal::Image>),
    Sound(Arc<Pcm>),
    Midi(Arc<MidiAsset>),
    Script(Arc<Lsb>),
    Bytes(Arc<Vec<u8>>),
    Failed(Arc<str>),
}

impl Asset {
    fn bytes(&self) -> usize {
        match self {
            Asset::Image(i) => i.rgba.len(),
            Asset::Sound(p) => p.samples.len() * 2,
            Asset::Midi(m) => m.raw_bytes,
            Asset::Script(_) => 64 * 1024,
            Asset::Bytes(b) => b.len(),
            Asset::Failed(_) => 0,
        }
    }
}

enum Slot {
    Pending,
    Ready(Asset, u64),
}

#[derive(Default)]
pub struct Stats {
    pub decoded: AtomicUsize,
    pub decode_us: AtomicUsize,
    pub prefetch_hits: AtomicUsize,
    pub sync_loads: AtomicUsize,
}

struct Shared {
    data: Arc<GameData>,
    slots: Mutex<(HashMap<String, Slot>, u64, usize)>, // (slots, reloj LRU, bytes)
    #[cfg(feature = "desktop")]
    cv: Condvar,
    stats: Stats,
    cap_bytes: usize,
}

pub struct Assets {
    sh: Arc<Shared>,
    #[cfg(feature = "desktop")]
    urgent: Sender<String>,
    #[cfg(feature = "desktop")]
    prefetch: Sender<String>,
}

pub const IMAGE_EXTS: &[&str] = &[".gal", ".png", ".jpg", ".bmp"];
pub const SOUND_EXTS: &[&str] = &[".ogg", ".wav", ".mp3", ".mid", ".midi"];
pub const ALL_EXTS: &[&str] = &[
    ".gal", ".png", ".jpg", ".bmp", ".ogg", ".wav", ".mp3", ".mid", ".midi", ".lsb",
];

fn ext(name: &str) -> String {
    name.rsplit('.').next().unwrap_or("").to_ascii_lowercase()
}

pub fn decode(data: &GameData, name: &str) -> Asset {
    let raw = match data.read(name) {
        Ok(r) => r,
        Err(e) => return Asset::Failed(e.to_string().into()),
    };
    let fail = |e: String| Asset::Failed(format!("{name}: {e}").into());
    match ext(name).as_str() {
        "gal" | "png" | "jpg" | "jpeg" | "bmp" => {
            log::debug!("decoding image {name} ({} bytes)", raw.len());
            match gal::decode_any(&raw) {
                Ok(i) => {
                    log::debug!(
                        "decoded image {name}: {}x{}, {} frame(s), delays {:?}",
                        i.w,
                        i.h,
                        i.frames.len() + 1,
                        i.delays
                    );
                    Asset::Image(Arc::new(i))
                }
                Err(e) => fail(e.to_string()),
            }
        }
        "wav" => decode_wav(&raw)
            .map(|p| Asset::Sound(Arc::new(p)))
            .unwrap_or_else(fail),
        "ogg" => decode_ogg(&raw)
            .map(|p| Asset::Sound(Arc::new(p)))
            .unwrap_or_else(fail),
        "mp3" => decode_mp3(&raw)
            .map(|p| Asset::Sound(Arc::new(p)))
            .unwrap_or_else(fail),
        "mid" | "midi" => decode_midi(&raw)
            .map(|m| Asset::Midi(Arc::new(m)))
            .unwrap_or_else(fail),
        "lsb" => match Lsb::parse(name, &raw) {
            Ok(l) => Asset::Script(Arc::new(l)),
            Err(e) => fail(e.0),
        },
        _ => Asset::Bytes(Arc::new(raw)),
    }
}

fn decode_wav(d: &[u8]) -> Result<Pcm, String> {
    let r = hound::WavReader::new(Cursor::new(d)).map_err(|e| e.to_string())?;
    let spec = r.spec();
    let samples: Vec<i16> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 8) => r
            .into_samples::<i8>()
            .map(|s| s.map(|sample| (sample as i16) << 8))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?,
        (hound::SampleFormat::Int, 16) => r
            .into_samples::<i16>()
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?,
        (hound::SampleFormat::Int, b) => r
            .into_samples::<i32>()
            .map(|s| s.map(|sample| (sample >> (b - 16)) as i16))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?,
        (hound::SampleFormat::Float, _) => r
            .into_samples::<f32>()
            .map(|s| s.map(|sample| (sample.clamp(-1.0, 1.0) * 32767.0) as i16))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?,
    };
    Ok(Pcm {
        rate: spec.sample_rate,
        channels: spec.channels,
        samples,
    })
}

fn decode_ogg(d: &[u8]) -> Result<Pcm, String> {
    let mut r =
        lewton::inside_ogg::OggStreamReader::new(Cursor::new(d)).map_err(|e| e.to_string())?;
    let rate = r.ident_hdr.audio_sample_rate;
    let channels = r.ident_hdr.audio_channels as u16;
    let mut samples = Vec::new();
    while let Some(p) = r.read_dec_packet_itl().map_err(|e| e.to_string())? {
        samples.extend_from_slice(&p);
    }
    Ok(Pcm {
        rate,
        channels,
        samples,
    })
}

fn decode_mp3(d: &[u8]) -> Result<Pcm, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let mss = MediaSourceStream::new(Box::new(Cursor::new(d.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| "mp3 contains no audio tracks".to_string())?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| e.to_string())?;

    let mut rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut channels = track
        .codec_params
        .channels
        .map(|c| c.count() as u16)
        .unwrap_or(0);
    let mut samples = Vec::new();
    let mut sample_buf: Option<SampleBuffer<i16>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                if rate == 0 {
                    rate = spec.rate;
                }
                if channels == 0 {
                    channels = spec.channels.count() as u16;
                }
                let buf = sample_buf.get_or_insert_with(|| {
                    SampleBuffer::<i16>::new(decoded.capacity() as u64, spec)
                });
                buf.copy_interleaved_ref(decoded);
                samples.extend_from_slice(buf.samples());
            }
            Err(Error::DecodeError(_)) => continue,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    if rate == 0 || channels == 0 || samples.is_empty() {
        return Err("mp3 produced no PCM samples".into());
    }
    Ok(Pcm {
        rate,
        channels,
        samples,
    })
}

pub(crate) fn decode_midi(d: &[u8]) -> Result<MidiAsset, String> {
    let mut cursor = Cursor::new(d);
    let file = rustysynth::MidiFile::new(&mut cursor).map_err(|e| e.to_string())?;
    Ok(MidiAsset {
        file: Arc::new(file),
        raw_bytes: d.len(),
    })
}

impl Assets {
    #[cfg(feature = "desktop")]
    pub fn new(data: Arc<GameData>, threads: usize, cache_mb: usize) -> Self {
        let sh = Arc::new(Shared {
            data,
            slots: Mutex::new((HashMap::new(), 0, 0)),
            cv: Condvar::new(),
            stats: Stats::default(),
            cap_bytes: cache_mb * 1024 * 1024,
        });
        let (utx, urx) = unbounded::<String>();
        let (ptx, prx) = unbounded::<String>();
        for i in 0..threads.max(1) {
            let sh = sh.clone();
            let (urx, prx): (Receiver<String>, Receiver<String>) = (urx.clone(), prx.clone());
            std::thread::Builder::new()
                .name(format!("livenyan-dec{i}"))
                .spawn(move || worker(sh, urx, prx))
                .expect("spawn decoder");
        }
        Self {
            sh,
            urgent: utx,
            prefetch: ptx,
        }
    }

    #[cfg(not(feature = "desktop"))]
    pub fn new(data: Arc<GameData>, _threads: usize, cache_mb: usize) -> Self {
        let sh = Arc::new(Shared {
            data,
            slots: Mutex::new((HashMap::new(), 0, 0)),
            stats: Stats::default(),
            cap_bytes: cache_mb * 1024 * 1024,
        });
        Self { sh }
    }

    pub fn data(&self) -> &Arc<GameData> {
        &self.sh.data
    }

    pub fn stats(&self) -> &Stats {
        &self.sh.stats
    }

    #[cfg(feature = "desktop")]
    fn enqueue(&self, name: &str, urgent: bool) {
        let mut g = self.sh.slots.lock().unwrap();
        if g.0.contains_key(name) {
            return;
        }
        g.0.insert(name.to_string(), Slot::Pending);
        drop(g);
        let _ = if urgent {
            self.urgent.send(name.to_string())
        } else {
            self.prefetch.send(name.to_string())
        };
    }

    /// Pide decodificar en segundo plano (no bloquea). `name` debe ser canónico.
    pub fn prefetch(&self, name: &str) {
        #[cfg(feature = "desktop")]
        self.enqueue(name, false);
        #[cfg(not(feature = "desktop"))]
        let _ = name;
    }

    /// Igual que prefetch pero con prioridad.
    pub fn request(&self, name: &str) {
        #[cfg(feature = "desktop")]
        self.enqueue(name, true);
        #[cfg(not(feature = "desktop"))]
        let _ = name;
    }

    /// Devuelve el recurso si ya está listo (no bloquea en desktop; en Web/single-thread decodifica bajo demanda).
    pub fn try_get(&self, name: &str) -> Option<Asset> {
        #[cfg(feature = "desktop")]
        {
            let mut g = self.sh.slots.lock().unwrap();
            g.1 += 1;
            let clock = g.1;
            match g.0.get_mut(name) {
                Some(Slot::Ready(a, t)) => {
                    *t = clock;
                    Some(a.clone())
                }
                Some(Slot::Pending) => None,
                None => {
                    drop(g);
                    self.request(name);
                    None
                }
            }
        }
        #[cfg(not(feature = "desktop"))]
        {
            Some(self.get(name))
        }
    }

    /// Obtiene el recurso; si nadie lo está decodificando lo decodifica en este hilo.
    pub fn get(&self, name: &str) -> Asset {
        let mut g = self.sh.slots.lock().unwrap();
        loop {
            g.1 += 1;
            let clock = g.1;
            match g.0.get_mut(name) {
                Some(Slot::Ready(a, t)) => {
                    *t = clock;
                    self.sh.stats.prefetch_hits.fetch_add(1, Ordering::Relaxed);
                    return a.clone();
                }
                #[cfg(feature = "desktop")]
                Some(Slot::Pending) => {
                    g = self.sh.cv.wait(g).unwrap();
                }
                #[cfg(not(feature = "desktop"))]
                Some(Slot::Pending) => {
                    drop(g);
                    self.sh.stats.sync_loads.fetch_add(1, Ordering::Relaxed);
                    let a = timed_decode(&self.sh, name);
                    store(&self.sh, name, a.clone());
                    return a;
                }
                None => {
                    g.0.insert(name.to_string(), Slot::Pending);
                    drop(g);
                    self.sh.stats.sync_loads.fetch_add(1, Ordering::Relaxed);
                    let a = timed_decode(&self.sh, name);
                    store(&self.sh, name, a.clone());
                    return a;
                }
            }
        }
    }

    pub fn script(&self, name: &str) -> Option<Arc<Lsb>> {
        match self.get(name) {
            Asset::Script(s) => Some(s),
            Asset::Failed(e) => {
                log::error!("{e}");
                None
            }
            _ => None,
        }
    }
}

fn timed_decode(sh: &Shared, name: &str) -> Asset {
    let t = Instant::now();
    let a = decode(&sh.data, name);
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    sh.stats.decoded.fetch_add(1, Ordering::Relaxed);
    sh.stats
        .decode_us
        .fetch_add(t.elapsed().as_micros() as usize, Ordering::Relaxed);
    match &a {
        Asset::Failed(e) => log::warn!("decode failed: {e}"),
        Asset::Script(script) => log::info!(
            "load script {name}: {} commands in {ms:.1} ms",
            script.commands.len()
        ),
        Asset::Image(image) => log::info!(
            "load image {name}: {}x{}, {} frame(s) in {ms:.1} ms",
            image.w,
            image.h,
            image.frames.len() + 1
        ),
        Asset::Sound(pcm) => log::info!(
            "load sound {name}: {} Hz, {} ch, {} samples in {ms:.1} ms",
            pcm.rate,
            pcm.channels,
            pcm.samples.len()
        ),
        Asset::Midi(midi) => log::info!(
            "load midi {name}: {:.1} ms ({} bytes) in {ms:.1} ms",
            midi.duration_ms(),
            midi.raw_bytes
        ),
        Asset::Bytes(bytes) => {
            log::info!("load resource {name}: {} bytes in {ms:.1} ms", bytes.len())
        }
    }
    a
}

fn store(sh: &Shared, name: &str, a: Asset) {
    let mut g = sh.slots.lock().unwrap();
    g.1 += 1;
    let clock = g.1;
    g.2 += a.bytes();
    g.0.insert(name.to_string(), Slot::Ready(a, clock));
    // Expulsión LRU aproximada si superamos el límite (nunca scripts)
    if g.2 > sh.cap_bytes {
        let mut v: Vec<(u64, String, usize)> =
            g.0.iter()
                .filter_map(|(k, s)| match s {
                    Slot::Ready(a, t) if !matches!(a, Asset::Script(_)) => {
                        Some((*t, k.clone(), a.bytes()))
                    }
                    _ => None,
                })
                .collect();
        v.sort();
        for (_, k, b) in v {
            if g.2 <= sh.cap_bytes * 3 / 4 {
                break;
            }
            g.0.remove(&k);
            g.2 -= b;
        }
    }
    drop(g);
    #[cfg(feature = "desktop")]
    sh.cv.notify_all();
}

#[cfg(feature = "desktop")]
fn worker(sh: Arc<Shared>, urgent: Receiver<String>, prefetch: Receiver<String>) {
    loop {
        let name = match urgent.try_recv() {
            Ok(n) => n,
            Err(_) => crossbeam_channel::select! {
                recv(urgent) -> n => match n { Ok(n) => n, Err(_) => return },
                recv(prefetch) -> n => match n { Ok(n) => n, Err(_) => return },
            },
        };
        let a = timed_decode(&sh, &name);
        store(&sh, &name, a);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_decode_rejects_truncated_samples() {
        let mut buffer = Cursor::new(Vec::new());
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 22_050,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::new(&mut buffer, spec).unwrap();
        writer.write_sample(123_i16).unwrap();
        writer.finalize().unwrap();
        let mut wav = buffer.into_inner();
        wav.pop();

        assert!(decode_wav(&wav).is_err());
    }

    #[test]
    fn pool_decodes() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
        let a = Assets::new(data, 2, 64);
        a.prefetch("bg.gal");
        a.prefetch("se.wav");
        assert!(matches!(a.get("bg.gal"), Asset::Image(_)));
        match a.get("se.wav") {
            Asset::Sound(p) => assert_eq!((p.rate, p.channels, p.samples.len()), (22050, 1, 2205)),
            _ => panic!("wav"),
        }
        assert!(a.script("sub.lsb").is_some());
    }

    /// El caché (ruta del renderer) decodifica TODOS los frames de un GAL animado, con las
    /// duraciones de la cabecera de frame (mismo decodificador que --gal-stats/--info).
    #[test]
    fn pool_decodes_all_gal_frames() {
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/evt10");
        let data = GameData::open(&p).unwrap();
        let raw = data.read("anim.gal").unwrap();
        let a = Assets::new(data, 2, 64);
        match a.get("anim.gal") {
            Asset::Image(img) => {
                assert_eq!(img.frames.len(), 2);
                assert_eq!(img.delays, vec![67, 233, 67]);
                assert_eq!(&img.frames[1][0..4], &[0, 255, 0, 255]);
                let direct = crate::gal::decode(&raw).unwrap();
                assert_eq!(
                    (direct.frames.len(), &direct.delays),
                    (img.frames.len(), &img.delays)
                );
            }
            _ => panic!("anim.gal"),
        }
        assert!(crate::gal::quick_class(&raw).starts_with("ok (3 frames"));
    }
}
