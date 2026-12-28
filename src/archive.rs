//! Lector del archivo VF de LiveMaker (port de pylivemaker `livemaker/archive.py`).
//!
//! Soporta: archivo anexado a un `.exe` (trailer `<u32 offset>lv`), `.dat` independiente,
//! índices partidos `.ext`/`.dat` + `.001`, `.002`… y directorios extraídos.
//! Nunca escribe en los ficheros del juego.

use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::util::decode_cp932_strict;
#[cfg(not(target_arch = "wasm32"))]
use crate::util::read_at;

/// Posicional read-only byte source (native `File`, in-memory `Vec<u8>`, or browser sync Range reader).
pub trait ByteSource: Send + Sync {
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

#[cfg(not(target_arch = "wasm32"))]
struct FileByteSource {
    file: File,
    len: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileByteSource {
    fn open(path: &Path) -> io::Result<Arc<dyn ByteSource>> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Arc::new(Self { file, len }))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ByteSource for FileByteSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        read_at(&self.file, buf, offset)
    }
}

impl ByteSource for Vec<u8> {
    fn len(&self) -> u64 {
        self.len() as u64
    }

    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let start = usize::try_from(offset).map_err(|_| io::ErrorKind::UnexpectedEof)?;
        let end = start
            .checked_add(buf.len())
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        if end > self.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.copy_from_slice(&self[start..end]);
        Ok(())
    }
}

pub const SPLIT_PART_SIZE: u64 = 1 << 30;
const XOR_SEED: u32 = 0x75D6_EE39;
const SCRAMBLE_KEY: u32 = 0xF8EA;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compress {
    Zlib = 0,
    None = 1,
    Encrypted = 2,
    EncryptedZlib = 3,
    Unknown = 255,
}

impl From<u8> for Compress {
    fn from(v: u8) -> Self {
        match v {
            0 => Compress::Zlib,
            1 => Compress::None,
            2 => Compress::Encrypted,
            3 => Compress::EncryptedZlib,
            _ => Compress::Unknown,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub offset: u64,
    pub size: u64,
    pub compress: Compress,
    pub unk1: u32,
    pub checksum: u32,
    pub encrypt_flag: u8,
}

/// Generador de claves `TTpRandom`.
struct Obfuscator {
    key: u32,
    seed: u32,
}
impl Obfuscator {
    fn new() -> Self {
        Self {
            key: 0,
            seed: XOR_SEED,
        }
    }
    fn next(&mut self) -> u32 {
        self.key = (self.key << 2)
            .wrapping_add(self.key)
            .wrapping_add(self.seed);
        self.key
    }
}

struct Cursor<'a> {
    d: &'a [u8],
    p: usize,
}
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.p + n > self.d.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "VF directory truncated",
            ));
        }
        let s = &self.d[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
}

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Parsea el directorio VF desde `buf` (que empieza en la firma "vf").
pub fn parse_directory(buf: &[u8]) -> io::Result<(u32, Vec<Entry>)> {
    let mut c = Cursor { d: buf, p: 0 };
    if c.take(2)? != b"vf" {
        return Err(bad("missing 'vf' signature"));
    }
    let version = c.u32()?;
    if version < 100 {
        return Err(bad(format!("unsupported VF version {version}")));
    }
    let count = c.u32()? as usize;
    if count > 10_000_000 {
        return Err(bad("absurd entry count"));
    }
    let mut ob = Obfuscator::new();
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let len = c.u32()? as usize;
        let raw: Vec<u8> = c.take(len)?.iter().map(|b| b ^ (ob.next() as u8)).collect();
        names.push(decode_cp932_strict(&raw));
    }
    // offset_low y offset_high usan cada uno su propio keystream (igual que pylivemaker).
    let mut ob_lo = Obfuscator::new();
    let mut ob_hi = Obfuscator::new();
    let mut offsets = Vec::with_capacity(count + 1);
    for _ in 0..=count {
        let lo = c.u32()? ^ ob_lo.next();
        let hi_raw = c.u32()?;
        let hi = if version >= 101 {
            let x = hi_raw ^ ob_hi.next();
            if x & 0x8000_0000 != 0 { 0xFFFF_FFFF } else { 0 }
        } else {
            hi_raw
        };
        offsets.push((((hi & 0x8000_0000) as u64) << 32) | lo as u64);
    }
    let mut comp = Vec::with_capacity(count);
    for _ in 0..count {
        comp.push(Compress::from(c.u8()?));
    }
    let mut unk1 = Vec::with_capacity(count);
    for _ in 0..count {
        unk1.push(c.u32()?);
    }
    let mut sums = Vec::with_capacity(count);
    for _ in 0..count {
        sums.push(c.u32()?);
    }
    let mut enc = Vec::with_capacity(count);
    for _ in 0..count {
        enc.push(c.u8()?);
    }
    let entries = (0..count)
        .map(|i| Entry {
            name: std::mem::take(&mut names[i]),
            offset: offsets[i],
            size: offsets[i + 1].saturating_sub(offsets[i]),
            compress: comp[i],
            unk1: unk1[i],
            checksum: sums[i],
            encrypt_flag: enc[i],
        })
        .collect();
    Ok((version, entries))
}

