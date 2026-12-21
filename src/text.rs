//! Rasterizado de texto: TTF/OTF del sistema (ab_glyph) o LivePixelFont (`.lft`).

use crate::lft::{LivePixelFont, PixelFontCatalog};
use crate::scene::TextItem;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Exact byte length of a complete little-endian UTF-16 BMP remap table (`65536 * 2`).
pub const TEXT_CODEPAGE_BYTES: usize = 65_536 * 2;

struct HostFontState {
    primary: Option<(ab_glyph::FontArc, String)>,
    fallback: Option<(ab_glyph::FontArc, String)>,
}

#[derive(Default)]
struct TextRemapState {
    codepage: Option<Box<[u16; 65_536]>>,
    /// Exact display-string replacements keyed by `\n`-normalized source string.
    replacements: HashMap<String, String>,
}

static HOST_FONTS: OnceLock<Mutex<HostFontState>> = OnceLock::new();
static TEXT_REMAP: OnceLock<Mutex<TextRemapState>> = OnceLock::new();

fn host_fonts_cell() -> &'static Mutex<HostFontState> {
    HOST_FONTS.get_or_init(|| {
        Mutex::new(HostFontState {
            primary: None,
            fallback: None,
        })
    })
}

fn text_remap_cell() -> &'static Mutex<TextRemapState> {
    TEXT_REMAP.get_or_init(|| Mutex::new(TextRemapState::default()))
}

fn host_outline_fallback_pair() -> Option<(ab_glyph::FontArc, Option<ab_glyph::FontArc>)> {
    let guard = host_fonts_cell().lock().unwrap();
    if let Some((primary, _)) = guard.primary.as_ref() {
        Some((primary.clone(), guard.fallback.as_ref().map(|(f, _)| f.clone())))
    } else {
        guard.fallback.as_ref().map(|(f, _)| (f.clone(), None))
    }
}

/// Clears any active display character codepage and string replacement tables.
pub fn clear_text_remaps() {
    let mut guard = text_remap_cell().lock().unwrap();
    guard.codepage = None;
    guard.replacements.clear();
}

/// Installs or clears a 131,072-byte little-endian UTF-16 BMP character remap table.
/// Entry `0` (or identity) leaves the source codepoint unchanged.
pub fn set_text_codepage(bytes: Option<&[u8]>) -> Result<(), String> {
    let parsed = match bytes {
        None => None,
        Some(raw) => {
            if raw.len() != TEXT_CODEPAGE_BYTES {
                return Err(format!(
                    "text codepage must be exactly {TEXT_CODEPAGE_BYTES} bytes, got {}",
                    raw.len()
                ));
            }
            let mut table = vec![0u16; 65_536].into_boxed_slice();
            for (i, chunk) in raw.chunks_exact(2).enumerate() {
                let mapped = u16::from_le_bytes([chunk[0], chunk[1]]);
                if (0xD800..=0xDFFF).contains(&mapped) {
                    return Err(format!(
                        "text codepage entry U+{i:04X} maps to surrogate U+{mapped:04X}"
                    ));
                }
                table[i] = mapped;
            }
            let boxed: Box<[u16; 65_536]> = table
                .try_into()
                .map_err(|_| "text codepage table size mismatch".to_string())?;
            Some(boxed)
        }
    };
    text_remap_cell().lock().unwrap().codepage = parsed;
    Ok(())
}

/// Installs exact display-string replacements (keys and values are `\r\n`-normalized to `\n`).
pub fn set_text_replacements(map: HashMap<String, String>) {
    let normalized = map
        .into_iter()
        .map(|(k, v)| (normalize_newlines(&k), normalize_newlines(&v)))
        .collect();
    text_remap_cell().lock().unwrap().replacements = normalized;
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Parses a flat UTF-8 JSON object `{"source": "replacement", ...}` with zero extra dependencies.
pub fn parse_text_replacements_json(bytes: &[u8]) -> Result<HashMap<String, String>, String> {
    let input = std::str::from_utf8(bytes)
        .map_err(|e| format!("text-replace.json is not valid UTF-8: {e}"))?;
    let mut p = JsonParser::new(input);
    let map = p.parse_string_object()?;
    p.skip_ws();
    if !p.is_eof() {
        return Err("unexpected trailing characters in text-replace.json".into());
    }
    Ok(map)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Result<u8, String> {
        let b = self
            .peek()
            .ok_or_else(|| "unexpected EOF in text-replace.json".to_string())?;
        self.pos += 1;
        Ok(b)
    }

    fn parse_string_object(&mut self) -> Result<HashMap<String, String>, String> {
        self.skip_ws();
        if self.next_byte()? != b'{' {
            return Err("text-replace.json must be a JSON object".into());
        }
        let mut map = HashMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(map);
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.next_byte()? != b':' {
                return Err("expected ':' in text-replace.json".into());
            }
            self.skip_ws();
            let value = self.parse_string()?;
            map.insert(key, value);
            self.skip_ws();
            match self.next_byte()? {
                b',' => continue,
                b'}' => break,
                _ => return Err("expected ',' or '}' in text-replace.json".into()),
            }
        }
        Ok(map)
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated \\uXXXX escape in text-replace.json".into());
        }
        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "invalid \\uXXXX escape".to_string())?;
        let value = u16::from_str_radix(hex, 16)
            .map_err(|_| format!("invalid hex in \\u{hex}"))?;
        self.pos += 4;
        Ok(value)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.next_byte()? != b'"' {
            return Err("expected JSON string in text-replace.json".into());
        }
        let mut out = String::new();
        while !self.is_eof() {
            let start = self.pos;
            while self.pos < self.bytes.len()
                && self.bytes[self.pos] != b'"'
                && self.bytes[self.pos] != b'\\'
            {
                if self.bytes[self.pos] < 0x20 {
                    return Err("unescaped control character in JSON string".into());
                }
                self.pos += 1;
            }
            if self.pos > start {
                let slice = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| "invalid UTF-8 inside JSON string".to_string())?;
                out.push_str(slice);
            }
            match self.next_byte()? {
                b'"' => return Ok(out),
                b'\\' => match self.next_byte()? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let first = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&first) {
                            if self.next_byte()? != b'\\' || self.next_byte()? != b'u' {
                                return Err("unpaired high surrogate in JSON string".into());
                            }
                            let second = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&second) {
                                return Err("invalid low surrogate in JSON string".into());
                            }
                            let cp = 0x10000
                                + ((u32::from(first - 0xD800) << 10) | u32::from(second - 0xDC00));
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| "invalid surrogate codepoint".to_string())?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&first) {
                            return Err("unpaired low surrogate in JSON string".into());
                        } else {
                            let ch = char::from_u32(u32::from(first))
                                .ok_or_else(|| "invalid unicode escape".to_string())?;
                            out.push(ch);
                        }
                    }
                    other => return Err(format!("invalid JSON escape \\{}", other as char)),
                },
                _ => unreachable!(),
            }
        }
        Err("unterminated JSON string in text-replace.json".into())
    }
}

fn remap_char_with_table(c: char, table: &[u16; 65_536]) -> char {
    let cp = c as u32;
    if cp <= 0xFFFF {
        let mapped = table[cp as usize];
        if mapped != 0
            && let Some(out) = char::from_u32(u32::from(mapped))
        {
            return out;
        }
    }
    c
}

/// Applies active display-string substitution (`text-replace.json`) or character remap
/// (`text-codepage.bin`) for rendering/measurement. Replacement hits return their target
/// UTF-8 text directly without double-remapping through the codepage table.
pub fn prepare_display_text(text: &str) -> Cow<'_, str> {
    let guard = text_remap_cell().lock().unwrap();
    if guard.codepage.is_none() && guard.replacements.is_empty() {
        return Cow::Borrowed(text);
    }
    if !guard.replacements.is_empty() {
        if let Some(replaced) = guard.replacements.get(text) {
            return Cow::Owned(replaced.clone());
        }
        if text.contains('\r') {
            let norm = normalize_newlines(text);
            if let Some(replaced) = guard.replacements.get(&norm) {
                return Cow::Owned(replaced.clone());
            }
        }
    }
    if let Some(table) = guard.codepage.as_deref() {
        let mut out = String::with_capacity(text.len());
        let mut changed = false;
        for c in text.chars() {
            let mapped = remap_char_with_table(c, table);
            if mapped != c {
                changed = true;
            }
            out.push(mapped);
        }
        if changed {
            return Cow::Owned(out);
        }
    }
    Cow::Borrowed(text)
}