/// Checksum VF (CRC32 estándar sobre datos comprimidos).
pub fn checksum(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// PRNG `TScramble` de LM3 (para entradas cifradas de LiveMaker Pro).
struct Scramble {
    state: [u32; 5],
}
impl Scramble {
    fn new(seed: u32) -> Self {
        let mut seed = if seed == 0 { 0xFFFF_FFFF } else { seed };
        let mut state = [0u32; 5];
        for s in state.iter_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *s = seed;
        }
        let mut r = Self { state };
        for _ in 0..19 {
            r.rand();
        }
        r
    }
    fn rand(&mut self) -> u32 {
        let s = &mut self.state;
        let x = (s[3] as u64)
            .wrapping_mul(0x7DD4_FFC7)
            .wrapping_add((s[2] as u64).wrapping_mul(0x5D4))
            .wrapping_add((s[1] as u64).wrapping_mul(0x6F0))
            .wrapping_add((s[0] as u64).wrapping_mul(0x13FB))
            .wrapping_add(s[4] as u64);
        s[4] = (x >> 32) as u32;
        s[3] = s[2];
        s[2] = s[1];
        s[1] = s[0];
        s[0] = x as u32;
        s[0]
    }
    fn randint(&mut self, low: usize, high: usize) -> usize {
        let f = self.rand() as f64 / 4294967296.0;
        low + (f * (high - low + 1) as f64) as usize
    }
}

fn randseq(count: usize, seed: u32) -> Vec<usize> {
    let mut sc = Scramble::new(seed);
    let mut values: Vec<usize> = (0..count).collect();
    let mut seq = vec![0; count];
    let mut i = 0;
    while !values.is_empty() {
        let n = if values.len() == 1 {
            0
        } else {
            sc.randint(0, values.len() - 2)
        };
        seq[values.remove(n)] = i;
        i += 1;
    }
    seq
}

pub fn unscramble(data: &[u8]) -> io::Result<Vec<u8>> {
    if data.len() < 8 {
        return Ok(data.to_vec());
    }
    let chunk = i32::from_le_bytes(data[0..4].try_into().unwrap());
    let seed = u32::from_le_bytes(data[4..8].try_into().unwrap());
    if chunk <= 0 {
        return Err(bad("bad scramble chunk size"));
    }
    let chunk = chunk as usize;
    let body = &data[8..];
    let total = body.len().div_ceil(chunk);
    let mut out = Vec::with_capacity(body.len());
    for i in randseq(total, seed ^ SCRAMBLE_KEY) {
        let off = i * chunk;
        out.extend_from_slice(&body[off.min(body.len())..(off + chunk).min(body.len())]);
    }
    if out.len() != body.len() {
        return Err(bad("scramble data mismatch"));
    }
    Ok(out)
}

pub fn decompress(entry: &Entry, raw: Vec<u8>) -> io::Result<Vec<u8>> {
    let data = match entry.compress {
        Compress::Encrypted | Compress::EncryptedZlib => unscramble(&raw)?,
        Compress::Unknown => {
            return Err(bad(format!("unsupported compression for {}", entry.name)));
        }
        _ => raw,
    };
    match entry.compress {
        Compress::Zlib | Compress::EncryptedZlib => {
            let mut out = Vec::with_capacity(data.len() * 3);
            flate2::read::ZlibDecoder::new(&data[..]).read_to_end(&mut out)?;
            Ok(out)
        }
        _ => Ok(data),
    }
}

/// Archivo VF abierto (solo lectura).
pub struct VfArchive {
    pub path: PathBuf,
    pub version: u32,
    pub is_exe: bool,
    pub archive_offset: u64,
    pub entries: Vec<Entry>,
    parts: Vec<Arc<dyn ByteSource>>,
    split: bool,
}

impl VfArchive {
    /// Opens a VF archive from a generic positional `ByteSource` and an optional part lookup
    /// callback (used for `.ext`/`.dat` + `.001`, `.002`… split archives).
    pub fn open_source<F>(
        path: PathBuf,
        primary: Arc<dyn ByteSource>,
        mut open_part: F,
    ) -> io::Result<Self>
    where
        F: FnMut(&str) -> Option<Arc<dyn ByteSource>>,
    {
        let len = primary.len();
        if len < 2 {
            return Err(bad("file too small"));
        }
        let mut head = [0u8; 2];
        primary.read_exact_at(&mut head, 0)?;
        let (is_exe, archive_offset) = if &head == b"MZ" {
            let mut tail = [0u8; 6];
            if len < 6 {
                return Err(bad("file too small"));
            }
            primary.read_exact_at(&mut tail, len - 6)?;
            if &tail[4..6] != b"lv" {
                return Err(bad("EXE does not contain a LiveMaker archive"));
            }
            (
                true,
                u32::from_le_bytes(tail[0..4].try_into().unwrap()) as u64,
            )
        } else {
            (false, 0)
        };
        if archive_offset >= len {
            return Err(bad("archive offset out of range"));
        }
        // Lee el directorio de forma incremental: primero 64 KiB, crece si hace falta.
        let mut want = 64 * 1024u64;
        let (version, entries) = loop {
            let n = want.min(len - archive_offset) as usize;
            let mut buf = vec![0u8; n];
            primary.read_exact_at(&mut buf, archive_offset)?;
            match parse_directory(&buf) {
                Ok(r) => break r,
                Err(e)
                    if e.kind() == io::ErrorKind::UnexpectedEof
                        && (n as u64) < len - archive_offset =>
                {
                    want *= 4;
                }
                Err(e) => return Err(e),
            }
        };
        let path_str = path.to_string_lossy().replace('\\', "/");
        let (base_no_ext, ext) = match path_str.rsplit_once('.') {
            Some((b, e)) => (b, e.to_ascii_lowercase()),
            None => (path_str.as_str(), String::new()),
        };
        let mut parts = Vec::new();
        let split = !is_exe && (ext == "dat" || ext == "ext");
        if split {
            if ext == "ext" {
                let dat_name = format!("{base_no_ext}.dat");
                let dat = open_part(&dat_name)
                    .ok_or_else(|| bad(format!("missing {dat_name}")))?;
                parts.push(dat);
            } else {
                parts.push(primary);
            }
            for i in 1..100 {
                let part_name = format!("{base_no_ext}.{i:03}");
                match open_part(&part_name) {
                    Some(pf) => parts.push(pf),
                    None => break,
                }
            }
        } else {
            parts.push(primary);
        }
        Ok(Self {
            path,
            version,
            is_exe,
            archive_offset,
            entries,
            parts,
            split,
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(path: &Path) -> io::Result<Self> {
        let primary = FileByteSource::open(path)?;
        Self::open_source(path.to_path_buf(), primary, |part_path| {
            FileByteSource::open(Path::new(part_path)).ok()
        })
    }

    pub fn read_raw(&self, e: &Entry) -> io::Result<Vec<u8>> {
        let mut out = vec![0u8; e.size as usize];
        let mut off = self.archive_offset + e.offset;
        if !self.split {
            self.parts[0].read_exact_at(&mut out, off)?;
            return Ok(out);
        }
        let mut done = 0usize;
        while done < out.len() {
            let idx = (off / SPLIT_PART_SIZE) as usize;
            let within = off % SPLIT_PART_SIZE;
            let n = ((SPLIT_PART_SIZE - within) as usize).min(out.len() - done);
            let part = self
                .parts
                .get(idx)
                .ok_or_else(|| bad("missing split part"))?;
            part.read_exact_at(&mut out[done..done + n], within)?;
            done += n;
            off += n as u64;
        }
        Ok(out)
    }

    pub fn read(&self, e: &Entry) -> io::Result<Vec<u8>> {
        decompress(e, self.read_raw(e)?)
    }
}

/// Fuente de datos del juego: archivo VF, directorio extraído o sistema de ficheros del host.
pub enum Source {
    Vf(VfArchive),
    Dir(PathBuf),
    Host {
        vf: Option<VfArchive>,
        overlay_vfs: Vec<VfArchive>,
        /// Normalized path -> (overlay_vf_index, entry_index).
        overlay_vf_index: HashMap<String, (usize, usize)>,
        /// Active overlay loose files (highest priority).
        overlay_loose: HashMap<String, Arc<dyn ByteSource>>,
        /// Base loose files outside `.retrom/` (priority below active overlays, above base VF).
        loose: HashMap<String, Arc<dyn ByteSource>>,
        label: String,
    },
}

/// Índice unificado con búsqueda insensible a mayúsculas y separadores.
pub struct GameData {
    pub source: Source,
    /// Nombre normalizado -> (nombre original, índice de entrada o ruta)
    index: HashMap<String, usize>,
    names: Vec<String>,
}

pub fn normalize(name: &str) -> String {
    let mut collapsed = String::with_capacity(name.len());
    let mut prev_sep = false;
    for ch in name.chars() {
        if ch == '/' || ch == '\\' {
            if !prev_sep {
                collapsed.push('\\');
                prev_sep = true;
            }
        } else {
            collapsed.push(ch);
            prev_sep = false;
        }
    }
    let mut trimmed = collapsed.as_str();
    loop {
        if let Some(rest) = trimmed.strip_prefix(".\\") {
            trimmed = rest;
        } else if let Some(rest) = trimmed.strip_prefix('\\') {
            trimmed = rest;
        } else {
            break;
        }
    }
    trimmed.to_lowercase()
}

fn is_retrom_metadata_path(path: &str) -> bool {
    path.replace('\\', "/")
        .split('/')
        .any(|part| part.eq_ignore_ascii_case(".retrom"))
}

fn normalize_host_path(path: &str) -> String {
    path.replace('\\', "/")
        .trim_start_matches("./")
        .trim_end_matches('/')
        .to_string()
}

fn is_overlay_metadata_file(rel_path: &str) -> bool {
    rel_path
        .replace('\\', "/")
        .split('/')
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case("metadata"))
}

fn is_container_or_system_file(rel_path: &str) -> bool {
    let lower = rel_path.replace('\\', "/").to_ascii_lowercase();
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    if matches!(base, "save.dat" | "install.dat" | "install.exe" | "uninstall.exe") {
        return true;
    }
    if let Some((_, ext)) = base.rsplit_once('.') {
        if matches!(ext, "exe" | "dll" | "dat" | "ext") {
            return true;
        }
        if ext.len() == 3 && ext.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    false
}

fn vf_looks_like_game_archive(vf: &VfArchive) -> bool {
    vf.entries.iter().any(|e| {
        let lower = e.name.to_ascii_lowercase();
        lower.ends_with(".lpb") || lower.ends_with(".lsb")
    })
}

impl GameData {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(path: &Path) -> io::Result<Arc<Self>> {
        if path.is_dir() {
            // ¿Hay un .exe o .dat con archivo dentro? Si no, se trata como extraído.
            let mut candidates: Vec<PathBuf> = std::fs::read_dir(path)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    let e = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    e == "exe" || e == "dat" || e == "ext"
                })
                .collect();
            candidates.sort();
            // .ext antes que .dat (índice partido), luego exe
            candidates.sort_by_key(|p| {
                match p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .as_deref()
                {
                    Some("ext") => 0,
                    Some("dat") => 1,
                    _ => 2,
                }
            });
            for c in candidates {
                if let Ok(a) = VfArchive::open(&c) {
                    log::info!("using archive {}", c.display());
                    return Ok(Arc::new(Self::from_vf(a)));
                }
            }
            return Ok(Arc::new(Self::from_dir(path)?));
        }
        Ok(Arc::new(Self::from_vf(VfArchive::open(path)?)))
    }

    /// Opens a LiveMaker game from a host-provided read-only file listing (`.exe`, `.dat`,
    /// split `.ext`/`.dat` + `.001`…, or loose extracted files). Ignores `.retrom/` metadata.
    pub fn open_host(files: Vec<(String, Arc<dyn ByteSource>)>) -> io::Result<Arc<Self>> {
        Self::open_host_with_overlays(files, &[])
    }

    /// Opens a LiveMaker game from a host-provided read-only file listing with ordered
    /// `overlay_roots` (priority: active overlay loose > active overlay VF archives >
    /// base loose > base VF). When `overlay_roots` is empty, `.retrom/` is completely invisible.
    pub fn open_host_with_overlays(
        files: Vec<(String, Arc<dyn ByteSource>)>,
        overlay_roots: &[String],
    ) -> io::Result<Arc<Self>> {
        let mut all_files: Vec<(String, Arc<dyn ByteSource>)> = files
            .into_iter()
            .map(|(p, s)| (normalize_host_path(&p), s))
            .filter(|(p, _)| !p.is_empty())
            .collect();
        all_files.sort_by(|a, b| a.0.cmp(&b.0));

        let clean_files: Vec<(String, Arc<dyn ByteSource>)> = all_files
            .iter()
            .filter(|(p, _)| !is_retrom_metadata_path(p))
            .cloned()
            .collect();

        let lookup_by_lower: HashMap<String, Arc<dyn ByteSource>> = clean_files
            .iter()
            .map(|(p, s)| (p.to_ascii_lowercase(), s.clone()))
            .collect();

        // Archive candidates at any depth (shallowest first, then .ext > .dat > .exe; skip save/install archives).
        let mut candidates: Vec<(usize, u8, String, Arc<dyn ByteSource>)> = clean_files
            .iter()
            .filter_map(|(p, s)| {
                let lower = p.to_ascii_lowercase();
                let base = lower.rsplit('/').next().unwrap_or(&lower);
                if matches!(
                    base,
                    "save.dat" | "install.dat" | "install.exe" | "uninstall.exe"
                ) {
                    return None;
                }
                let prio = if base.ends_with(".ext") {
                    0
                } else if base.ends_with(".dat") {
                    1
                } else if base.ends_with(".exe") {
                    2
                } else {
                    return None;
                };
                let depth = p.matches('/').count();
                Some((depth, prio, p.clone(), s.clone()))
            })
            .collect();
        candidates.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));