fn text_to_items(text: &str) -> Vec<TextItem> {
    let mut out = Vec::with_capacity(text.chars().count());
    for c in text.chars() {
        if c == '\r' {
            continue;
        } else if c == '\n' {
            out.push(TextItem::Newline);
        } else {
            out.push(TextItem::Char(c.to_string()));
        }
    }
    out
}

/// Applies active display-string substitution or character remap to a slice of `TextItem`s.
pub fn prepare_display_items(items: &[TextItem]) -> Cow<'_, [TextItem]> {
    let guard = text_remap_cell().lock().unwrap();
    if guard.codepage.is_none() && guard.replacements.is_empty() {
        return Cow::Borrowed(items);
    }
    if !guard.replacements.is_empty()
        && !items
            .iter()
            .any(|i| matches!(i, TextItem::Image { .. } | TextItem::Style(_)))
    {
        let mut joined = String::new();
        for item in items {
            match item {
                TextItem::Newline => joined.push('\n'),
                TextItem::Char(s) => {
                    for c in s.chars() {
                        if c != '\r' {
                            joined.push(c);
                        }
                    }
                }
                TextItem::Image { .. } | TextItem::Style(_) => {}
            }
        }
        if let Some(replaced) = guard.replacements.get(&joined) {
            return Cow::Owned(text_to_items(replaced));
        }
    }
    if let Some(table) = guard.codepage.as_deref() {
        let mut changed = false;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            match item {
                TextItem::Char(s) => {
                    let mut mapped_str = String::with_capacity(s.len());
                    for c in s.chars() {
                        let m = remap_char_with_table(c, table);
                        if m != c {
                            changed = true;
                        }
                        mapped_str.push(m);
                    }
                    out.push(TextItem::Char(mapped_str));
                }
                other => out.push(other.clone()),
            }
        }
        if changed {
            return Cow::Owned(out);
        }
    }
    Cow::Borrowed(items)
}

/// Registers in-memory outline fonts supplied by a browser/host runtime (no `fc-match` / `std::fs`).
pub fn set_host_fonts(
    primary: Option<(ab_glyph::FontArc, String)>,
    fallback: Option<(ab_glyph::FontArc, String)>,
) {
    let mut guard = host_fonts_cell().lock().unwrap();
    guard.primary = primary;
    guard.fallback = fallback;
}

pub fn host_default_font() -> Option<(ab_glyph::FontArc, String)> {
    let guard = host_fonts_cell().lock().unwrap();
    guard.primary.clone().or_else(|| guard.fallback.clone())
}

/// Rutas habituales si fontconfig no está disponible.
#[cfg(not(target_arch = "wasm32"))]
const FALLBACKS: &[&str] = &[
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSerifCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc",
    "/usr/share/fonts/OTF/ipag.ttf",
    "/usr/share/fonts/TTF/ipag.ttf",
    "/usr/share/fonts/truetype/fonts-japanese-gothic.ttf",
    "/usr/share/fonts/adobe-source-han-sans/SourceHanSans.ttc",
    "C:\\Windows\\Fonts\\YuGothM.ttc",
    "C:\\Windows\\Fonts\\msgothic.ttc",
    "C:\\Windows\\Fonts\\meiryo.ttc",
];

/// Busca una fuente con soporte japonés: config > fontconfig > rutas conocidas.
#[cfg(not(target_arch = "wasm32"))]
pub fn find_font(cfg_path: Option<&Path>, cfg_index: u32) -> Option<(PathBuf, u32)> {
    if let Some(p) = cfg_path {
        return Some((p.to_path_buf(), cfg_index));
    }
    if let Ok(out) = std::process::Command::new("fc-match")
        .args(["-f", "%{file}\n%{index}", "sans-serif:lang=ja"])
        .output()
    {
        let s = String::from_utf8_lossy(&out.stdout);
        let mut it = s.lines();
        if let Some(f) = it.next().filter(|f| !f.is_empty() && Path::new(f).exists()) {
            let idx = it.next().and_then(|i| i.trim().parse().ok()).unwrap_or(0);
            return Some((PathBuf::from(f), idx));
        }
    }
    FALLBACKS
        .iter()
        .map(Path::new)
        .find(|p| p.exists())
        .map(|p| (p.to_path_buf(), 0))
}

#[cfg(target_arch = "wasm32")]
pub fn find_font(_cfg_path: Option<&Path>, _cfg_index: u32) -> Option<(PathBuf, u32)> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
pub fn find_font_family(family: &str) -> Option<(PathBuf, u32, f32)> {
    let run_match = |query: &str| -> Option<(String, PathBuf, u32)> {
        let out = std::process::Command::new("fc-match")
            .args(["-f", "%{family}\n%{file}\n%{index}", query])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let output = String::from_utf8_lossy(&out.stdout);
        let mut lines = output.lines();
        let matched_family = lines.next()?.to_string();
        let path = PathBuf::from(lines.next()?);
        let index = lines.next()?.trim().parse().ok()?;
        path.is_file().then_some((matched_family, path, index))
    };
    let query = format!("{family}:lang=ja");
    if let Some((matched, path, index)) = run_match(&query)
        && matched
            .split(',')
            .any(|name| normalize_font_family(name) == normalize_font_family(family))
    {
        return Some((path, index, 1.0));
    }
    let scale = outline_size_scale_for_fallback(family);
    run_match(font_family_fallback_query(family))
        .map(|(_, path, index)| (path, index, scale))
        .or_else(|| find_font(None, 0).map(|(path, index)| (path, index, 1.0)))
}

#[cfg(target_arch = "wasm32")]
pub fn find_font_family(_family: &str) -> Option<(PathBuf, u32, f32)> {
    None
}