        let mut chosen_vf: Option<(String, VfArchive)> = None;
        let mut fallback_vf: Option<(String, VfArchive)> = None;
        for (_, _, path, src) in candidates {
            if let Ok(vf) = VfArchive::open_source(PathBuf::from(&path), src, |part| {
                lookup_by_lower.get(&part.to_ascii_lowercase()).cloned()
            }) {
                if vf_looks_like_game_archive(&vf) {
                    log::info!("using host archive {path} ({} entries)", vf.entries.len());
                    chosen_vf = Some((path, vf));
                    break;
                } else if fallback_vf.is_none() {
                    fallback_vf = Some((path, vf));
                }
            }
        }
        if chosen_vf.is_none() {
            chosen_vf = fallback_vf;
        }

        let prefix = chosen_vf
            .as_ref()
            .and_then(|(p, _)| p.rsplit_once('/').map(|(dir, _)| format!("{dir}/")))
            .unwrap_or_default();

        let mut loose: HashMap<String, Arc<dyn ByteSource>> = HashMap::new();
        let mut loose_names: Vec<String> = Vec::new();
        let has_vf = chosen_vf.is_some();
        for (p, src) in &clean_files {
            let rel = if !prefix.is_empty() {
                match p.strip_prefix(&prefix) {
                    Some(r) => r,
                    None => continue,
                }
            } else {
                p.as_str()
            };
            if has_vf && is_container_or_system_file(rel) {
                continue;
            }
            let rel_bs = rel.replace('/', "\\");
            let norm = normalize(&rel_bs);
            if !loose.contains_key(&norm) {
                loose.insert(norm, src.clone());
                loose_names.push(rel_bs);
            }
        }

        // Mount active overlay roots (in declared order: earlier root takes precedence).
        let mut overlay_loose: HashMap<String, Arc<dyn ByteSource>> = HashMap::new();
        let mut overlay_loose_names: Vec<String> = Vec::new();
        let mut overlay_vfs: Vec<VfArchive> = Vec::new();
        let mut overlay_vf_index: HashMap<String, (usize, usize)> = HashMap::new();
        let mut overlay_vf_names: Vec<String> = Vec::new();

        for raw_root in overlay_roots {
            let root = normalize_host_path(raw_root);
            if root.is_empty() {
                continue;
            }
            let full_prefix = if !prefix.is_empty() && !root.starts_with(&prefix) {
                format!("{prefix}{root}/")
            } else {
                format!("{root}/")
            };
            let alt_prefix = format!("{root}/");
            let mut root_files: Vec<(String, String, Arc<dyn ByteSource>)> = Vec::new();
            for (p, src) in &all_files {
                let rel = p
                    .strip_prefix(&full_prefix)
                    .or_else(|| p.strip_prefix(&alt_prefix));
                if let Some(rel) = rel
                    && !rel.is_empty()
                    && !is_overlay_metadata_file(rel)
                {
                    root_files.push((p.clone(), rel.to_string(), src.clone()));
                }
            }
            let root_lookup: HashMap<String, Arc<dyn ByteSource>> = root_files
                .iter()
                .map(|(full, _, src)| (full.to_ascii_lowercase(), src.clone()))
                .collect();

            let mut root_archives: Vec<(u8, String, Arc<dyn ByteSource>)> = root_files
                .iter()
                .filter_map(|(full, rel, src)| {
                    let lower = rel.to_ascii_lowercase();
                    let base = lower.rsplit('/').next().unwrap_or(&lower);
                    let prio = if base.ends_with(".ext") {
                        0
                    } else if base.ends_with(".dat") {
                        1
                    } else {
                        return None;
                    };
                    Some((prio, full.clone(), src.clone()))
                })
                .collect();
            root_archives.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
            for (_, full, src) in root_archives {
                if let Ok(vf) = VfArchive::open_source(PathBuf::from(&full), src, |part| {
                    root_lookup.get(&part.to_ascii_lowercase()).cloned()
                }) {
                    let vf_idx = overlay_vfs.len();
                    for (entry_idx, e) in vf.entries.iter().enumerate() {
                        let norm = normalize(&e.name);
                        if !overlay_vf_index.contains_key(&norm) {
                            overlay_vf_index.insert(norm, (vf_idx, entry_idx));
                            overlay_vf_names.push(e.name.clone());
                        }
                    }
                    overlay_vfs.push(vf);
                }
            }

            for (_, rel, src) in &root_files {
                if is_container_or_system_file(rel) {
                    continue;
                }
                let rel_bs = rel.replace('/', "\\");
                let norm = normalize(&rel_bs);
                if !overlay_loose.contains_key(&norm) {
                    overlay_loose.insert(norm, src.clone());
                    overlay_loose_names.push(rel_bs);
                }
            }
        }

        let mut names: Vec<String> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut label = String::from("host directory");
        let vf_only = if let Some((path, vf)) = chosen_vf {
            label = format!(
                "host VF v{} ({}{}) {}",
                vf.version,
                if vf.is_exe { "exe" } else { "dat" },
                if vf.split { ", split" } else { "" },
                path
            );
            for e in &vf.entries {
                let norm = normalize(&e.name);
                let idx = names.len();
                names.push(e.name.clone());
                index.insert(norm, idx);
            }
            for rel in loose_names
                .into_iter()
                .chain(overlay_vf_names)
                .chain(overlay_loose_names)
            {
                let norm = normalize(&rel);
                if !index.contains_key(&norm) {
                    let idx = names.len();
                    names.push(rel);
                    index.insert(norm, idx);
                }
            }
            Some(vf)
        } else {
            for rel in loose_names
                .into_iter()
                .chain(overlay_vf_names)
                .chain(overlay_loose_names)
            {
                let norm = normalize(&rel);
                if !index.contains_key(&norm) {
                    let idx = names.len();
                    names.push(rel);
                    index.insert(norm, idx);
                }
            }
            None
        };

        Ok(Arc::new(Self {
            source: Source::Host {
                vf: vf_only,
                overlay_vfs,
                overlay_vf_index,
                overlay_loose,
                loose,
                label,
            },
            index,
            names,
        }))
    }

    pub fn from_vf(a: VfArchive) -> Self {
        let names: Vec<String> = a.entries.iter().map(|e| e.name.clone()).collect();
        let index = names
            .iter()
            .enumerate()
            .map(|(i, n)| (normalize(n), i))
            .collect();
        Self {
            source: Source::Vf(a),
            index,
            names,
        }
    }

    pub fn from_dir(root: &Path) -> io::Result<Self> {
        let mut names = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d)? {
                let p = e?.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Ok(rel) = p.strip_prefix(root) {
                    names.push(rel.to_string_lossy().replace('/', "\\"));
                }
            }
        }
        names.sort();
        let index = names
            .iter()
            .enumerate()
            .map(|(i, n)| (normalize(n), i))
            .collect();
        Ok(Self {
            source: Source::Dir(root.to_path_buf()),
            index,
            names,
        })
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Busca un nombre (exacto, normalizado). Devuelve el nombre canónico.
    pub fn find(&self, name: &str) -> Option<&str> {
        self.index
            .get(&normalize(name))
            .map(|&i| self.names[i].as_str())
    }

    /// Resuelve referencias sin extensión probando extensiones conocidas.
    pub fn resolve(&self, name: &str, exts: &[&str]) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        if let Some(n) = self.find(name) {
            return Some(n.to_string());
        }
        for e in exts {
            if let Some(n) = self.find(&format!("{name}{e}")) {
                return Some(n.to_string());
            }
        }
        None
    }

    /// Resuelve una referencia primero desde la raíz del archivo y luego relativa a su dueño.
    pub fn resolve_relative(&self, owner: &str, name: &str, exts: &[&str]) -> Option<String> {
        self.resolve(name, exts).or_else(|| {
            if name.starts_with(['\\', '/']) || name.as_bytes().get(1) == Some(&b':') {
                return None;
            }
            let (directory, _) = owner.rsplit_once(['\\', '/'])?;
            let mut parts: Vec<&str> = directory
                .split(['\\', '/'])
                .filter(|part| !part.is_empty() && *part != ".")
                .collect();
            for part in name.split(['\\', '/']) {
                match part {
                    "" | "." => {}
                    ".." => {
                        parts.pop()?;
                    }
                    part => parts.push(part),
                }
            }
            let relative = parts.join("\\");
            self.resolve(&relative, exts)
        })
    }

    pub fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        let norm = normalize(name);
        let i = *self.index.get(&norm).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("{name} not in archive"))
        })?;
        match &self.source {
            Source::Vf(a) => a.read(&a.entries[i]),
            Source::Dir(root) => {
                std::fs::read(root.join(self.names[i].replace('\\', std::path::MAIN_SEPARATOR_STR)))
            }
            Source::Host {
                vf,
                overlay_vfs,
                overlay_vf_index,
                overlay_loose,
                loose,
                ..
            } => {
                // Priority: active overlay loose > active overlay VF > base loose > base VF.
                if let Some(src) = overlay_loose.get(&norm) {
                    let len = usize::try_from(src.len()).map_err(|_| bad("host file too large"))?;
                    let mut buf = vec![0u8; len];
                    src.read_exact_at(&mut buf, 0)?;
                    return Ok(buf);
                }
                if let Some(&(vf_idx, entry_idx)) = overlay_vf_index.get(&norm) {
                    let ov = &overlay_vfs[vf_idx];
                    return ov.read(&ov.entries[entry_idx]);
                }
                if let Some(src) = loose.get(&norm) {
                    let len = usize::try_from(src.len()).map_err(|_| bad("host file too large"))?;
                    let mut buf = vec![0u8; len];
                    src.read_exact_at(&mut buf, 0)?;
                    return Ok(buf);
                }
                if let Some(a) = vf
                    && i < a.entries.len()
                {
                    return a.read(&a.entries[i]);
                }
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{name} not in host files"),
                ))
            }
        }
    }

    /// Primeros `n` bytes descomprimidos si es barato (entrada sin compresión o directorio).
    pub fn read_prefix(&self, name: &str, n: usize) -> Option<Vec<u8>> {
        let norm = normalize(name);
        let i = *self.index.get(&norm)?;
        match &self.source {
            Source::Vf(a) => {
                let e = &a.entries[i];
                if e.compress != Compress::None {
                    return None;
                }
                let mut buf = vec![0u8; (e.size as usize).min(n)];
                if a.split {
                    return a.read_raw(e).ok().map(|mut v| {
                        v.truncate(n);
                        v
                    });
                }
                a.parts[0]
                    .read_exact_at(&mut buf, a.archive_offset + e.offset)
                    .ok()?;
                Some(buf)
            }
            Source::Dir(root) => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let f = File::open(
                        root.join(self.names[i].replace('\\', std::path::MAIN_SEPARATOR_STR)),
                    )
                    .ok()?;
                    let mut buf = Vec::with_capacity(n);
                    f.take(n as u64).read_to_end(&mut buf).ok()?;
                    Some(buf)
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = root;
                    None
                }
            }
            Source::Host {
                vf,
                overlay_vfs,
                overlay_vf_index,
                overlay_loose,
                loose,
                ..
            } => {
                if let Some(src) = overlay_loose.get(&norm) {
                    let want = (src.len() as usize).min(n);
                    let mut buf = vec![0u8; want];
                    src.read_exact_at(&mut buf, 0).ok()?;
                    return Some(buf);
                }
                if let Some(&(vf_idx, entry_idx)) = overlay_vf_index.get(&norm) {
                    let ov = &overlay_vfs[vf_idx];
                    let e = &ov.entries[entry_idx];
                    if e.compress != Compress::None {
                        return None;
                    }
                    let mut buf = vec![0u8; (e.size as usize).min(n)];
                    if ov.split {
                        return ov.read_raw(e).ok().map(|mut v| {
                            v.truncate(n);
                            v
                        });
                    }
                    ov.parts[0]
                        .read_exact_at(&mut buf, ov.archive_offset + e.offset)
                        .ok()?;
                    return Some(buf);
                }
                if let Some(src) = loose.get(&norm) {
                    let want = (src.len() as usize).min(n);
                    let mut buf = vec![0u8; want];
                    src.read_exact_at(&mut buf, 0).ok()?;
                    return Some(buf);
                }
                if let Some(a) = vf
                    && i < a.entries.len()
                {
                    let e = &a.entries[i];
                    if e.compress != Compress::None {
                        return None;
                    }
                    let mut buf = vec![0u8; (e.size as usize).min(n)];
                    if a.split {
                        return a.read_raw(e).ok().map(|mut v| {
                            v.truncate(n);
                            v
                        });
                    }
                    a.parts[0]
                        .read_exact_at(&mut buf, a.archive_offset + e.offset)
                        .ok()?;
                    return Some(buf);
                }
                None
            }
        }
    }

    pub fn entry(&self, name: &str) -> Option<&Entry> {
        match &self.source {
            Source::Vf(a) => self.index.get(&normalize(name)).map(|&i| &a.entries[i]),
            Source::Host { vf: Some(a), .. } => self
                .index
                .get(&normalize(name))
                .and_then(|&i| a.entries.get(i)),
            Source::Dir(_) | Source::Host { vf: None, .. } => None,
        }
    }

    pub fn describe(&self) -> String {
        match &self.source {
            Source::Vf(a) => format!(
                "VF v{} ({}{}), offset {}",
                a.version,
                if a.is_exe { "exe" } else { "dat" },
                if a.split { ", split" } else { "" },
                a.archive_offset
            ),
            Source::Dir(p) => format!("directory {}", p.display()),
            Source::Host { label, .. } => label.clone(),
        }
    }
}