fn normalize_font_family(family: &str) -> String {
    family
        .chars()
        .filter(|character| !character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Sustituto de contorno cuando no hay `.lft`.
///
/// Ume Gothic / Ume P Gothic (梅フォント) publican anchos compatibles con
/// MS Gothic / MS PGothic. Medido en `ume-tgo4.ttf`: `unitsPerEm` 4096,
/// hhea y usWin ascent+descent = 4096 (celda/em = 1), avance de あ = 1 em
/// y de A = 0.5 em. Con eso `FONTHEIGHT` px = ancho del cuadratín.
/// Noto Sans CJK tiene celda/em = 1.448; el mismo cálculo encoge el cuerpo
/// (22 px pedidos → 15.2 px de あ).
///
/// El em no se multiplica. `FONTHEIGHT` es la altura del script
/// (docs/livenovel/text.html, 「フォントの高さ」). Un factor encima de eso
/// aplasta el contorno cuando hay borde.
pub(crate) fn outline_size_scale_for_fallback(_family: &str) -> f32 {
    1.0
}

/// Sustituto de contorno para un nombre del motor. `None` si no está en la lista
/// (entonces puede usarse un `.lft` del juego, o Noto).
///
/// Nombres vistos en los scripts: `ＭＳ ゴシック`, `ＭＳ Ｐゴシック` y nombres internos
/// de fuentes `.lft` (H20). El formato no está en el manual y el raster no se usa.
/// Ume publica el mismo cuadratín que MS Gothic y trae latino (`U+0020–U+007E`
/// y `U+00A0–U+017F`), no solo kana.
fn outline_family_query(family: &str) -> Option<&'static str> {
    match normalize_font_family(family).as_str() {
        "ｍｓゴシック" | "msgothic" | "jkゴシックm" | "jkgothicm" => {
            Some("Ume Gothic:style=Regular:lang=ja")
        }
        "ｍｓｐゴシック" | "mspgothic" => Some("Ume P Gothic:style=Regular:lang=ja"),
        "ｍｓ明朝" | "msmincho" => Some("Ume Mincho:style=Regular:lang=ja"),
        "ｍｓｐ明朝" | "mspmincho" => Some("Ume P Mincho:style=Regular:lang=ja"),
        "ｍｓｕｉゴシック" | "msuigothic" => Some("Ume UI Gothic:style=Regular:lang=ja"),
        _ => None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn font_family_fallback_query(family: &str) -> &'static str {
    outline_family_query(family).unwrap_or("Noto Sans CJK JP:style=Medium:lang=ja")
}

enum FontBackend {
    Outline {
        primary: ab_glyph::FontArc,
        fallback: Option<ab_glyph::FontArc>,
    },
    Pixel {
        font: Arc<LivePixelFont>,
        /// Optional outline fallback (primary overlay font + bundled CJK fallback) for
        /// characters absent from Japanese `.lft` bitmap fonts.
        fallback: Option<(ab_glyph::FontArc, Option<ab_glyph::FontArc>)>,
    },
}

/// Cache key for loaded `TextRenderer` instances across VM and renderers.
/// Exact-matched `.lft` pixel fonts are keyed by `(family, cell_height, bold/italic)`;
/// outline fonts are size-independent (`pixel_height = 0`, `pixel_style = 0`) so glyph caches
/// are shared across sizes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FontCacheKey {
    family: String,
    pixel_height: u16,
    pixel_style: u8,
}

impl FontCacheKey {
    pub fn for_request(
        family: &str,
        font_height: f32,
        font_style: u8,
        catalog: &PixelFontCatalog,
    ) -> Self {
        let req_h = font_height.round().clamp(1.0, f32::from(u16::MAX)) as u16;
        let req_style = font_style & 0x03;
        if outline_family_query(family).is_none()
            && !family.is_empty()
            && catalog.get_exact(family, req_h, req_style).is_some()
        {
            Self {
                family: family.to_string(),
                pixel_height: req_h,
                pixel_style: req_style,
            }
        } else {
            Self {
                family: family.to_string(),
                pixel_height: 0,
                pixel_style: 0,
            }
        }
    }
}

pub struct TextRenderer {
    backend: FontBackend,
    /// Etiqueta para logs (ruta TTF o `LivePixelFont:nombre`).
    face: String,
    /// Multiplica el em del contorno. `1` deja `FONTHEIGHT` tal cual.
    outline_size_scale: f32,
    cache: HashMap<(char, u32), Glyph>,
}

#[derive(Clone)]
struct Glyph {
    advance: f32,
    /// Desplazamiento del bitmap respecto a (pen_x, baseline).
    ox: i32,
    oy: i32,
    w: usize,
    h: usize,
    cov: Vec<u8>,
}

pub type Rendered = crate::rgba::RgbaImage;

impl TextRenderer {
    /// Carga perezosa (ab_glyph/ttf-parser): casi instantánea incluso con TTC CJK grandes.
    pub fn load(path: &Path, index: u32) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let font = ab_glyph::FontVec::try_from_vec_and_index(bytes, index)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            backend: FontBackend::Outline {
                primary: ab_glyph::FontArc::from(font),
                fallback: None,
            },
            face: path.display().to_string(),
            outline_size_scale: 1.0,
            cache: HashMap::new(),
        })
    }

    pub fn from_bytes(bytes: Vec<u8>, index: u32, face: String) -> Result<Self, String> {
        let font = ab_glyph::FontVec::try_from_vec_and_index(bytes, index)
            .map_err(|e| format!("{face}: {e}"))?;
        Ok(Self::from_font_arc(ab_glyph::FontArc::from(font), None, face))
    }

    pub fn from_font_arc(
        primary: ab_glyph::FontArc,
        fallback: Option<ab_glyph::FontArc>,
        face: String,
    ) -> Self {
        Self {
            backend: FontBackend::Outline { primary, fallback },
            face,
            outline_size_scale: 1.0,
            cache: HashMap::new(),
        }
    }

    pub fn load_lft(font: Arc<LivePixelFont>) -> Self {
        let fallback = host_outline_fallback_pair();
        let face = format!("LivePixelFont:{}", font.name);
        Self {
            backend: FontBackend::Pixel { font, fallback },
            face,
            outline_size_scale: 1.0,
            cache: HashMap::new(),
        }
    }

    pub fn load_lft_with_fallback(
        font: Arc<LivePixelFont>,
        primary_fallback: ab_glyph::FontArc,
        secondary_fallback: Option<ab_glyph::FontArc>,
    ) -> Self {
        let face = format!("LivePixelFont:{}", font.name);
        Self {
            backend: FontBackend::Pixel {
                font,
                fallback: Some((primary_fallback, secondary_fallback)),
            },
            face,
            outline_size_scale: 1.0,
            cache: HashMap::new(),
        }
    }

    pub fn face(&self) -> &str {
        &self.face
    }

    pub fn is_pixel_font(&self) -> bool {
        matches!(self.backend, FontBackend::Pixel { .. })
    }

    fn baked_style(&self) -> u8 {
        match &self.backend {
            FontBackend::Pixel { font, .. } => font.font_style & (STYLE_BOLD | STYLE_ITALIC),
            FontBackend::Outline { .. } => 0,
        }
    }

    /// Resuelve `FONTNAME` para una altura y estilo dados: primero coincidencia exacta en
    /// catálogo `.lft` (`(family, cell_height, bold/italic)`, idéntico a `TPixelFontManager`),
    /// y si no existe coincidencia exacta cae a fuentes de contorno (Web host o TTF del sistema).
    pub fn load_family_for_size(
        family: &str,
        font_height: f32,
        font_style: u8,
        catalog: &PixelFontCatalog,
        outline_override: Option<(PathBuf, u32)>,
    ) -> Option<Self> {
        let req_h = font_height.round().clamp(1.0, f32::from(u16::MAX)) as u16;
        let req_style = font_style & 0x03;
        // Un nombre con sustituto de contorno no pasa por el `.lft` embebido.
        if outline_family_query(family).is_none()
            && !family.is_empty()
            && let Some(pixel) = catalog.get_exact(family, req_h, req_style)
        {
            let renderer = Self::load_lft(pixel);
            log::info!(
                "font family {family:?} ({req_h}px style={req_style}) using {}",
                renderer.face()
            );
            return Some(renderer);
        }
        Self::load_outline_family(family, outline_override)
    }

    /// Resuelve `FONTNAME`: primero catálogo `.lft`, luego fuentes host (Web) o TTF del sistema.
    pub fn load_family(
        family: &str,
        catalog: &PixelFontCatalog,
        outline_override: Option<(PathBuf, u32)>,
    ) -> Option<Self> {
        // Un nombre con sustituto de contorno no pasa por el `.lft` embebido.
        if outline_family_query(family).is_none()
            && !family.is_empty()
            && let Some(pixel) = catalog.get(family)
        {
            let renderer = Self::load_lft(pixel);
            log::info!("font family {family:?} using {}", renderer.face());
            return Some(renderer);
        }
        Self::load_outline_family(family, outline_override)
    }

    fn load_outline_family(
        family: &str,
        outline_override: Option<(PathBuf, u32)>,
    ) -> Option<Self> {
        if outline_override.is_none() {
            let guard = host_fonts_cell().lock().unwrap();
            if let Some((primary, face)) = guard.primary.clone() {
                let fallback = guard.fallback.as_ref().map(|(f, _)| f.clone());
                drop(guard);
                let mut renderer = Self::from_font_arc(primary, fallback, face);
                renderer.outline_size_scale = outline_size_scale_for_fallback(family);
                return Some(renderer);
            } else if let Some((fallback, face)) = guard.fallback.clone() {
                drop(guard);
                let mut renderer = Self::from_font_arc(fallback, None, face);
                renderer.outline_size_scale = outline_size_scale_for_fallback(family);
                return Some(renderer);
            }
        }
        let outline = outline_override
            .map(|(path, index)| (path, index, 1.0))
            .or_else(|| {
                if family.is_empty() {
                    find_font(None, 0).map(|(path, index)| (path, index, 1.0))
                } else {
                    find_font_family(family)
                }
            })?;
        match Self::load(&outline.0, outline.1) {
            Ok(mut renderer) => {
                renderer.outline_size_scale = outline.2;
                log::info!(
                    "font family {family:?} using outline {} size {:.3}",
                    renderer.face(),
                    renderer.outline_size_scale
                );
                Some(renderer)
            }
            Err(error) => {
                log::warn!("cannot load font family {family:?}: {error}");
                None
            }
        }
    }

    pub fn size_for_cell_height(&self, height: f32) -> f32 {
        match &self.backend {
            FontBackend::Outline { .. } => {
                // LiveMaker FONTHEIGHT maps directly to Windows GDI CreateFont(-FONTHEIGHT),
                // i.e. the EM square height. Dividing by Noto Sans CJK's hhea ratio (1.448)
                // shrank glyphs by ~31% relative to native Windows rendering.
                (height * self.outline_size_scale).max(1.0)
            }
            // Pixel: `px` = altura de celda pedida; el raster escala desde cell_height nativo.
            FontBackend::Pixel { .. } => height,
        }
    }

    pub fn measure_text_width(&mut self, text: &str, px: f32) -> f32 {
        self.measure_text_width_styled(text, px, 0)
    }

    pub fn measure_text_width_styled(&mut self, text: &str, px: f32, font_style: u8) -> f32 {
        let prepared = prepare_display_text(text);
        self.measure_text_width_raw_styled(&prepared, px, font_style)
    }

    pub(crate) fn measure_text_width_raw_styled(
        &mut self,
        text: &str,
        px: f32,
        font_style: u8,
    ) -> f32 {
        let synth_style = font_style & !self.baked_style();
        let bold_extra = if (synth_style & STYLE_BOLD) != 0 {
            bold_extra_advance(px)
        } else {
            0.0
        };
        text.chars()
            .filter(|&c| c != '\r' && c != '\n')
            .map(|character| self.glyph(character, px).advance + bold_extra)
            .sum()
    }

    /// Pluma al final del texto, con el mismo corte de línea que `render`.
    /// `(x, y)` es el borde izquierdo del siguiente glifo y el tope de su línea.
    pub fn pen_after(
        &mut self,
        items: &[TextItem],
        width: f32,
        px: f32,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> (f32, f32) {
        self.pen_after_spaced(items, width, px, 0.0, images)
    }

    /// Pluma al final del texto con `line_space` explícito (`Prop::LINESPACE`).
    pub fn pen_after_spaced(
        &mut self,
        items: &[TextItem],
        width: f32,
        px: f32,
        line_space: f32,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> (f32, f32) {
        self.pen_after_styled(items, width, px, line_space, 0, images)
    }

    /// Pluma al final del texto con `line_space` y `font_style` explícitos (idéntico al layout de render).
    pub fn pen_after_styled(
        &mut self,
        items: &[TextItem],
        width: f32,
        px: f32,
        line_space: f32,
        font_style: u8,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> (f32, f32) {
        let prepared = prepare_display_items(items);
        let (_, line_h) = self.line_metrics(px);
        let line_step = (line_h + line_space.max(0.0)).max(1.0);
        let lines = self.layout_items(&prepared, width.max(1.0), px, line_h, font_style, images);
        let last_idx = lines.len().saturating_sub(1);
        let x = lines.last().map(|l| l.width).unwrap_or(0.0);
        let y = last_idx as f32 * line_step;
        (x, y)
    }

    /// Total rendered pixel height of `items` wrapped to `width` (for `@HistoryCount` / `CallHist`).
    pub fn measure_total_height(
        &mut self,
        items: &[TextItem],
        width: f32,
        px: f32,
        line_space: f32,
        font_style: u8,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> u32 {
        if items.is_empty() {
            return 0;
        }
        let prepared = prepare_display_items(items);
        let (_, line_h) = self.line_metrics(px);
        let line_step = (line_h + line_space.max(0.0)).max(1.0);
        let lines = self.layout_items(&prepared, width.max(1.0), px, line_h, font_style, images);
        (lines.len() as f32 * line_step).ceil().max(0.0) as u32
    }

    fn layout_items(
        &mut self,
        items: &[TextItem],
        max_w: f32,
        px: f32,
        line_h: f32,
        base_style: u8,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> Vec<LayoutLine> {
        let mut lines = vec![LayoutLine::default()];
        let mut cur_color: Option<u32> = None;
        let mut cur_style: u8 = base_style;
        let push_char = |lines: &mut Vec<LayoutLine>,
                         ch: char,
                         advance: f32,
                         color: Option<u32>,
                         style: u8| {
            let elem = LayoutElem::Char {
                ch,
                advance,
                color,
                font_style: style,
            };
            let line = lines.last_mut().unwrap();
            if line.width + advance > max_w && !line.elems.is_empty() {
                // CJK kinsoku (行頭禁則): avoid starting a wrapped line with a closing bracket
                // or punctuation mark by pulling the preceding non-kinsoku char onto the new line.
                if is_kinsoku_line_start(ch) && line.elems.len() >= 2 {
                    let mut moved = Vec::new();
                    while line.elems.len() >= 2 && moved.len() < 2 {
                        let prev = line.elems.pop().unwrap();
                        line.width -= prev.advance();
                        let keep_pulling = matches!(
                            prev,
                            LayoutElem::Char { ch: pc, .. } if is_kinsoku_line_start(pc)
                        );
                        moved.push(prev);
                        if !keep_pulling {
                            break;
                        }
                    }
                    moved.reverse();
                    let mut next_line = LayoutLine::default();
                    for m in moved {
                        next_line.width += m.advance();
                        next_line.elems.push(m);
                    }
                    next_line.width += advance;
                    next_line.elems.push(elem);
                    lines.push(next_line);
                } else {
                    lines.push(LayoutLine {
                        width: advance,
                        elems: vec![elem],
                    });
                }
            } else {
                line.width += advance;
                line.elems.push(elem);
            }
        };

        let baked_style = self.baked_style();
        for item in items {
            match item {
                TextItem::Newline => {
                    lines.push(LayoutLine::default());
                }
                TextItem::Style(st) => {
                    cur_color = st.color;
                    cur_style = st.font_style.unwrap_or(base_style);
                }
                TextItem::Char(text) => {
                    let bold_extra = if ((cur_style & !baked_style) & STYLE_BOLD) != 0 {
                        bold_extra_advance(px)
                    } else {
                        0.0
                    };
                    for c in text.chars() {
                        if c == '\r' {
                            continue;
                        }
                        if c == '\n' {
                            lines.push(LayoutLine::default());
                            continue;
                        }
                        let advance = self.glyph(c, px).advance + bold_extra;
                        push_char(&mut lines, c, advance, cur_color, cur_style);
                    }
                }
                TextItem::Image { source, align } => {
                    let Some(image) = images.get(source) else {
                        continue;
                    };
                    let (iw, ih) = inline_image_size(image, line_h);
                    let elem = LayoutElem::Image {
                        source: source.clone(),
                        align: *align,
                        w: iw,
                        h: ih,
                    };
                    let line = lines.last_mut().unwrap();
                    if line.width + iw > max_w && !line.elems.is_empty() {
                        lines.push(LayoutLine {
                            width: iw,
                            elems: vec![elem],
                        });
                    } else {
                        line.width += iw;
                        line.elems.push(elem);
                    }
                }
            }
        }
        lines
    }

    fn line_metrics(&self, px: f32) -> (f32, f32) {
        match &self.backend {
            FontBackend::Outline { primary: font, .. } => {
                use ab_glyph::{Font, ScaleFont};
                let sf = font.as_scaled(px);
                // Clamp Noto CJK's oversized hhea ascent (1.16*em) to match GDI CJK baseline.
                let ascent = sf.ascent().min(px * 0.88);
                let line_h = px.max(1.0);
                (ascent, line_h)
            }
            FontBackend::Pixel { font, .. } => {
                let scale = if font.cell_height > 0 {
                    px / f32::from(font.cell_height)
                } else {
                    1.0
                };
                let ascent = f32::from(font.ascent) * scale;
                (ascent, px.max(1.0))
            }
        }
    }

    fn rasterize_outline(
        primary: &ab_glyph::FontArc,
        fallback: Option<&ab_glyph::FontArc>,
        c: char,
        px: f32,
    ) -> Glyph {
        use ab_glyph::{Font, ScaleFont};
        let primary_id = primary.glyph_id(c);
        let (font, id) = if primary_id.0 != 0 {
            (primary, primary_id)
        } else if let Some(fb) = fallback {
            let fb_id = fb.glyph_id(c);
            if fb_id.0 != 0 {
                (fb, fb_id)
            } else {
                (primary, primary_id)
            }
        } else {
            (primary, primary_id)
        };
        let sf = font.as_scaled(px);
        let advance = sf.h_advance(id);
        let g = id.with_scale_and_position(px, ab_glyph::point(0.0, 0.0));
        match font.outline_glyph(g) {
            Some(og) => {
                let b = og.px_bounds();
                let (w, h) = (b.width().ceil() as usize, b.height().ceil() as usize);
                let mut cov = vec![0u8; w * h];
                og.draw(|x, y, v| {
                    let i = y as usize * w + x as usize;
                    if i < cov.len() {
                        cov[i] = (v.clamp(0.0, 1.0) * 255.0) as u8;
                    }
                });
                Glyph {
                    advance,
                    ox: b.min.x.floor() as i32,
                    oy: b.min.y.floor() as i32,
                    w,
                    h,
                    cov,
                }
            }
            None => Glyph {
                advance,
                ox: 0,
                oy: 0,
                w: 0,
                h: 0,
                cov: vec![],
            },
        }
    }

    fn glyph(&mut self, c: char, px: f32) -> Glyph {
        let key = (c, (px * 4.0) as u32);
        if let Some(g) = self.cache.get(&key) {
            return g.clone();
        }
        let glyph = match &self.backend {
            FontBackend::Outline { primary, fallback } => {
                Self::rasterize_outline(primary, fallback.as_ref(), c, px)
            }
            FontBackend::Pixel { font, fallback } => {
                if let Some(g) = font.try_raster(c, px) {
                    Glyph {
                        advance: g.advance,
                        ox: g.ox,
                        oy: g.oy,
                        w: g.w,
                        h: g.h,
                        cov: g.cov,
                    }
                } else if let Some((primary, secondary)) = fallback {
                    Self::rasterize_outline(primary, secondary.as_ref(), c, px)
                } else {
                    Glyph {
                        advance: 0.0,
                        ox: 0,
                        oy: 0,
                        w: 0,
                        h: 0,
                        cov: vec![],
                    }
                }
            }
        };
        self.cache.insert(key, glyph.clone());
        glyph
    }

    /// Dibuja `items` dentro de una caja w×h con ajuste de línea.
    pub fn render(
        &mut self,
        items: &[TextItem],
        w: u32,
        h: u32,
        px: f32,
        color: [u8; 4],
        shadow: bool,
    ) -> Rendered {
        self.render_aligned(items, w, h, px, color, shadow, 0)
    }

    /// Igual que `render`, alineando cada línea a la izquierda (0), centro (1) o derecha (2).
    pub fn render_aligned(
        &mut self,
        items: &[TextItem],
        w: u32,
        h: u32,
        px: f32,
        color: [u8; 4],
        shadow: bool,
        align: u8,
    ) -> Rendered {
        self.render_aligned_with_images(
            items,
            w,
            h,
            px,
            color,
            shadow,
            [0, 0, 0, color[3] / 2 + 64],
            false,
            [0, 0, 0, 255],
            align,
            &HashMap::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_aligned_with_images(
        &mut self,
        items: &[TextItem],
        w: u32,
        h: u32,
        px: f32,
        color: [u8; 4],
        shadow: bool,
        shadow_color: [u8; 4],
        border: bool,
        border_color: [u8; 4],
        align: u8,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> Rendered {
        self.render_aligned_with_images_spaced(
            items,
            w,
            h,
            px,
            0.0,
            color,
            shadow,
            shadow_color,
            border,
            border_color,
            align,
            images,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_aligned_with_images_spaced(
        &mut self,
        items: &[TextItem],
        w: u32,
        h: u32,
        px: f32,
        line_space: f32,
        color: [u8; 4],
        shadow: bool,
        shadow_color: [u8; 4],
        border: bool,
        border_color: [u8; 4],
        align: u8,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> Rendered {
        let prepared = prepare_display_items(items);
        self.render_aligned_with_images_spaced_raw(
            &prepared,
            w,
            h,
            px,
            line_space,
            color,
            shadow,
            shadow_color,
            border,
            border_color,
            align,
            images,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_aligned_with_images_spaced_raw(
        &mut self,
        items: &[TextItem],
        w: u32,
        h: u32,
        px: f32,
        line_space: f32,
        color: [u8; 4],
        shadow: bool,
        shadow_color: [u8; 4],
        border: bool,
        border_color: [u8; 4],
        align: u8,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> Rendered {
        self.render_styled_raw(
            items,
            w,
            h,
            px,
            line_space,
            color,
            0,
            shadow,
            shadow_color,
            border,
            border_color,
            align,
            0,
            images,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_styled(
        &mut self,
        items: &[TextItem],
        w: u32,
        h: u32,
        px: f32,
        line_space: f32,
        color: [u8; 4],
        font_style: u8,
        shadow: bool,
        shadow_color: [u8; 4],
        border: bool,
        border_color: [u8; 4],
        align: u8,
        scroll_y: i32,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> Rendered {
        let prepared = prepare_display_items(items);
        self.render_styled_raw(
            &prepared,
            w,
            h,
            px,
            line_space,
            color,
            font_style,
            shadow,
            shadow_color,
            border,
            border_color,
            align,
            scroll_y,
            images,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_styled_raw(
        &mut self,
        items: &[TextItem],
        w: u32,
        h: u32,
        px: f32,
        line_space: f32,
        color: [u8; 4],
        font_style: u8,
        shadow: bool,
        shadow_color: [u8; 4],
        border: bool,
        border_color: [u8; 4],
        align: u8,
        scroll_y: i32,
        images: &HashMap<String, Arc<crate::gal::Image>>,
    ) -> Rendered {
        let (w, h) = (w.max(1), h.max(1));
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        let (ascent, line_h) = self.line_metrics(px);
        let line_step = (line_h + line_space.max(0.0)).max(1.0);
        let lines = self.layout_items(items, w as f32, px, line_h, font_style, images);

        let blend_px = |rgba: &mut [u8], px_: i32, py_: i32, cov: u32, col: [u8; 4]| {
            if cov == 0 || px_ < 0 || py_ < 0 || px_ >= w as i32 || py_ >= h as i32 {
                return;
            }
            let o = ((py_ as u32 * w + px_ as u32) * 4) as usize;
            let sa = cov * col[3] as u32 / 255;
            let da = rgba[o + 3] as u32;
            let oa = sa + da * (255 - sa) / 255;
            if oa == 0 {
                return;
            }
            for c in 0..3 {
                rgba[o + c] = ((col[c] as u32 * sa
                    + rgba[o + c] as u32 * da * (255 - sa) / 255)
                    / oa) as u8;
            }
            rgba[o + 3] = oa as u8;
        };

        let baked_style = self.baked_style();
        let blit_glyph =
            |rgba: &mut [u8], g: &Glyph, pen_x: f32, top: f32, col: [u8; 4], style: u8| {
                let synth_style = style & !baked_style;
                let bold = (synth_style & STYLE_BOLD) != 0;
                let italic = (synth_style & STYLE_ITALIC) != 0;
                let baseline = (top + ascent).round() as i32;
                let base_gx = pen_x.round() as i32 + g.ox;
                let base_gy = baseline + g.oy;
                let passes: &[i32] = if bold { &[0, 1] } else { &[0] };
                for &dx_pass in passes {
                    for row in 0..g.h {
                        let py_ = base_gy + row as i32;
                        if py_ < 0 || py_ >= h as i32 {
                            continue;
                        }
                        let shear = if italic {
                            ((baseline - py_) as f32 * 0.22).round() as i32
                        } else {
                            0
                        };
                        for colx in 0..g.w {
                            let cov = g.cov[row * g.w + colx] as u32;
                            if cov == 0 {
                                continue;
                            }
                            let px_ = base_gx + colx as i32 + dx_pass + shear;
                            blend_px(rgba, px_, py_, cov, col);
                        }
                    }
                }
            };

        let draw_hline = |rgba: &mut [u8], x0: i32, x1: i32, y0: i32, thick: i32, col: [u8; 4]| {
            let x_start = x0.max(0);
            let x_end = x1.min(w as i32);
            if x_start >= x_end {
                return;
            }
            for dy in 0..thick.max(1) {
                let py_ = y0 + dy;
                if py_ < 0 || py_ >= h as i32 {
                    continue;
                }
                for px_ in x_start..x_end {
                    blend_px(rgba, px_, py_, 255, col);
                }
            }
        };

        let line_thick = (px / 14.0).round().max(1.0) as i32;

        for (line_idx, line) in lines.iter().enumerate() {
            let y = line_idx as f32 * line_step - scroll_y as f32;
            if y + line_step <= 0.0 {
                continue;
            }
            if y >= h as f32 {
                break;
            }
            let remaining = (w as f32 - line.width).max(0.0);
            let mut x = match align {
                1 => remaining / 2.0,
                2 => remaining,
                _ => 0.0,
            };
            for elem in &line.elems {
                match elem {
                    LayoutElem::Char {
                        ch,
                        advance,
                        color: override_color,
                        font_style: elem_style,
                    } => {
                        let g = self.glyph(*ch, px);
                        let draw_col = override_color
                            .map(|c| tcolor(c as i64, color[3]))
                            .unwrap_or(color);
                        if shadow {
                            blit_glyph(&mut rgba, &g, x + 2.0, y + 2.0, shadow_color, *elem_style);
                        }
                        if border {
                            for (dx, dy) in [
                                (-1.0, 0.0),
                                (1.0, 0.0),
                                (0.0, -1.0),
                                (0.0, 1.0),
                                (-1.0, -1.0),
                                (1.0, -1.0),
                                (-1.0, 1.0),
                                (1.0, 1.0),
                            ] {
                                blit_glyph(
                                    &mut rgba,
                                    &g,
                                    x + dx,
                                    y + dy,
                                    border_color,
                                    *elem_style,
                                );
                            }
                        }
                        blit_glyph(&mut rgba, &g, x, y, draw_col, *elem_style);
                        let x0 = x.round() as i32;
                        let x1 = (x + *advance).round() as i32;
                        if (*elem_style & STYLE_UNDERLINE) != 0 {
                            let uy = (y + ascent + (px * 0.08).max(1.0)).round() as i32;
                            if shadow {
                                draw_hline(&mut rgba, x0 + 2, x1 + 2, uy + 2, line_thick, shadow_color);
                            }
                            draw_hline(&mut rgba, x0, x1, uy, line_thick, draw_col);
                        }
                        if (*elem_style & STYLE_STRIKEOUT) != 0 {
                            let sy = (y + ascent * 0.62).round() as i32;
                            draw_hline(&mut rgba, x0, x1, sy, line_thick, draw_col);
                        }
                        x += *advance;
                    }
                    LayoutElem::Image {
                        source,
                        align: img_align,
                        w: iw,
                        h: ih,
                    } => {
                        if let Some(image) = images.get(source) {
                            blit_inline_image(
                                &mut rgba,
                                (w, h),
                                image,
                                (
                                    x.round() as i32,
                                    (y + inline_image_vertical_offset(*img_align, line_h, *ih))
                                        .round() as i32,
                                ),
                                (iw.round().max(1.0) as u32, ih.round().max(1.0) as u32),
                            );
                        }
                        x += *iw;
                    }
                }
            }
        }
        Rendered::new(w, h, rgba).expect("text rasterizer creates a valid RGBA image")
    }
}

const STYLE_BOLD: u8 = 1;
const STYLE_ITALIC: u8 = 2;
const STYLE_UNDERLINE: u8 = 4;
const STYLE_STRIKEOUT: u8 = 8;

fn bold_extra_advance(px: f32) -> f32 {
    if px >= 12.0 { 1.0 } else { 0.5 }
}

/// CJK kinsoku (行頭禁則文字): characters that should not start a wrapped line.
fn is_kinsoku_line_start(c: char) -> bool {
    matches!(
        c,
        '」' | '』'
            | '）'
            | '】'
            | '》'
            | '〉'
            | '〕'
            | '｝'
            | '〗'
            | '〙'
            | '〛'
            | '］'
            | ')'
            | ']'
            | '}'
            | '。'
            | '、'
            | '，'
            | '．'
            | '.'
            | ','
            | '：'
            | '；'
            | ':'
            | ';'
            | '？'
            | '！'
            | '?'
            | '!'
            | '・'
            | 'ー'
            | '〜'
            | '～'
            | '…'
            | '‥'
            | '々'
            | 'ゝ'
            | 'ゞ'
            | 'ヽ'
            | 'ヾ'
            | 'ぁ'
            | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ゎ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
            | 'ヮ'
            | 'ヵ'
            | 'ヶ'
    )
}

#[derive(Default)]
struct LayoutLine {
    width: f32,
    elems: Vec<LayoutElem>,
}

enum LayoutElem {
    Char {
        ch: char,
        advance: f32,
        color: Option<u32>,
        font_style: u8,
    },
    Image {
        source: String,
        align: u8,
        w: f32,
        h: f32,
    },
}

impl LayoutElem {
    fn advance(&self) -> f32 {
        match self {
            LayoutElem::Char { advance, .. } => *advance,
            LayoutElem::Image { w, .. } => *w,
        }
    }
}

fn inline_image_size(image: &crate::gal::Image, line_height: f32) -> (f32, f32) {
    if image.w == 0 || image.h == 0 {
        return (0.0, 0.0);
    }
    let scale = (line_height / image.h as f32).min(1.0);
    (image.w as f32 * scale, image.h as f32 * scale)
}

fn inline_image_vertical_offset(align: u8, line_height: f32, image_height: f32) -> f32 {
    match align {
        4 => 0.0,
        5 => (line_height - image_height).max(0.0),
        _ => (line_height - image_height).max(0.0) / 2.0,
    }
}

fn blit_inline_image(
    target: &mut [u8],
    target_size: (u32, u32),
    image: &crate::gal::Image,
    position: (i32, i32),
    size: (u32, u32),
) {
    if image.w == 0 || image.h == 0 || size.0 == 0 || size.1 == 0 {
        return;
    }
    for y in 0..size.1 {
        let target_y = position.1 + y as i32;
        if !(0..target_size.1 as i32).contains(&target_y) {
            continue;
        }
        let source_y = (y as u64 * image.h as u64 / size.1 as u64) as usize;
        for x in 0..size.0 {
            let target_x = position.0 + x as i32;
            if !(0..target_size.0 as i32).contains(&target_x) {
                continue;
            }
            let source_x = (x as u64 * image.w as u64 / size.0 as u64) as usize;
            let source_offset = (source_y * image.w as usize + source_x) * 4;
            let target_offset =
                (target_y as usize * target_size.0 as usize + target_x as usize) * 4;
            let source_alpha = image.rgba[source_offset + 3] as u32;
            if source_alpha == 0 {
                continue;
            }
            let target_alpha = target[target_offset + 3] as u32;
            let output_alpha = source_alpha + target_alpha * (255 - source_alpha) / 255;
            for channel in 0..3 {
                target[target_offset + channel] = ((image.rgba[source_offset + channel] as u32
                    * source_alpha
                    + target[target_offset + channel] as u32 * target_alpha * (255 - source_alpha)
                        / 255)
                    / output_alpha) as u8;
            }
            target[target_offset + 3] = output_alpha as u8;
        }
    }
}

/// TColor de Delphi (0x00BBGGRR) -> RGBA.
pub fn tcolor(v: i64, alpha: u8) -> [u8; 4] {
    let v = v as u32;
    [
        (v & 0xFF) as u8,
        ((v >> 8) & 0xFF) as u8,
        ((v >> 16) & 0xFF) as u8,
        alpha,
    ]
}

#[cfg(test)]
fn em_size_for_cell_height(height: f32, cell_height: f32) -> f32 {
    if height.is_finite() && height > 0.0 && cell_height.is_finite() && cell_height > 0.0 {
        height / cell_height
    } else {
        height
    }
}

#[cfg(test)]
mod tests {
    use super::{
        TextRenderer, blit_inline_image, em_size_for_cell_height, font_family_fallback_query,
        inline_image_vertical_offset, outline_size_scale_for_fallback,
    };
    use crate::gal::Image;
    use crate::lft::{PixelFontCatalog, build_synthetic_lft};
    use crate::scene::TextItem;
    use std::collections::HashMap;

    #[test]
    fn font_size_matches_requested_cell_height() {
        assert!((em_size_for_cell_height(22.0, 1.1) - 20.0).abs() < f32::EPSILON);
        assert_eq!(em_size_for_cell_height(22.0, 0.0), 22.0);
    }

    #[test]
    fn ms_gothic_uses_a_metric_compatible_fallback() {
        assert_eq!(
            font_family_fallback_query("ＭＳ ゴシック"),
            "Ume Gothic:style=Regular:lang=ja"
        );
        assert_eq!(
            font_family_fallback_query("MS Gothic"),
            "Ume Gothic:style=Regular:lang=ja"
        );
        assert_eq!(
            font_family_fallback_query("ＭＳ Ｐゴシック"),
            "Ume P Gothic:style=Regular:lang=ja"
        );
        assert_eq!(
            font_family_fallback_query("MS PGothic"),
            "Ume P Gothic:style=Regular:lang=ja"
        );
        assert_eq!(
            font_family_fallback_query("JKゴシックM"),
            "Ume Gothic:style=Regular:lang=ja"
        );
        assert_eq!(
            font_family_fallback_query("ＭＳ　Ｐゴシック"),
            "Ume P Gothic:style=Regular:lang=ja"
        );
        assert_eq!(outline_size_scale_for_fallback("ＭＳ ゴシック"), 1.0);
        assert_eq!(outline_size_scale_for_fallback("Noto Sans CJK JP"), 1.0);
    }

    fn test_font() -> std::path::PathBuf {
        std::env::var_os("LIVENYAN_TEST_FONT")
            .expect("LIVENYAN_TEST_FONT")
            .into()
    }

    #[test]
    #[ignore = "necesita LIVENYAN_TEST_FONT (ume-tgo4.ttf de Ume Gothic)"]
    fn jk_gothic_skips_the_embedded_pixel_font() {
        let path = test_font();
        let path = path.as_path();
        let (name, _, _) = encoding_rs::SHIFT_JIS.encode("JKゴシックM");
        let cov = [255u8; 16];
        let bytes = build_synthetic_lft(&name, &[(u16::from(b'A'), 4, &cov)]);
        let font = crate::lft::LivePixelFont::parse(&bytes).expect("synthetic lft");
        assert_eq!(font.name, "JKゴシックM");
        let mut catalog = PixelFontCatalog::default();
        catalog.insert_parsed(font);
        let mut renderer = TextRenderer::load_family("JKゴシックM", &catalog, None).expect("ume");
        assert!(!renderer.is_pixel_font());
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        assert!(renderer.face().contains(stem));
        let latin = renderer.glyph('A', renderer.size_for_cell_height(16.0));
        let kana = renderer.glyph('あ', renderer.size_for_cell_height(16.0));
        assert!(latin.advance > 1.0);
        assert!(kana.advance > latin.advance);
    }

    #[test]
    #[ignore = "necesita LIVENYAN_TEST_FONT (ume-tgo4.ttf de Ume Gothic)"]
    fn ume_em_matches_the_script_height() {
        let path = test_font();
        let path = path.as_path();
        let mut font = TextRenderer::load(path, 0).expect("ume");
        let height = 16.0;
        let glyph = font.glyph('大', font.size_for_cell_height(height));
        assert!((glyph.advance - height).abs() < 0.05);
    }

    #[test]
    #[ignore = "necesita LIVENYAN_TEST_FONT (ume-tgo4.ttf de Ume Gothic)"]
    fn pen_after_wraps_like_the_raster() {
        let path = test_font();
        let path = path.as_path();
        let mut font = TextRenderer::load(path, 0).expect("ume");
        let px = 16.0;
        let advance = font.glyph('大', px).advance;
        let items = vec![TextItem::Char("大大大大".into())];
        let (x, y) = font.pen_after(&items, advance * 3.0, px, &HashMap::new());
        assert!((x - advance).abs() < 0.05);
        let (_, line_h) = font.line_metrics(px);
        assert!((y - line_h).abs() < 0.05);
    }

    #[test]
    fn inline_image_composites_rgba_pixels_into_text_surface() {
        let image = Image {
            w: 1,
            h: 1,
            rgba: vec![240, 40, 20, 255],
            frames: vec![],
            delays: vec![],
        };
        let mut target = vec![0; 2 * 2 * 4];

        blit_inline_image(&mut target, (2, 2), &image, (1, 0), (1, 1));

        assert_eq!(&target[4..8], &[240, 40, 20, 255]);
        assert_eq!(&target[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn inline_image_vertical_alignment_supports_top_center_and_bottom() {
        assert_eq!(inline_image_vertical_offset(4, 20.0, 10.0), 0.0);
        assert_eq!(inline_image_vertical_offset(3, 20.0, 10.0), 5.0);
        assert_eq!(inline_image_vertical_offset(5, 20.0, 10.0), 10.0);
    }

    #[test]
    fn text_codepage_and_replacements_remap_without_double_remapping() {
        use super::{
            TEXT_CODEPAGE_BYTES, clear_text_remaps, parse_text_replacements_json,
            prepare_display_items, prepare_display_text, set_text_codepage, set_text_replacements,
        };
        let _guard = REMAP_TEST_LOCK.lock().unwrap();
        clear_text_remaps();

        let mut table = vec![0u8; TEXT_CODEPAGE_BYTES];
        let mut set_pair = |src: char, dst: char| {
            let idx = (src as usize) * 2;
            table[idx..idx + 2].copy_from_slice(&(dst as u16).to_le_bytes());
        };
        set_pair('諜', '请');
        set_pair('輛', '运');
        set_pair('顱', '应');
        // Intentionally make a target char also a source char to prove replacements never double-remap.
        set_pair('检', '誤');
        set_text_codepage(Some(&table)).unwrap();

        let json = r#"{"チェックする":"\u3000\u3000\u68c0\u67e5\u3000\u3000","A\r\nB":"line1\r\nline2"}"#.as_bytes();
        let map = parse_text_replacements_json(json).unwrap();
        set_text_replacements(map);

        // Codepage remap applies to non-replaced strings
        assert_eq!(
            prepare_display_text("諜再次輛行顱用程序").as_ref(),
            "请再次运行应用程序"
        );
        // Exact replacement returns clean UTF-8 without double-remapping '检' -> '誤'
        assert_eq!(
            prepare_display_text("チェックする").as_ref(),
            "\u{3000}\u{3000}检查\u{3000}\u{3000}"
        );
        // CRLF/LF normalized replacement
        assert_eq!(prepare_display_text("A\nB").as_ref(), "line1\nline2");

        // Item-level replacement works across TextItem::Char and TextItem::Newline
        let items = vec![
            TextItem::Char("A".into()),
            TextItem::Newline,
            TextItem::Char("B".into()),
        ];
        let prepared = prepare_display_items(&items);
        let flat: String = prepared
            .iter()
            .map(|it| match it {
                TextItem::Newline => "\n",
                TextItem::Char(s) => s.as_str(),
                TextItem::Image { .. } | TextItem::Style(_) => "",
            })
            .collect();
        assert_eq!(flat, "line1\nline2");

        // Reject invalid codepage sizes & surrogate targets
        assert!(set_text_codepage(Some(&[0u8; 10])).is_err());
        let mut bad = vec![0u8; TEXT_CODEPAGE_BYTES];
        bad[0x41 * 2..0x41 * 2 + 2].copy_from_slice(&0xD800u16.to_le_bytes());
        assert!(set_text_codepage(Some(&bad)).is_err());
        assert!(parse_text_replacements_json(br#"["not-object"]"#).is_err());

        clear_text_remaps();
        assert_eq!(prepare_display_text("諜").as_ref(), "諜");
    }

    static REMAP_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn pixel_font_falls_back_per_glyph_to_outline_font_when_glyph_is_missing() {
        let font_candidates = [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        ];
        let Some(outline_path) = font_candidates
            .iter()
            .map(std::path::Path::new)
            .find(|p| p.exists())
        else {
            return;
        };
        let bytes = std::fs::read(outline_path).unwrap();
        let outline = ab_glyph::FontArc::from(ab_glyph::FontVec::try_from_vec_and_index(bytes, 0).unwrap());

        // Synthetic LFT containing only 'A', missing 'B'
        let cov = [255u8; 16];
        let lft_bytes = build_synthetic_lft(b"TestLFT", &[(u16::from(b'A'), 4, &cov)]);
        let lft = std::sync::Arc::new(crate::lft::LivePixelFont::parse(&lft_bytes).unwrap());
        assert!(lft.has_glyph('A'));
        assert!(!lft.has_glyph('B'));

        let mut renderer = TextRenderer::load_lft_with_fallback(lft, outline, None);
        let g_a = renderer.glyph('A', 16.0);
        let g_b = renderer.glyph('B', 16.0);
        assert!(g_a.w > 0 && g_a.advance > 0.0);
        assert!(g_b.w > 0 && g_b.advance > 0.0, "missing LFT glyph must fall back to outline font");
    }

    #[test]
    fn embedded_newlines_in_char_items_break_lines_without_tofu() {
        let font_candidates = [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        ];
        let Some(outline_path) = font_candidates
            .iter()
            .map(std::path::Path::new)
            .find(|p| p.exists())
        else {
            return;
        };
        let bytes = std::fs::read(outline_path).unwrap();
        let outline =
            ab_glyph::FontArc::from(ab_glyph::FontVec::try_from_vec_and_index(bytes, 0).unwrap());
        let mut renderer = TextRenderer::from_font_arc(outline, None, "Test".into());
        let embedded = vec![TextItem::Char("A\r\nB".into())];
        let explicit = vec![
            TextItem::Char("A".into()),
            TextItem::Newline,
            TextItem::Char("B".into()),
        ];
        let pen_emb = renderer.pen_after(&embedded, 200.0, 20.0, &HashMap::new());
        let pen_exp = renderer.pen_after(&explicit, 200.0, 20.0, &HashMap::new());
        assert_eq!(pen_emb, pen_exp);
        let img_emb = renderer.render(&embedded, 200, 80, 20.0, [255, 255, 255, 255], false);
        let img_exp = renderer.render(&explicit, 200, 80, 20.0, [255, 255, 255, 255], false);
        assert_eq!(img_emb.rgba, img_exp.rgba);
    }

    #[test]
    fn font_style_bold_italic_underline_and_inline_color() {
        let font_candidates = [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        ];
        let Some(outline_path) = font_candidates
            .iter()
            .map(std::path::Path::new)
            .find(|p| p.exists())
        else {
            return;
        };
        let bytes = std::fs::read(outline_path).unwrap();
        let outline =
            ab_glyph::FontArc::from(ab_glyph::FontVec::try_from_vec_and_index(bytes, 0).unwrap());
        let mut renderer = TextRenderer::from_font_arc(outline, None, "Test".into());
        let items = vec![TextItem::Char("H".into())];
        let empty = HashMap::new();
        let regular = renderer.render_styled(
            &items, 64, 48, 24.0, 0.0, [255, 255, 255, 255], 0, false, [0; 4], false, [0; 4], 0, 0,
            &empty,
        );
        let bold = renderer.render_styled(
            &items, 64, 48, 24.0, 0.0, [255, 255, 255, 255], super::STYLE_BOLD, false, [0; 4],
            false, [0; 4], 0, 0, &empty,
        );
        let italic = renderer.render_styled(
            &items, 64, 48, 24.0, 0.0, [255, 255, 255, 255], super::STYLE_ITALIC, false, [0; 4],
            false, [0; 4], 0, 0, &empty,
        );
        let underline = renderer.render_styled(
            &items, 64, 48, 24.0, 0.0, [255, 255, 255, 255], super::STYLE_UNDERLINE, false,
            [0; 4], false, [0; 4], 0, 0, &empty,
        );
        let alpha_sum = |img: &crate::rgba::RgbaImage| -> u64 {
            img.rgba.chunks_exact(4).map(|p| u64::from(p[3])).sum()
        };
        assert!(alpha_sum(&bold) > alpha_sum(&regular), "bold must thicken glyph");
        assert_ne!(italic.rgba, regular.rgba, "italic must slant glyph");
        assert!(alpha_sum(&underline) > alpha_sum(&regular), "underline must draw stroke");

        // Inline TextItem::Style overrides RGB color without affecting subsequent reset
        let colored_items = vec![
            TextItem::Style(crate::scene::TextStyle {
                color: Some(0x00FF_AAAA), // BGR -> RGB (0xAA, 0xAA, 0xFF)
                font_style: None,
            }),
            TextItem::Char("H".into()),
        ];
        let colored = renderer.render_styled(
            &colored_items, 64, 48, 24.0, 0.0, [255, 255, 255, 255], 0, false, [0; 4], false,
            [0; 4], 0, 0, &empty,
        );
        let has_blue_tint = colored
            .rgba
            .chunks_exact(4)
            .any(|p| p[3] > 200 && p[2] > p[0] + 40);
        assert!(has_blue_tint, "inline TextItem::Style color must tint glyph");
    }

    #[test]
    fn cjk_kinsoku_avoids_orphan_closing_bracket() {
        let font_candidates = [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        ];
        let Some(outline_path) = font_candidates
            .iter()
            .map(std::path::Path::new)
            .find(|p| p.exists())
        else {
            return;
        };
        let bytes = std::fs::read(outline_path).unwrap();
        let outline =
            ab_glyph::FontArc::from(ab_glyph::FontVec::try_from_vec_and_index(bytes, 0).unwrap());
        let mut renderer = TextRenderer::from_font_arc(outline, None, "Test".into());
        let empty = HashMap::new();
        // Choose width fitting 3 'W's cleanly but not 3 'W's + '」'
        let w3 = renderer.measure_text_width_raw_styled("WWW", 20.0, 0);
        let items: Vec<TextItem> = "WWW」".chars().map(|c| TextItem::Char(c.to_string())).collect();
        let lines = renderer.layout_items(&items, w3 + 1.0, 20.0, 0.0, 0, &empty);
        assert_eq!(lines.len(), 2);
        let line2_chars: Vec<char> = lines[1]
            .elems
            .iter()
            .filter_map(|r| match r {
                super::LayoutElem::Char { ch, .. } => Some(*ch),
                _ => None,
            })
            .collect();
        assert_eq!(
            line2_chars,
            vec!['W', '」'],
            "kinsoku must pull preceding char onto line 2 instead of stranding orphan '」'"
        );
    }

    #[test]
    fn scroll_y_shifts_rendered_lines_upward() {
        let font_candidates = [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        ];
        let Some(outline_path) = font_candidates
            .iter()
            .map(std::path::Path::new)
            .find(|p| p.exists())
        else {
            return;
        };
        let bytes = std::fs::read(outline_path).unwrap();
        let outline =
            ab_glyph::FontArc::from(ab_glyph::FontVec::try_from_vec_and_index(bytes, 0).unwrap());
        let mut renderer = TextRenderer::from_font_arc(outline, None, "Test".into());
        let empty = HashMap::new();
        let items = vec![
            TextItem::Char("A".into()),
            TextItem::Newline,
            TextItem::Newline,
            TextItem::Newline,
            TextItem::Char("B".into()),
        ];
        let top = renderer.render_styled(
            &items, 64, 30, 20.0, 0.0, [255, 255, 255, 255], 0, false, [0; 4], false, [0; 4], 0, 0,
            &empty,
        );
        let scrolled = renderer.render_styled(
            &items, 64, 30, 20.0, 0.0, [255, 255, 255, 255], 0, false, [0; 4], false, [0; 4], 0,
            60, &empty,
        );
        assert_ne!(top.rgba, scrolled.rgba);
        assert!(scrolled.rgba.chunks_exact(4).any(|p| p[3] > 0));
    }

    #[test]
    fn load_family_for_size_matches_lft_only_on_exact_height_and_style() {
        use crate::lft::{LivePixelFont, build_synthetic_lft_styled};
        let font_candidates = [
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        ];
        let Some(outline_path) = font_candidates
            .iter()
            .map(std::path::Path::new)
            .find(|p| p.exists())
        else {
            return;
        };

        let cov = [255u8; 16];
        let (name_bytes, _, _) = encoding_rs::SHIFT_JIS.encode("07やさしさゴシック");
        let lft20 = LivePixelFont::parse(&build_synthetic_lft_styled(
            name_bytes.as_ref(),
            20,
            0,
            &[(u16::from(b'A'), 10, &cov)],
        ))
        .unwrap();
        let lft20_bold = LivePixelFont::parse(&build_synthetic_lft_styled(
            name_bytes.as_ref(),
            20,
            1,
            &[(u16::from(b'A'), 11, &cov)],
        ))
        .unwrap();
        let mut catalog = PixelFontCatalog::default();
        catalog.insert_parsed(lft20);
        catalog.insert_parsed(lft20_bold);

        let override_outline = Some((outline_path.to_path_buf(), 0));
        let exact_20 = TextRenderer::load_family_for_size(
            "07やさしさゴシック",
            20.0,
            0,
            &catalog,
            override_outline.clone(),
        )
        .expect("exact 20px lft");
        assert!(exact_20.is_pixel_font(), "exact 20px regular must use .lft");

        let exact_20_underline = TextRenderer::load_family_for_size(
            "07やさしさゴシック",
            20.0,
            super::STYLE_UNDERLINE | super::STYLE_STRIKEOUT,
            &catalog,
            override_outline.clone(),
        )
        .expect("exact 20px lft with underline");
        assert!(
            exact_20_underline.is_pixel_font(),
            "underline/strikeout bits must not prevent .lft match"
        );

        let mut exact_20_bold = TextRenderer::load_family_for_size(
            "07やさしさゴシック",
            20.0,
            super::STYLE_BOLD,
            &catalog,
            override_outline.clone(),
        )
        .expect("exact 20px bold lft");
        assert!(exact_20_bold.is_pixel_font(), "exact 20px bold must use bold .lft");
        // Baked-bold .lft must not add synthetic bold extra advance on top of its native advance.
        assert_eq!(
            exact_20_bold.measure_text_width_raw_styled("A", 20.0, super::STYLE_BOLD),
            11.0
        );

        let mismatch_28 = TextRenderer::load_family_for_size(
            "07やさしさゴシック",
            28.0,
            0,
            &catalog,
            override_outline.clone(),
        )
        .expect("28px outline fallback");
        assert!(
            !mismatch_28.is_pixel_font(),
            "28px request must fall back to outline font instead of stretching 20px .lft"
        );

        let mismatch_italic = TextRenderer::load_family_for_size(
            "07やさしさゴシック",
            20.0,
            super::STYLE_ITALIC,
            &catalog,
            override_outline,
        )
        .expect("20px italic outline fallback");
        assert!(
            !mismatch_italic.is_pixel_font(),
            "italic request without italic .lft must fall back to outline font"
        );
    }
}