/// Serializa un archivo VF (LiveMaker Virtual File) en memoria con compresión Zlib.
pub fn write_vf_archive(entries: &[(&str, &[u8])]) -> io::Result<Vec<u8>> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    let count = entries.len();
    let version = 103u32;

    let mut compressed_data = Vec::with_capacity(count);
    let mut sums = Vec::with_capacity(count);
    for (_, raw) in entries {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw)?;
        let comp = enc.finish()?;
        sums.push(checksum(&comp));
        compressed_data.push(comp);
    }

    let cp932_names: Vec<Vec<u8>> = entries
        .iter()
        .map(|(name, _)| crate::util::to_cp932(name))
        .collect();

    let mut dir_size = 2 + 4 + 4; // "vf" + version + count
    for name in &cp932_names {
        dir_size += 4 + name.len(); // len + raw bytes
    }
    dir_size += (count + 1) * 8; // offsets: 8 bytes cada uno (lo, hi)
    dir_size += count; // compress_type: 1 byte
    dir_size += count * 4; // unk1: 4 bytes
    dir_size += count * 4; // checksum: 4 bytes
    dir_size += count; // encrypt_flag: 1 byte

    let mut offsets = Vec::with_capacity(count + 1);
    let mut cur_offset = dir_size as u64;
    offsets.push(cur_offset);
    for comp in &compressed_data {
        cur_offset += comp.len() as u64;
        offsets.push(cur_offset);
    }

    let mut out = Vec::with_capacity(cur_offset as usize);
    out.extend_from_slice(b"vf");
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&(count as u32).to_le_bytes());

    let mut ob_names = Obfuscator::new();
    for name in &cp932_names {
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        for &b in name {
            out.push(b ^ (ob_names.next() as u8));
        }
    }

    let mut ob_lo = Obfuscator::new();
    let mut ob_hi = Obfuscator::new();
    for &off in &offsets {
        let lo = (off as u32) ^ ob_lo.next();
        let hi = ((off >> 32) as u32) ^ ob_hi.next();
        out.extend_from_slice(&lo.to_le_bytes());
        out.extend_from_slice(&hi.to_le_bytes());
    }

    out.resize(out.len() + count, 0u8);

    for _ in 0..count {
        out.extend_from_slice(&0u32.to_le_bytes());
    }

    for sum in sums {
        out.extend_from_slice(&sum.to_le_bytes());
    }

    out.resize(out.len() + count, 0u8);

    assert_eq!(out.len(), dir_size);

    for comp in compressed_data {
        out.extend_from_slice(&comp);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fx(n: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(n)
    }

    #[test]
    fn exe_and_dat_match() {
        let exe = VfArchive::open(&fx("game.exe")).unwrap();
        let dat = VfArchive::open(&fx("game.dat")).unwrap();
        assert!(exe.is_exe);
        assert!(!dat.is_exe);
        assert_eq!(exe.entries.len(), 5);
        let names: Vec<_> = exe.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"ゲームメイン.lsb"));
        for e in &exe.entries {
            let d = dat.entries.iter().find(|x| x.name == e.name).unwrap();
            let raw = exe.read_raw(e).unwrap();
            assert_eq!(checksum(&raw), e.checksum, "checksum {}", e.name);
            assert_eq!(exe.read(e).unwrap(), dat.read(d).unwrap());
        }
        let on_disk = std::fs::read(fx("bg.gal")).unwrap();
        let gd = GameData::from_vf(exe);
        assert_eq!(gd.read("BG.GAL").unwrap(), on_disk);
        assert_eq!(gd.resolve("bg", &[".gal"]).as_deref(), Some("bg.gal"));
    }

    #[test]
    fn resolves_archive_root_then_owner_relative() {
        let names = vec![
            "ui\\buttons\\start.gal".to_string(),
            "start.gal".to_string(),
        ];
        let index = names
            .iter()
            .enumerate()
            .map(|(i, n)| (normalize(n), i))
            .collect();
        let data = GameData {
            source: Source::Dir(PathBuf::new()),
            index,
            names,
        };

        assert_eq!(
            data.resolve_relative("ui\\buttons\\menu.lpm", "start.gal", &[".gal"])
                .as_deref(),
            Some("start.gal")
        );
        assert_eq!(
            data.resolve_relative("ui\\buttons\\menu.lpm", "missing.gal", &[".gal"]),
            None
        );

        let names = vec!["ui\\buttons\\start.gal".to_string()];
        let index = names
            .iter()
            .enumerate()
            .map(|(i, n)| (normalize(n), i))
            .collect();
        let data = GameData {
            source: Source::Dir(PathBuf::new()),
            index,
            names,
        };
        assert_eq!(
            data.resolve_relative("ui\\buttons\\menu.lpm", "start.gal", &[".gal"])
                .as_deref(),
            Some("ui\\buttons\\start.gal")
        );
    }

    #[test]
    fn resolves_parent_relative_paths_without_escaping_archive_root() {
        let names = vec![
            "ui\\buttons\\start.gal".to_string(),
            "ui\\start.gal".to_string(),
        ];
        let index = names
            .iter()
            .enumerate()
            .map(|(i, n)| (normalize(n), i))
            .collect();
        let data = GameData {
            source: Source::Dir(PathBuf::new()),
            index,
            names,
        };

        assert_eq!(
            data.resolve_relative("ui\\buttons\\menu.lpm", "..\\start.gal", &[".gal"])
                .as_deref(),
            Some("ui\\start.gal")
        );
        assert_eq!(
            data.resolve_relative("ui\\buttons\\menu.lpm", ".\\start.gal", &[".gal"])
                .as_deref(),
            Some("ui\\buttons\\start.gal")
        );
        assert_eq!(
            data.resolve_relative("ui\\menu.lpm", "..\\..\\outside.gal", &[".gal"]),
            None
        );
    }

    #[test]
    fn scramble_roundtrip_identity_small() {
        assert_eq!(unscramble(b"abc").unwrap(), b"abc");
        // 1 chunk -> identity
        let mut d = vec![];
        d.extend_from_slice(&16i32.to_le_bytes());
        d.extend_from_slice(&1234u32.to_le_bytes());
        d.extend_from_slice(b"hello world");
        assert_eq!(unscramble(&d).unwrap(), b"hello world");
    }

    #[test]
    fn vf_archive_roundtrip() {
        let files = vec![
            ("STATUSSAVEDATA", b"Status103testdata1234567890".as_slice()),
            (
                "GAMESAVEDATA0",
                b"GameSaveDataSlot0ContentsHere!".as_slice(),
            ),
        ];
        let bytes = write_vf_archive(&files).expect("write archive ok");
        assert!(bytes.starts_with(b"vf"));

        let (ver, entries) = parse_directory(&bytes).expect("parse directory ok");
        assert_eq!(ver, 103);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "STATUSSAVEDATA");
        assert_eq!(entries[1].name, "GAMESAVEDATA0");

        for (orig, entry) in files.iter().zip(entries.iter()) {
            let slice = &bytes[entry.offset as usize..(entry.offset + entry.size) as usize];
            let decompressed = decompress(entry, slice.to_vec()).expect("decompress ok");
            assert_eq!(decompressed.as_slice(), orig.1);
        }
    }

    #[test]
    fn host_open_prefers_game_vf_over_install_dat_and_applies_loose_overrides() {
        let install_vf = write_vf_archive(&[("README.txt", b"installer")]).unwrap();
        let game_vf = write_vf_archive(&[
            ("live.lpb", b"lpb-bytes"),
            ("data\\bg.gal", b"original-gal"),
            ("main.lsb", b"script-bytes"),
        ])
        .unwrap();
        let files: Vec<(String, Arc<dyn ByteSource>)> = vec![
            ("install.dat".into(), Arc::new(install_vf)),
            ("game.dat".into(), Arc::new(game_vf)),
            ("data/bg.gal".into(), Arc::new(b"patched-gal".to_vec())),
            ("extra/table.tsv".into(), Arc::new(b"a\tb\n".to_vec())),
            (
                ".retrom/manifest.json".into(),
                Arc::new(b"{}".to_vec()),
            ),
        ];
        let gd = GameData::open_host(files).unwrap();
        assert_eq!(gd.read("live.lpb").unwrap(), b"lpb-bytes");
        assert_eq!(gd.read("data\\bg.gal").unwrap(), b"patched-gal");
        assert_eq!(gd.read("extra\\table.tsv").unwrap(), b"a\tb\n");
        assert!(gd.find(".retrom\\manifest.json").is_none());
    }

    #[test]
    fn host_open_with_overlays_enforces_priority_and_isolates_inactive_retrom() {
        let base_vf = write_vf_archive(&[
            ("live.lpb", b"base-lpb"),
            ("data\\a.tsv", b"base-vf-a"),
            ("data\\b.tsv", b"base-vf-b"),
            ("data\\c.tsv", b"base-vf-c"),
        ])
        .unwrap();
        let overlay_vf = write_vf_archive(&[
            ("data\\b.tsv", b"overlay-vf-b"),
            ("data\\c.tsv", b"overlay-vf-c"),
        ])
        .unwrap();
        let files: Vec<(String, Arc<dyn ByteSource>)> = vec![
            ("game.dat".into(), Arc::new(base_vf)),
            ("data/b.tsv".into(), Arc::new(b"base-loose-b".to_vec())),
            (
                ".retrom/patches/chs/patch.dat".into(),
                Arc::new(overlay_vf),
            ),
            (
                ".retrom/patches/chs/data/c.tsv".into(),
                Arc::new(b"overlay-loose-c".to_vec()),
            ),
            (
                ".retrom/patches/chs/metadata/text-codepage.bin".into(),
                Arc::new(b"meta".to_vec()),
            ),
            (
                ".retrom/patches/other/data/a.tsv".into(),
                Arc::new(b"other-overlay-a".to_vec()),
            ),
        ];

        // Empty overlayRoots: zero leak from .retrom/
        let unpatched = GameData::open_host_with_overlays(files.clone(), &[]).unwrap();
        assert_eq!(unpatched.read("data\\a.tsv").unwrap(), b"base-vf-a");
        assert_eq!(unpatched.read("data\\b.tsv").unwrap(), b"base-loose-b");
        assert_eq!(unpatched.read("data\\c.tsv").unwrap(), b"base-vf-c");
        assert!(unpatched.find("metadata\\text-codepage.bin").is_none());

        // Active overlayRoot: overlay loose > overlay VF > base loose > base VF; inactive overlay untouched.
        let patched =
            GameData::open_host_with_overlays(files, &[".retrom/patches/chs".into()]).unwrap();
        assert_eq!(patched.read("data\\a.tsv").unwrap(), b"base-vf-a");
        assert_eq!(patched.read("data\\b.tsv").unwrap(), b"overlay-vf-b");
        assert_eq!(patched.read("data\\c.tsv").unwrap(), b"overlay-loose-c");
        assert!(patched.find("metadata\\text-codepage.bin").is_none());
    }

    #[test]
    fn vf_directory_names_stay_cp932_even_when_text_encoding_is_gbk() {
        let prev = crate::util::text_encoding();
        crate::util::set_text_encoding(crate::util::TextEncoding::Sjis);
        let jp_name = "データベース\\システム.tsv";
        let vf_bytes = write_vf_archive(&[(jp_name, b"ok")]).unwrap();
        crate::util::set_text_encoding(crate::util::TextEncoding::Gbk);
        let (_, entries) = parse_directory(&vf_bytes).unwrap();
        crate::util::set_text_encoding(prev);
        assert_eq!(entries[0].name, jp_name);
    }

    #[test]
    fn normalize_collapses_repeated_separators_and_leading_slashes() {
        assert_eq!(
            normalize("サウンド\\\\SE2\\\\ビュン.ogg"),
            "サウンド\\se2\\ビュン.ogg"
        );
        assert_eq!(normalize("a///b\\\\\\c"), "a\\b\\c");
        assert_eq!(normalize("\\.\\./dir\\\\file.gal"), "dir\\file.gal");
        assert_eq!(normalize("..\\parent\\\\file.gal"), "..\\parent\\file.gal");
    }
}

#[cfg(test)]
mod scramble_tests {
    #[test]
    fn matches_pylivemaker() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let enc = std::fs::read(dir.join("scrambled.bin")).unwrap();
        let plain = std::fs::read(dir.join("scrambled.plain")).unwrap();
        assert_eq!(super::unscramble(&enc).unwrap(), plain);
    }
}
