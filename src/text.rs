//! Rasterizado de texto: TTF/OTF del sistema (ab_glyph) o LivePixelFont (`.lft`).

use crate::lft::{LivePixelFont, PixelFontCatalog};
use crate::scene::TextItem;
use crate::text_hook::TextHook;
use ab_glyph::VariableFont as _;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Exact byte length of a complete little-endian UTF-16 BMP remap table (`65536 * 2`).
pub const TEXT_CODEPAGE_BYTES: usize = 65_536 * 2;

/// Canonical 24-character Simplified Chinese coverage probe.
///
/// Combines 20 high-frequency Simplified Chinese characters with 4 uncommon GB2312/GBK
/// characters (`鲷`, `邋`, `遢`, `骤`) so Japanese-only, ASCII-only, and subsetted fonts
/// are rejected under `font_priority=true` while complete Simplified Chinese / Pan-CJK
/// outline fonts are preserved as primary.
pub const SC_COVERAGE_PROBE: [char; 24] = [
    '\u{8FD9}', // 这
    '\u{4EEC}', // 们
    '\u{8BF4}', // 说
    '\u{6CA1}', // 没
    '\u{5BF9}', // 对
    '\u{8BA9}', // 让
    '\u{8FD8}', // 还
    '\u{8FDB}', // 进
    '\u{7ED9}', // 给
    '\u{8FC7}', // 过
    '\u{4F1A}', // 会
    '\u{6765}', // 来
    '\u{7740}', // 着
    '\u{91CC}', // 里
    '\u{4E48}', // 么
    '\u{4E3A}', // 为
    '\u{79CD}', // 种
    '\u{6837}', // 样
    '\u{70B9}', // 点
    '\u{5934}', // 头
    '\u{9CB7}', // 鲷
    '\u{908B}', // 邋
    '\u{9062}', // 遢
    '\u{9AA4}', // 骤
];

/// Parses an OpenType/TrueType face (or TTC face at `index`) and pins variable-font
/// weight to Regular (`wght=400.0`) so variable CJK fonts do not default to Thin (`100`).
pub fn load_font_arc_regular(bytes: Vec<u8>, index: u32) -> Result<ab_glyph::FontArc, String> {
    let mut font =
        ab_glyph::FontVec::try_from_vec_and_index(bytes, index).map_err(|e| e.to_string())?;
    let _ = font.set_variation(b"wght", 400.0);
    Ok(ab_glyph::FontArc::from(font))
}

/// Returns `true` when `font` natively covers every character in [`SC_COVERAGE_PROBE`]
/// with a non-`.notdef` glyph id and a real glyph outline.
pub fn font_supports_simplified_chinese<F: ab_glyph::Font>(font: &F) -> bool {
    SC_COVERAGE_PROBE.iter().all(|&ch| {
        let id = font.glyph_id(ch);
        id.0 != 0 && font.outline(id).is_some()
    })
}

/// Returns `true` when any face in `bytes` (TTF/OTF or TTC/OTC collection) covers
/// every character in [`SC_COVERAGE_PROBE`].
pub fn font_bytes_supports_simplified_chinese(bytes: &[u8]) -> bool {
    let face_count = opentype_collection_count(bytes);
    for index in 0..face_count {
        if let Ok(face) = ab_glyph::FontRef::try_from_slice_and_index(bytes, index)
            && font_supports_simplified_chinese(&face)
        {
            return true;
        }
    }
    false
}

/// Resolves `(primary, fallback)` for an optional candidate game/overlay outline font
/// paired with the host CJK fallback font under `font_priority`.
///
/// - When `font_priority == false`: keeps `candidate` as primary (if provided) with `host_cjk`
///   as per-glyph fallback.
/// - When `font_priority == true`: probes `candidate` with [`SC_COVERAGE_PROBE`]. If all 24
///   probe characters are covered, preserves `candidate` as primary with `host_cjk` as
///   per-glyph fallback; otherwise promotes `host_cjk` to primary (retaining `candidate` as
///   secondary fallback).
pub fn select_font_pair_with_priority(
    candidate: Option<(ab_glyph::FontArc, String)>,
    host_cjk: (ab_glyph::FontArc, String),
    font_priority: bool,
) -> ((ab_glyph::FontArc, String), Option<(ab_glyph::FontArc, String)>) {
    match candidate {
        None => (host_cjk, None),
        Some((cand_font, cand_name)) => {
            if !font_priority || font_supports_simplified_chinese(&cand_font) {
                ((cand_font, cand_name), Some(host_cjk))
            } else {
                (host_cjk, Some((cand_font, cand_name)))
            }
        }
    }
}

struct RegisteredGameFont {
    families: Vec<String>,
    font: ab_glyph::FontArc,
    face: String,
    sc_supported: bool,
}

struct HostFontState {
    primary: Option<(ab_glyph::FontArc, String)>,
    fallback: Option<(ab_glyph::FontArc, String)>,
    /// Canonical host CJK fallback font (preserved even when an overlay/game font is primary).
    host_cjk: Option<(ab_glyph::FontArc, String)>,
    /// Optional overlay outline font (preserved across runtime `font_priority` / host CJK toggles).
    overlay: Option<(ab_glyph::FontArc, String)>,
    /// Optional game-bundled TTF/OTF/TTC faces scanned from `GameData`.
    game_outline_fonts: Vec<RegisteredGameFont>,
    /// External translation `font_priority` flag (bypasses `.lft` bitmaps and non-SC faces).
    font_priority: bool,
}

#[derive(Default)]
struct TextRemapState {
    codepage: Option<Box<[u16; 65_536]>>,
    /// Exact display-string replacements keyed by `\n`-normalized source string.
    replacements: HashMap<String, String>,
    /// Active `RTXTTHK1` external translation hook for display-layer captions/buttons.
    text_hook: Option<Arc<TextHook>>,
}

static HOST_FONTS: OnceLock<Mutex<HostFontState>> = OnceLock::new();
static TEXT_REMAP: OnceLock<Mutex<TextRemapState>> = OnceLock::new();

fn host_fonts_cell() -> &'static Mutex<HostFontState> {
    HOST_FONTS.get_or_init(|| {
        Mutex::new(HostFontState {
            primary: None,
            fallback: None,
            host_cjk: None,
            overlay: None,
            game_outline_fonts: Vec::new(),
            font_priority: false,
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

/// Clears any active display character codepage, string replacement tables, and text hook.
pub fn clear_text_remaps() {
    let mut guard = text_remap_cell().lock().unwrap();
    guard.codepage = None;
    guard.replacements.clear();
    guard.text_hook = None;
    let mut fonts = host_fonts_cell().lock().unwrap();
    fonts.font_priority = false;
    fonts.game_outline_fonts.clear();
}

/// Installs or clears the active `RTXTTHK1` translation hook for display-layer lookup.
pub fn set_text_hook(hook: Option<Arc<TextHook>>) {
    text_remap_cell().lock().unwrap().text_hook = hook;
}

/// Returns the active display-layer `RTXTTHK1` translation hook, if any.
pub fn text_hook() -> Option<Arc<TextHook>> {
    text_remap_cell().lock().unwrap().text_hook.clone()
}

/// Enables or disables external translation `font_priority` and re-evaluates the
/// active host/overlay font pair when a host CJK font is registered.
pub fn set_font_priority(enabled: bool) {
    let mut guard = host_fonts_cell().lock().unwrap();
    guard.font_priority = enabled;
    if let Some(host_cjk) = guard.host_cjk.clone() {
        let overlay = guard.overlay.clone();
        let (primary, fallback) = select_font_pair_with_priority(overlay, host_cjk, enabled);
        guard.primary = Some(primary);
        guard.fallback = fallback;
    }
}

/// Builds a fresh default [`TextRenderer`] from the currently selected host/overlay
/// outline font pair, if registered.
pub fn host_default_renderer() -> Option<TextRenderer> {
    let guard = host_fonts_cell().lock().unwrap();
    let (primary, face) = guard.primary.as_ref()?;
    let fallback = guard.fallback.as_ref().map(|(f, _)| f.clone());
    Some(TextRenderer::from_font_arc(
        primary.clone(),
        fallback,
        face.clone(),
    ))
}

/// Returns whether external translation `font_priority` is currently active.
pub fn font_priority() -> bool {
    host_fonts_cell().lock().unwrap().font_priority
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

/// Applies active display-string substitution (`text-replace.json`), external `RTXTTHK1`
/// text hook, or character remap (`text-codepage.bin`) for rendering/measurement.
/// Replacement and text-hook hits return their target UTF-8 text directly without
/// double-remapping through the codepage table.
pub fn prepare_display_text(text: &str) -> Cow<'_, str> {
    let guard = text_remap_cell().lock().unwrap();
    if guard.codepage.is_none() && guard.replacements.is_empty() && guard.text_hook.is_none() {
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
    if let Some(hook) = guard.text_hook.as_deref() {
        if let Some(translated) = hook.resolve_text(text) {
            return Cow::Owned(translated);
        }
        if hook.is_already_translated(text) {
            return Cow::Borrowed(text);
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
        && !items.iter().any(|i| {
            matches!(
                i,
                TextItem::Image { .. } | TextItem::Style(_) | TextItem::Ruby { .. }
            )
        })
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
                TextItem::Image { .. } | TextItem::Style(_) | TextItem::Ruby { .. } => {}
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
                TextItem::Ruby { base, ruby } => {
                    let mut mapped_base = String::with_capacity(base.len());
                    for c in base.chars() {
                        let m = remap_char_with_table(c, table);
                        if m != c {
                            changed = true;
                        }
                        mapped_base.push(m);
                    }
                    let mut mapped_ruby = String::with_capacity(ruby.len());
                    for c in ruby.chars() {
                        let m = remap_char_with_table(c, table);
                        if m != c {
                            changed = true;
                        }
                        mapped_ruby.push(m);
                    }
                    out.push(TextItem::Ruby {
                        base: mapped_base,
                        ruby: mapped_ruby,
                    });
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
    guard.overlay = if fallback.is_some() {
        primary.clone()
    } else {
        None
    };
    guard.host_cjk = fallback.clone().or_else(|| primary.clone());
    guard.primary = primary;
    guard.fallback = fallback;
}

/// Configures the canonical host CJK fallback font and optional overlay font,
/// applying [`SC_COVERAGE_PROBE`] when `font_priority` is enabled, and returns
/// the default [`TextRenderer`].
pub fn set_host_cjk_and_overlay_fonts(
    host_cjk: (ab_glyph::FontArc, String),
    overlay: Option<(ab_glyph::FontArc, String)>,
    priority: bool,
) -> TextRenderer {
    let (primary, fallback) =
        select_font_pair_with_priority(overlay.clone(), host_cjk.clone(), priority);
    {
        let mut guard = host_fonts_cell().lock().unwrap();
        guard.host_cjk = Some(host_cjk);
        guard.overlay = overlay;
        guard.primary = Some(primary.clone());
        guard.fallback = fallback.clone();
        guard.font_priority = priority;
    }
    TextRenderer::from_font_arc(primary.0, fallback.map(|(f, _)| f), primary.1)
}

/// Updates only the host CJK fallback font bytes while preserving any existing
/// registered overlay and game outline fonts and re-evaluating `font_priority`.
pub fn update_host_cjk_font(host_cjk: (ab_glyph::FontArc, String)) -> TextRenderer {
    let mut guard = host_fonts_cell().lock().unwrap();
    let priority = guard.font_priority;
    let overlay = guard.overlay.clone();
    let (primary, fallback) = select_font_pair_with_priority(overlay, host_cjk.clone(), priority);
    guard.host_cjk = Some(host_cjk);
    guard.primary = Some(primary.clone());
    guard.fallback = fallback.clone();
    TextRenderer::from_font_arc(primary.0, fallback.map(|(f, _)| f), primary.1)
}

/// Clears any registered game-bundled TTF/OTF/TTC outline fonts.
pub fn clear_game_outline_fonts() {
    host_fonts_cell().lock().unwrap().game_outline_fonts.clear();
}

/// Registers a single in-memory game-bundled TTF/OTF/TTC blob for `FONTNAME` resolution
/// and [`SC_COVERAGE_PROBE`] evaluation under `font_priority`.
pub fn register_game_outline_font_bytes(label: &str, bytes: &[u8]) -> usize {
    let face_count = opentype_collection_count(bytes);
    let stem = label
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(label)
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(label);
    let mut added = 0usize;
    let mut parsed = Vec::new();
    for index in 0..face_count {
        let Ok(font) = load_font_arc_regular(bytes.to_vec(), index) else {
            continue;
        };
        let mut families: Vec<String> = extract_opentype_family_names(bytes, index)
            .into_iter()
            .map(|n| normalize_font_family(&n))
            .filter(|n| !n.is_empty())
            .collect();
        let norm_stem = normalize_font_family(stem);
        if !norm_stem.is_empty() && !families.contains(&norm_stem) {
            families.push(norm_stem);
        }
        let sc_supported = font_supports_simplified_chinese(&font);
        let face = if face_count > 1 {
            format!("GameFont:{label}#{index}")
        } else {
            format!("GameFont:{label}")
        };
        parsed.push(RegisteredGameFont {
            families,
            font,
            face,
            sc_supported,
        });
        added += 1;
    }
    if !parsed.is_empty() {
        host_fonts_cell()
            .lock()
            .unwrap()
            .game_outline_fonts
            .extend(parsed);
    }
    added
}

/// Scans `GameData` for any bundled `.ttf`/`.otf`/`.ttc`/`.otc` outline fonts and
/// registers them for `FONTNAME` resolution and `SC_COVERAGE_PROBE` evaluation.
pub fn register_game_outline_fonts_from_data(data: &crate::archive::GameData) -> usize {
    clear_game_outline_fonts();
    let mut total = 0usize;
    for name in data.names() {
        let lower = name.to_ascii_lowercase();
        if !(lower.ends_with(".ttf")
            || lower.ends_with(".otf")
            || lower.ends_with(".ttc")
            || lower.ends_with(".otc"))
        {
            continue;
        }
        let Ok(bytes) = data.read(name) else {
            log::warn!("cannot read embedded outline font {name}");
            continue;
        };
        total += register_game_outline_font_bytes(name, &bytes);
    }
    total
}

fn opentype_collection_count(bytes: &[u8]) -> u32 {
    if bytes.len() >= 12 && &bytes[..4] == b"ttcf" {
        let count = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        count.clamp(1, 256)
    } else {
        1
    }
}

fn read_be_u16(bytes: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(off..off + 2)?.try_into().ok()?))
}

fn read_be_u32(bytes: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(off..off + 4)?.try_into().ok()?))
}

/// Pure-Rust OpenType `name` table reader extracting family names (IDs 1 and 16)
/// for a single TTF/OTF face or TTC collection index.
fn extract_opentype_family_names(bytes: &[u8], face_index: u32) -> Vec<String> {
    let face_offset = if bytes.len() >= 12 && &bytes[..4] == b"ttcf" {
        let Some(off) = read_be_u32(bytes, 12 + (face_index as usize) * 4) else {
            return Vec::new();
        };
        off as usize
    } else if face_index == 0 {
        0
    } else {
        return Vec::new();
    };
    let Some(num_tables) = read_be_u16(bytes, face_offset + 4) else {
        return Vec::new();
    };
    let mut name_table: Option<(usize, usize)> = None;
    for i in 0..usize::from(num_tables) {
        let rec = face_offset + 12 + i * 16;
        let Some(tag) = bytes.get(rec..rec + 4) else {
            break;
        };
        if tag == b"name" {
            let Some(off) = read_be_u32(bytes, rec + 8) else {
                return Vec::new();
            };
            let Some(len) = read_be_u32(bytes, rec + 12) else {
                return Vec::new();
            };
            name_table = Some((off as usize, len as usize));
            break;
        }
    }
    let Some((table_off, table_len)) = name_table else {
        return Vec::new();
    };
    let Some(table) = bytes.get(table_off..table_off.saturating_add(table_len)) else {
        return Vec::new();
    };
    let Some(count) = read_be_u16(table, 2) else {
        return Vec::new();
    };
    let Some(str_off) = read_be_u16(table, 4) else {
        return Vec::new();
    };
    let storage = usize::from(str_off);
    let mut out = Vec::new();
    for i in 0..usize::from(count) {
        let rec = 6 + i * 12;
        let (Some(platform_id), Some(encoding_id), Some(name_id), Some(length), Some(offset)) = (
            read_be_u16(table, rec),
            read_be_u16(table, rec + 2),
            read_be_u16(table, rec + 6),
            read_be_u16(table, rec + 8),
            read_be_u16(table, rec + 10),
        ) else {
            break;
        };
        if !matches!(name_id, 1 | 16) || length == 0 {
            continue;
        }
        let start = storage.saturating_add(usize::from(offset));
        let end = start.saturating_add(usize::from(length));
        let Some(raw) = table.get(start..end) else {
            continue;
        };
        let decoded = if platform_id == 0 || (platform_id == 3 && matches!(encoding_id, 0 | 1 | 10))
        {
            if raw.len() % 2 != 0 {
                continue;
            }
            let units: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16(&units).ok()
        } else if platform_id == 1 && encoding_id == 0 {
            Some(raw.iter().map(|&b| char::from(b)).collect())
        } else {
            None
        };
        if let Some(name) = decoded {
            let trimmed = name.trim().to_string();
            if !trimmed.is_empty() && !out.contains(&trimmed) {
                out.push(trimmed);
            }
        }
    }
    out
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
    font_priority: bool,
}

impl FontCacheKey {
    pub fn for_request(
        family: &str,
        font_height: f32,
        font_style: u8,
        catalog: &PixelFontCatalog,
    ) -> Self {
        let priority = font_priority();
        let req_h = font_height.round().clamp(1.0, f32::from(u16::MAX)) as u16;
        let req_style = font_style & 0x03;
        if !priority
            && outline_family_query(family).is_none()
            && !family.is_empty()
            && catalog.get_exact(family, req_h, req_style).is_some()
        {
            Self {
                family: family.to_string(),
                pixel_height: req_h,
                pixel_style: req_style,
                font_priority: priority,
            }
        } else {
            Self {
                family: family.to_string(),
                pixel_height: 0,
                pixel_style: 0,
                font_priority: priority,
            }
        }
    }
}

fn is_fixed_pitch_cjk_family(family: &str) -> bool {
    let norm = normalize_font_family(family);
    matches!(
        norm.as_str(),
        "ｍｓゴシック"
            | "msgothic"
            | "ｍｓ明朝"
            | "msmincho"
            | "jkゴシックm"
            | "jkgothicm"
            | "nsimsun"
            | "simsun"
            | "新宋体"
            | "宋体"
            | "monospace"
    ) || norm.contains("等幅")
}

/// Typical Win32 GDI cell-to-EM ratio (`(usWinAscent + usWinDescent) / unitsPerEm`)
/// for Windows CJK UI/game fonts under LiveMaker's positive `FONTHEIGHT` cell height.
/// Outline fonts with an oversized `hhea` ratio (such as Noto Sans CJK at 1.448) are
/// normalized against this ratio rather than 1.0x EM so glyph width/height match Win32 GDI
/// without inflating CJK strings ~18–20% or wrapping compact badges.
const WIN32_CJK_CELL_RATIO: f32 = 1.16;

/// Effective EM square height in pixels for an outline font requested at LiveMaker
/// `FONTHEIGHT = cell_px`.
fn outline_effective_em_px(font: &ab_glyph::FontArc, cell_px: f32) -> f32 {
    use ab_glyph::Font;
    match font.units_per_em() {
        Some(upm) if upm > 0.0 => {
            let h = font.height_unscaled();
            if h > 0.0 {
                let ratio = (h / upm).min(WIN32_CJK_CELL_RATIO);
                cell_px / ratio
            } else {
                cell_px
            }
        }
        _ => cell_px,
    }
}

/// Converts a LiveMaker `FONTHEIGHT` (`cell_px`) to `ab_glyph`'s `PxScale` convention,
/// which scales `height_unscaled() = ascent - descent` rather than `units_per_em()`.
/// Compact fonts (`h/upm <= WIN32_CJK_CELL_RATIO`, e.g. Ume Gothic 1.0) remain 1.0x;
/// oversized Pan-CJK fonts (Noto Sans CJK `h/upm = 1.448`) normalize to `WIN32_CJK_CELL_RATIO`.
fn em_to_ab_glyph_scale(font: &ab_glyph::FontArc, cell_px: f32) -> f32 {
    use ab_glyph::Font;
    match font.units_per_em() {
        Some(upm) if upm > 0.0 => {
            let h = font.height_unscaled();
            if h > 0.0 {
                let ratio = h / upm;
                if ratio > WIN32_CJK_CELL_RATIO {
                    cell_px * (ratio / WIN32_CJK_CELL_RATIO)
                } else {
                    cell_px
                }
            } else {
                cell_px
            }
        }
        _ => cell_px,
    }
}

fn is_proportional_outline(font: &ab_glyph::FontArc) -> bool {
    use ab_glyph::{Font, ScaleFont};
    let scale = em_to_ab_glyph_scale(font, 100.0);
    let sf = font.as_scaled(scale);
    let dash = font.glyph_id('-');
    let wide = font.glyph_id('W');
    if dash.0 == 0 || wide.0 == 0 {
        return false;
    }
    (sf.h_advance(wide) - sf.h_advance(dash)).abs() > 4.0
}

fn fixed_pitch_target_advance(c: char, px: f32) -> Option<f32> {
    if c < '\u{0020}' || c == '\u{007F}' {
        return None;
    }
    if ('\u{0020}'..='\u{007E}').contains(&c)
        || ('\u{FF61}'..='\u{FF9F}').contains(&c)
        || matches!(c, '\u{00A5}' | '\u{203E}')
    {
        Some(px * 0.5)
    } else {
        Some(px)
    }
}

fn ruby_font_px(base_px: f32) -> f32 {
    (base_px * 0.43).round().max(8.0)
}

fn ruby_line_headroom(base_px: f32) -> f32 {
    (base_px * 0.45).round().max(8.0)
}

pub struct TextRenderer {
    backend: FontBackend,
    /// Etiqueta para logs (ruta TTF o `LivePixelFont:nombre`).
    face: String,
    /// Multiplica el em del contorno. `1` deja `FONTHEIGHT` tal cual.
    outline_size_scale: f32,
    /// When a fixed-pitch CJK family (e.g. `ＭＳ ゴシック`, `ＭＳ 明朝`) falls back to a
    /// proportional outline font (such as Noto Sans CJK), emulate Win32 halfwidth (`0.5*em`) /
    /// fullwidth (`1.0*em`) cell advances.
    monospace_halfwidth: bool,
    cache: HashMap<(char, u32, bool), Glyph>,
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
    /// Fija `wght=400.0` en fuentes variables para evitar peso Thin por defecto.
    pub fn load(path: &Path, index: u32) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let primary = load_font_arc_regular(bytes, index)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            backend: FontBackend::Outline {
                primary,
                fallback: None,
            },
            face: path.display().to_string(),
            outline_size_scale: 1.0,
            monospace_halfwidth: false,
            cache: HashMap::new(),
        })
    }

    pub fn from_bytes(bytes: Vec<u8>, index: u32, face: String) -> Result<Self, String> {
        let primary = load_font_arc_regular(bytes, index).map_err(|e| format!("{face}: {e}"))?;
        Ok(Self::from_font_arc(primary, None, face))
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
            monospace_halfwidth: false,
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
            monospace_halfwidth: false,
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
            monospace_halfwidth: false,
            cache: HashMap::new(),
        }
    }

    fn apply_fixed_pitch_fallback(&mut self, family: &str) {
        if is_fixed_pitch_cjk_family(family)
            && let FontBackend::Outline { primary, .. } = &self.backend
        {
            self.monospace_halfwidth = is_proportional_outline(primary);
        }
    }

    pub fn face(&self) -> &str {
        &self.face
    }

    pub fn is_pixel_font(&self) -> bool {
        matches!(self.backend, FontBackend::Pixel { .. })
    }

    fn bold_extra_advance(&self, px: f32) -> f32 {
        // Fixed-pitch CJK families (MS Gothic / MS Mincho) keep strict 0.5/1.0 em cells under
        // Win32 FW_BOLD without widening per-character advance; proportional fonts keep subtle
        // synthetic bold advance padding.
        if self.monospace_halfwidth {
            0.0
        } else {
            bold_extra_advance(px)
        }
    }

    fn baked_style(&self) -> u8 {
        match &self.backend {
            FontBackend::Pixel { font, .. } => font.font_style & (STYLE_BOLD | STYLE_ITALIC),
            FontBackend::Outline { .. } => 0,
        }
    }

    /// Resuelve `FONTNAME` para una altura y estilo dados: primero coincidencia exacta en
    /// catálogo `.lft` (`(family, cell_height, bold/italic)`, idéntico a `TPixelFontManager`),
    /// y si no existe coincidencia exacta (o si `font_priority` está activo, evitando bitmaps
    /// CP932 sin cobertura de chino simplificado) cae a fuentes de contorno.
    pub fn load_family_for_size(
        family: &str,
        font_height: f32,
        font_style: u8,
        catalog: &PixelFontCatalog,
        outline_override: Option<(PathBuf, u32)>,
    ) -> Option<Self> {
        let req_h = font_height.round().clamp(1.0, f32::from(u16::MAX)) as u16;
        let req_style = font_style & 0x03;
        // Un nombre con sustituto de contorno o con `font_priority` activo no usa `.lft` bitmap.
        if !font_priority()
            && outline_family_query(family).is_none()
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

    /// Resuelve `FONTNAME`: primero catálogo `.lft` (salvo `font_priority`), luego fuentes
    /// embebidas del juego / host (Web) o TTF del sistema.
    pub fn load_family(
        family: &str,
        catalog: &PixelFontCatalog,
        outline_override: Option<(PathBuf, u32)>,
    ) -> Option<Self> {
        // Un nombre con sustituto de contorno o con `font_priority` activo no usa `.lft` bitmap.
        if !font_priority()
            && outline_family_query(family).is_none()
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
        let scale = outline_size_scale_for_fallback(family);
        if outline_override.is_none() {
            let guard = host_fonts_cell().lock().unwrap();
            let priority = guard.font_priority;
            let host_cjk = guard
                .host_cjk
                .clone()
                .or_else(|| guard.fallback.clone())
                .or_else(|| guard.primary.clone());

            // 1. Check game-bundled TTF/OTF/TTC faces matching the requested family.
            if !family.is_empty() && !guard.game_outline_fonts.is_empty() {
                let norm_req = normalize_font_family(family);
                if let Some(game_font) = guard
                    .game_outline_fonts
                    .iter()
                    .find(|entry| entry.families.iter().any(|f| f == &norm_req))
                {
                    let (primary, fallback, face) = if !priority || game_font.sc_supported {
                        (
                            game_font.font.clone(),
                            host_cjk.as_ref().map(|(f, _)| f.clone()),
                            game_font.face.clone(),
                        )
                    } else if let Some((cjk_font, cjk_face)) = host_cjk.clone() {
                        (cjk_font, Some(game_font.font.clone()), cjk_face)
                    } else {
                        (game_font.font.clone(), None, game_font.face.clone())
                    };
                    drop(guard);
                    let mut renderer = Self::from_font_arc(primary, fallback, face);
                    renderer.outline_size_scale = scale;
                    renderer.apply_fixed_pitch_fallback(family);
                    return Some(renderer);
                }
            }

            // 2. Host-supplied outline fonts (browser runtime / embedded host CJK).
            if let Some((primary, face)) = guard.primary.clone() {
                let fallback = guard.fallback.clone();
                drop(guard);
                let (selected_primary, selected_fallback) = if priority {
                    if let Some(cjk) = host_cjk
                        && !font_supports_simplified_chinese(&primary)
                    {
                        (cjk, Some((primary, face)))
                    } else {
                        ((primary, face), fallback)
                    }
                } else {
                    ((primary, face), fallback)
                };
                let mut renderer = Self::from_font_arc(
                    selected_primary.0,
                    selected_fallback.map(|(f, _)| f),
                    selected_primary.1,
                );
                renderer.outline_size_scale = scale;
                renderer.apply_fixed_pitch_fallback(family);
                return Some(renderer);
            } else if let Some((fallback, face)) = guard.fallback.clone() {
                drop(guard);
                let mut renderer = Self::from_font_arc(fallback, None, face);
                renderer.outline_size_scale = scale;
                renderer.apply_fixed_pitch_fallback(family);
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
                if font_priority() {
                    let host_cjk = host_fonts_cell().lock().unwrap().host_cjk.clone();
                    if let Some((cjk_font, cjk_face)) = host_cjk
                        && let FontBackend::Outline { primary, .. } = &renderer.backend
                        && !font_supports_simplified_chinese(primary)
                    {
                        let mut cjk_renderer =
                            Self::from_font_arc(cjk_font, Some(primary.clone()), cjk_face);
                        cjk_renderer.outline_size_scale = outline.2;
                        cjk_renderer.apply_fixed_pitch_fallback(family);
                        return Some(cjk_renderer);
                    }
                }
                renderer.outline_size_scale = outline.2;
                renderer.apply_fixed_pitch_fallback(family);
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
            self.bold_extra_advance(px)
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
        let prev_y: f32 = lines
            .iter()
            .take(last_idx)
            .map(|l| l.ruby_height + line_step)
            .sum();
        let last_ruby = lines.get(last_idx).map(|l| l.ruby_height).unwrap_or(0.0);
        (x, prev_y + last_ruby)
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
        let total_h: f32 = lines.iter().map(|l| l.ruby_height + line_step).sum();
        total_h.ceil().max(0.0) as u32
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
        let ruby_headroom = ruby_line_headroom(px);
        let ruby_px = ruby_font_px(px);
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
                    if !line.elems.iter().any(|e| matches!(e, LayoutElem::Ruby { .. })) {
                        line.ruby_height = 0.0;
                    }
                    moved.reverse();
                    let mut next_line = LayoutLine::default();
                    for m in moved {
                        if matches!(m, LayoutElem::Ruby { .. }) {
                            next_line.ruby_height = next_line.ruby_height.max(ruby_headroom);
                        }
                        next_line.width += m.advance();
                        next_line.elems.push(m);
                    }
                    next_line.width += advance;
                    next_line.elems.push(elem);
                    lines.push(next_line);
                } else {
                    lines.push(LayoutLine {
                        width: advance,
                        ruby_height: 0.0,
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
                        self.bold_extra_advance(px)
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
                TextItem::Ruby { base, ruby } => {
                    let bold_extra = if ((cur_style & !baked_style) & STYLE_BOLD) != 0 {
                        self.bold_extra_advance(px)
                    } else {
                        0.0
                    };
                    if ruby.is_empty() {
                        for c in base.chars() {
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
                        continue;
                    }
                    let mut base_chars = Vec::new();
                    let mut base_width = 0.0f32;
                    for c in base.chars() {
                        if c == '\r' || c == '\n' {
                            continue;
                        }
                        let adv = self.glyph(c, px).advance + bold_extra;
                        base_width += adv;
                        base_chars.push((c, adv));
                    }
                    let ruby_bold_extra = if (cur_style & STYLE_BOLD) != 0 {
                        bold_extra_advance(ruby_px)
                    } else {
                        0.0
                    };
                    let mut ruby_chars = Vec::new();
                    let mut ruby_width = 0.0f32;
                    for c in ruby.chars() {
                        if c == '\r' || c == '\n' {
                            continue;
                        }
                        let adv = self.ruby_glyph(c, ruby_px).advance + ruby_bold_extra;
                        ruby_width += adv;
                        ruby_chars.push((c, adv));
                    }
                    if base_chars.is_empty() && ruby_chars.is_empty() {
                        continue;
                    }
                    let span_width = base_width.max(ruby_width);
                    let elem = LayoutElem::Ruby {
                        base_chars,
                        ruby_chars,
                        base_width,
                        ruby_width,
                        span_width,
                        color: cur_color,
                        font_style: cur_style,
                    };
                    let line = lines.last_mut().unwrap();
                    if line.width + span_width > max_w && !line.elems.is_empty() {
                        lines.push(LayoutLine {
                            width: span_width,
                            ruby_height: ruby_headroom,
                            elems: vec![elem],
                        });
                    } else {
                        line.ruby_height = line.ruby_height.max(ruby_headroom);
                        line.width += span_width;
                        line.elems.push(elem);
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
                            ruby_height: 0.0,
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
                let scale = em_to_ab_glyph_scale(font, px);
                let sf = font.as_scaled(scale);
                // Clamp Noto CJK's oversized hhea ascent to match Win32 GDI CJK baseline.
                let ascent = sf.ascent().min(px * 0.80);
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

    fn ruby_ascent(&self, ruby_px: f32) -> f32 {
        use ab_glyph::{Font, ScaleFont};
        match &self.backend {
            FontBackend::Outline { primary: font, .. } => {
                let scale = em_to_ab_glyph_scale(font, ruby_px);
                font.as_scaled(scale).ascent().min(ruby_px * 0.80)
            }
            FontBackend::Pixel {
                font,
                fallback: Some((primary, _)),
            } if (ruby_px - f32::from(font.cell_height)).abs() > 2.0 => {
                let scale = em_to_ab_glyph_scale(primary, ruby_px);
                primary.as_scaled(scale).ascent().min(ruby_px * 0.80)
            }
            FontBackend::Pixel { font, .. } => {
                let scale = if font.cell_height > 0 {
                    ruby_px / f32::from(font.cell_height)
                } else {
                    1.0
                };
                f32::from(font.ascent) * scale
            }
        }
    }

    fn rasterize_outline(
        primary: &ab_glyph::FontArc,
        fallback: Option<&ab_glyph::FontArc>,
        c: char,
        px: f32,
        monospace_halfwidth: bool,
    ) -> Glyph {
        use ab_glyph::{Font, ScaleFont};
        let covers = |f: &ab_glyph::FontArc| -> Option<ab_glyph::GlyphId> {
            let id = f.glyph_id(c);
            (id.0 != 0 && (c.is_whitespace() || f.outline(id).is_some())).then_some(id)
        };
        let (font, id) = if let Some(pid) = covers(primary) {
            (primary, pid)
        } else if let Some(fb) = fallback
            && let Some(fid) = covers(fb)
        {
            (fb, fid)
        } else {
            (primary, primary.glyph_id(c))
        };
        let scale = em_to_ab_glyph_scale(font, px);
        let eff_em = outline_effective_em_px(font, px);
        let sf = font.as_scaled(scale);
        let orig_advance = sf.h_advance(id);
        let (px_scale, advance, x_shift) = if monospace_halfwidth
            && let Some(target_adv) = fixed_pitch_target_advance(c, eff_em)
        {
            if orig_advance > target_adv && orig_advance > 0.0 {
                let sx = scale * (target_adv / orig_advance);
                (ab_glyph::PxScale { x: sx, y: scale }, target_adv, 0)
            } else {
                let shift = ((target_adv - orig_advance) * 0.5).round() as i32;
                (ab_glyph::PxScale::from(scale), target_adv, shift)
            }
        } else {
            (ab_glyph::PxScale::from(scale), orig_advance, 0)
        };
        let g = id.with_scale_and_position(px_scale, ab_glyph::point(0.0, 0.0));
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
                    ox: b.min.x.floor() as i32 + x_shift,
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
        let key = (c, (px * 4.0) as u32, false);
        if let Some(g) = self.cache.get(&key) {
            return g.clone();
        }
        let mono = self.monospace_halfwidth;
        let glyph = match &self.backend {
            FontBackend::Outline { primary, fallback } => {
                Self::rasterize_outline(primary, fallback.as_ref(), c, px, mono)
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
                    Self::rasterize_outline(primary, secondary.as_ref(), c, px, mono)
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

    fn ruby_glyph(&mut self, c: char, ruby_px: f32) -> Glyph {
        let key = (c, (ruby_px * 4.0) as u32, true);
        if let Some(g) = self.cache.get(&key) {
            return g.clone();
        }
        let glyph = match &self.backend {
            FontBackend::Outline { primary, fallback } => {
                Self::rasterize_outline(primary, fallback.as_ref(), c, ruby_px, false)
            }
            FontBackend::Pixel { font, fallback } => {
                if let Some((primary, secondary)) = fallback
                    && (ruby_px - f32::from(font.cell_height)).abs() > 2.0
                {
                    Self::rasterize_outline(primary, secondary.as_ref(), c, ruby_px, false)
                } else if let Some(g) = font.try_raster(c, ruby_px) {
                    Glyph {
                        advance: g.advance,
                        ox: g.ox,
                        oy: g.oy,
                        w: g.w,
                        h: g.h,
                        cov: g.cov,
                    }
                } else if let Some((primary, secondary)) = fallback {
                    Self::rasterize_outline(primary, secondary.as_ref(), c, ruby_px, false)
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
        let ruby_px = ruby_font_px(px);
        let ruby_ascent = self.ruby_ascent(ruby_px);
        let blit_glyph = |rgba: &mut [u8],
                          g: &Glyph,
                          pen_x: f32,
                          top: f32,
                          ascent_val: f32,
                          col: [u8; 4],
                          style: u8,
                          baked: u8| {
            let synth_style = style & !baked;
            let bold = (synth_style & STYLE_BOLD) != 0;
            let italic = (synth_style & STYLE_ITALIC) != 0;
            let baseline = (top + ascent_val).round() as i32;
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
        let mut line_top = -(scroll_y as f32);

        for line in &lines {
            let total_line_h = line.ruby_height + line_step;
            let ruby_y = line_top;
            let y = line_top + line.ruby_height;
            line_top += total_line_h;
            if ruby_y + total_line_h <= 0.0 {
                continue;
            }
            if ruby_y >= h as f32 {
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
                            blit_glyph(
                                &mut rgba,
                                &g,
                                x + 2.0,
                                y + 2.0,
                                ascent,
                                shadow_color,
                                *elem_style,
                                baked_style,
                            );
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
                                    ascent,
                                    border_color,
                                    *elem_style,
                                    baked_style,
                                );
                            }
                        }
                        blit_glyph(&mut rgba, &g, x, y, ascent, draw_col, *elem_style, baked_style);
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
                    LayoutElem::Ruby {
                        base_chars,
                        ruby_chars,
                        base_width,
                        ruby_width,
                        span_width,
                        color: override_color,
                        font_style: elem_style,
                    } => {
                        let draw_col = override_color
                            .map(|c| tcolor(c as i64, color[3]))
                            .unwrap_or(color);
                        // 1. Draw ruby characters centered / evenly distributed in [ruby_y..y).
                        if !ruby_chars.is_empty() {
                            let n = ruby_chars.len();
                            let (start_off, gap) = if n > 1 && *span_width > *ruby_width {
                                let g = ((*span_width - *ruby_width) / n as f32).min(ruby_px * 1.2);
                                let used = *ruby_width + g * (n - 1) as f32;
                                (((*span_width - used) * 0.5).max(0.0), g)
                            } else {
                                (((*span_width - *ruby_width) * 0.5).max(0.0), 0.0)
                            };
                            let mut rx = x + start_off;
                            let ruby_draw_y =
                                ruby_y + ((line.ruby_height - ruby_px) * 0.5).max(0.0);
                            for &(rc, radv) in ruby_chars {
                                let rg = self.ruby_glyph(rc, ruby_px);
                                if shadow {
                                    blit_glyph(
                                        &mut rgba,
                                        &rg,
                                        rx + 1.0,
                                        ruby_draw_y + 1.0,
                                        ruby_ascent,
                                        shadow_color,
                                        *elem_style,
                                        0,
                                    );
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
                                            &rg,
                                            rx + dx,
                                            ruby_draw_y + dy,
                                            ruby_ascent,
                                            border_color,
                                            *elem_style,
                                            0,
                                        );
                                    }
                                }
                                blit_glyph(
                                    &mut rgba,
                                    &rg,
                                    rx,
                                    ruby_draw_y,
                                    ruby_ascent,
                                    draw_col,
                                    *elem_style,
                                    0,
                                );
                                rx += radv + gap;
                            }
                        }
                        // 2. Draw base characters centered within span_width at y.
                        let mut bx = x + ((*span_width - *base_width) * 0.5).max(0.0);
                        let bx_start = bx.round() as i32;
                        for &(bc, badv) in base_chars {
                            let bg = self.glyph(bc, px);
                            if shadow {
                                blit_glyph(
                                    &mut rgba,
                                    &bg,
                                    bx + 2.0,
                                    y + 2.0,
                                    ascent,
                                    shadow_color,
                                    *elem_style,
                                    baked_style,
                                );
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
                                        &bg,
                                        bx + dx,
                                        y + dy,
                                        ascent,
                                        border_color,
                                        *elem_style,
                                        baked_style,
                                    );
                                }
                            }
                            blit_glyph(
                                &mut rgba,
                                &bg,
                                bx,
                                y,
                                ascent,
                                draw_col,
                                *elem_style,
                                baked_style,
                            );
                            bx += badv;
                        }
                        let bx_end = bx.round() as i32;
                        if (*elem_style & STYLE_UNDERLINE) != 0 {
                            let uy = (y + ascent + (px * 0.08).max(1.0)).round() as i32;
                            if shadow {
                                draw_hline(
                                    &mut rgba,
                                    bx_start + 2,
                                    bx_end + 2,
                                    uy + 2,
                                    line_thick,
                                    shadow_color,
                                );
                            }
                            draw_hline(&mut rgba, bx_start, bx_end, uy, line_thick, draw_col);
                        }
                        if (*elem_style & STYLE_STRIKEOUT) != 0 {
                            let sy = (y + ascent * 0.62).round() as i32;
                            draw_hline(&mut rgba, bx_start, bx_end, sy, line_thick, draw_col);
                        }
                        x += *span_width;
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
    if px >= 16.0 { 1.0 } else { 0.5 }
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
    ruby_height: f32,
    elems: Vec<LayoutElem>,
}

enum LayoutElem {
    Char {
        ch: char,
        advance: f32,
        color: Option<u32>,
        font_style: u8,
    },
    Ruby {
        base_chars: Vec<(char, f32)>,
        ruby_chars: Vec<(char, f32)>,
        base_width: f32,
        ruby_width: f32,
        span_width: f32,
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
            LayoutElem::Ruby { span_width, .. } => *span_width,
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
pub(crate) static TEST_STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::TEST_STATE_LOCK;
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
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
                TextItem::Ruby { base, .. } => base.as_str(),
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
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::clear_text_remaps();
        super::set_host_fonts(None, None);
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

    const INCIDENT_ANOMALY_TEXT: &str = "【Retrom实测】鲷鱼烧·邋遢·骤";

    /// Builds a minimal valid TrueType font mapping every BMP char in `chars` to a
    /// rectangular glyph of size `(xmax, ymax)` with the given OpenType family name.
    fn minimal_ttf_with_chars(family: &str, chars: &[char], xmax: i16, ymax: i16) -> Vec<u8> {
        let mut sorted: Vec<u16> = chars
            .iter()
            .filter_map(|&ch| u16::try_from(u32::from(ch)).ok())
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        assert!(!sorted.is_empty());

        let seg_count = sorted.len() + 1;
        let seg_count_x2 = (seg_count * 2) as u16;
        let entry_selector = seg_count.ilog2() as u16;
        let search_range = (1u16 << entry_selector) * 2;
        let range_shift = seg_count_x2 - search_range;
        let subtable_len = (16 + seg_count * 8) as u16;

        let mut cmap = Vec::new();
        for v in [0u16, 1, 3, 1] {
            cmap.extend(v.to_be_bytes());
        }
        cmap.extend(12u32.to_be_bytes());
        for v in [
            4u16,
            subtable_len,
            0,
            seg_count_x2,
            search_range,
            entry_selector,
            range_shift,
        ] {
            cmap.extend(v.to_be_bytes());
        }
        for &cp in &sorted {
            cmap.extend(cp.to_be_bytes());
        }
        cmap.extend(0xFFFFu16.to_be_bytes());
        cmap.extend(0u16.to_be_bytes());
        for &cp in &sorted {
            cmap.extend(cp.to_be_bytes());
        }
        cmap.extend(0xFFFFu16.to_be_bytes());
        for &cp in &sorted {
            let id_delta = 1u16.wrapping_sub(cp);
            cmap.extend(id_delta.to_be_bytes());
        }
        cmap.extend(1u16.to_be_bytes());
        for _ in 0..seg_count {
            cmap.extend(0u16.to_be_bytes());
        }

        let mut glyf = Vec::new();
        for v in [1i16, 0, 0, xmax, ymax] {
            glyf.extend(v.to_be_bytes());
        }
        glyf.extend(3u16.to_be_bytes());
        glyf.extend(0u16.to_be_bytes());
        glyf.extend([0x01u8; 4]);
        for v in [0i16, xmax, 0, -xmax, 0, 0, ymax, 0] {
            glyf.extend(v.to_be_bytes());
        }
        if !glyf.len().is_multiple_of(2) {
            glyf.push(0);
        }

        let mut head = vec![0u8; 54];
        head[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[38..40].copy_from_slice(&1000i16.to_be_bytes());
        head[40..42].copy_from_slice(&1000i16.to_be_bytes());
        head[46..48].copy_from_slice(&8u16.to_be_bytes());
        head[48..50].copy_from_slice(&2i16.to_be_bytes());

        let mut hhea = vec![0u8; 36];
        hhea[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        hhea[10..12].copy_from_slice(&1000u16.to_be_bytes());
        hhea[34..36].copy_from_slice(&2u16.to_be_bytes());

        let mut hmtx = Vec::new();
        for (adv, lsb) in [(500u16, 0i16), (xmax.max(200) as u16, 0i16)] {
            hmtx.extend(adv.to_be_bytes());
            hmtx.extend(lsb.to_be_bytes());
        }

        let mut loca = Vec::new();
        for off in [0u16, 0, (glyf.len() / 2) as u16] {
            loca.extend(off.to_be_bytes());
        }

        let mut maxp = vec![0u8; 32];
        maxp[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&2u16.to_be_bytes());
        maxp[6..8].copy_from_slice(&4u16.to_be_bytes());
        maxp[8..10].copy_from_slice(&1u16.to_be_bytes());

        let name_utf16: Vec<u8> = family
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        let mut name = Vec::new();
        for v in [0u16, 1, 18, 3, 1, 0x0409, 1, name_utf16.len() as u16, 0] {
            name.extend(v.to_be_bytes());
        }
        name.extend(&name_utf16);

        let mut os2 = vec![0u8; 96];
        os2[0..2].copy_from_slice(&4u16.to_be_bytes());
        os2[4..6].copy_from_slice(&400u16.to_be_bytes());
        os2[6..8].copy_from_slice(&5u16.to_be_bytes());
        os2[68..70].copy_from_slice(&800i16.to_be_bytes());
        os2[70..72].copy_from_slice(&(-200i16).to_be_bytes());
        os2[74..76].copy_from_slice(&800u16.to_be_bytes());
        os2[76..78].copy_from_slice(&200u16.to_be_bytes());

        let mut post = vec![0u8; 32];
        post[..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());

        let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"OS/2", os2),
            (b"cmap", cmap),
            (b"glyf", glyf),
            (b"head", head),
            (b"hhea", hhea),
            (b"hmtx", hmtx),
            (b"loca", loca),
            (b"maxp", maxp),
            (b"name", name),
            (b"post", post),
        ];
        tables.sort_by_key(|(tag, _)| **tag);

        let num_tables = tables.len() as u16;
        let entry_sel = num_tables.ilog2() as u16;
        let sr = (1u16 << entry_sel) * 16;
        let rs = num_tables * 16 - sr;
        let mut out = Vec::new();
        out.extend(0x0001_0000u32.to_be_bytes());
        out.extend(num_tables.to_be_bytes());
        out.extend(sr.to_be_bytes());
        out.extend(entry_sel.to_be_bytes());
        out.extend(rs.to_be_bytes());

        let mut offset = 12 + usize::from(num_tables) * 16;
        let mut body = Vec::new();
        for (tag, data) in tables {
            let len = data.len();
            out.extend_from_slice(tag);
            out.extend(0u32.to_be_bytes());
            out.extend((offset as u32).to_be_bytes());
            out.extend((len as u32).to_be_bytes());
            body.extend(&data);
            while !body.len().is_multiple_of(4) {
                body.push(0);
            }
            offset = 12 + usize::from(num_tables) * 16 + body.len();
        }
        out.extend(body);
        out
    }

    #[test]
    fn sc_coverage_probe_matches_canonical_24_codepoints_and_classifies_fonts() {
        let expected_codepoints: [u32; 24] = [
            0x8FD9, 0x4EEC, 0x8BF4, 0x6CA1, 0x5BF9, 0x8BA9, 0x8FD8, 0x8FDB, 0x7ED9, 0x8FC7, 0x4F1A,
            0x6765, 0x7740, 0x91CC, 0x4E48, 0x4E3A, 0x79CD, 0x6837, 0x70B9, 0x5934, 0x9CB7, 0x908B,
            0x9062, 0x9AA4,
        ];
        assert_eq!(super::SC_COVERAGE_PROBE.len(), 24);
        for (&ch, &cp) in super::SC_COVERAGE_PROBE.iter().zip(&expected_codepoints) {
            assert_eq!(u32::from(ch), cp);
        }

        let mut full_sc_chars: Vec<char> = super::SC_COVERAGE_PROBE.to_vec();
        full_sc_chars.extend(INCIDENT_ANOMALY_TEXT.chars());
        let full_sc_bytes = minimal_ttf_with_chars("FullSCFace", &full_sc_chars, 650, 700);

        // Subset font covers first 20 common SC chars + `鱼烧骤` but lacks `鲷` / `邋` / `遢`.
        let mut subset_chars: Vec<char> = super::SC_COVERAGE_PROBE[..20].to_vec();
        subset_chars.extend(['鱼', '烧', '骤']);
        let subset_bytes = minimal_ttf_with_chars("SubsetSCFace", &subset_chars, 650, 700);

        // Missing only a single rare probe character (`鲷` U+9CB7).
        let missing_tai_chars: Vec<char> = super::SC_COVERAGE_PROBE
            .iter()
            .copied()
            .filter(|&c| c != '鲷')
            .collect();
        let missing_tai_bytes = minimal_ttf_with_chars("MissingTaiFace", &missing_tai_chars, 650, 700);

        // JP-only and ASCII-only fonts.
        let jp_chars: Vec<char> = "あいうえお日本語A".chars().collect();
        let jp_bytes = minimal_ttf_with_chars("JpOnlyFace", &jp_chars, 650, 700);
        let ascii_chars: Vec<char> = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".chars().collect();
        let ascii_bytes = minimal_ttf_with_chars("AsciiOnlyFace", &ascii_chars, 650, 700);

        assert!(super::font_bytes_supports_simplified_chinese(&full_sc_bytes));
        assert!(!super::font_bytes_supports_simplified_chinese(&subset_bytes));
        assert!(!super::font_bytes_supports_simplified_chinese(&missing_tai_bytes));
        assert!(!super::font_bytes_supports_simplified_chinese(&jp_bytes));
        assert!(!super::font_bytes_supports_simplified_chinese(&ascii_bytes));

        let full_arc = super::load_font_arc_regular(full_sc_bytes, 0).unwrap();
        let subset_arc = super::load_font_arc_regular(subset_bytes, 0).unwrap();
        let jp_arc = super::load_font_arc_regular(jp_bytes, 0).unwrap();
        assert!(super::font_supports_simplified_chinese(&full_arc));
        assert!(!super::font_supports_simplified_chinese(&subset_arc));
        assert!(!super::font_supports_simplified_chinese(&jp_arc));
    }

    #[test]
    fn font_priority_preserves_full_sc_rejects_subset_jp_and_bypasses_lft_bitmap() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::clear_text_remaps();
        super::set_host_fonts(None, None);

        let mut full_sc_chars: Vec<char> = super::SC_COVERAGE_PROBE.to_vec();
        full_sc_chars.extend(INCIDENT_ANOMALY_TEXT.chars());
        let mut host_cjk_chars = full_sc_chars.clone();
        host_cjk_chars.extend(['★', 'あ', '日', '本', '語']);
        let mut subset_chars: Vec<char> = super::SC_COVERAGE_PROBE[..20].to_vec();
        subset_chars.extend(['鱼', '烧', '骤']);
        let jp_chars: Vec<char> = "あいうえお日本語A".chars().collect();

        // Host CJK has narrow 300px advance; game fonts have wide 700px advance so we can
        // verify which font actually rasterized each glyph.
        let host_bytes = minimal_ttf_with_chars("HostCJK", &host_cjk_chars, 300, 500);
        let full_bytes = minimal_ttf_with_chars("FullSCGame", &full_sc_chars, 700, 700);
        let subset_bytes = minimal_ttf_with_chars("SubsetSCGame", &subset_chars, 700, 700);
        let jp_bytes = minimal_ttf_with_chars("JpOnlyGame", &jp_chars, 700, 700);

        let host_arc = super::load_font_arc_regular(host_bytes, 0).unwrap();
        let full_arc = super::load_font_arc_regular(full_bytes.clone(), 0).unwrap();
        let subset_arc = super::load_font_arc_regular(subset_bytes.clone(), 0).unwrap();
        let jp_arc = super::load_font_arc_regular(jp_bytes.clone(), 0).unwrap();

        // Direct pair selection under font_priority=true:
        let ((p_full, p_full_name), fb_full) = super::select_font_pair_with_priority(
            Some((full_arc, "full-sc".into())),
            (host_arc.clone(), "bundled-cjk".into()),
            true,
        );
        assert_eq!(p_full_name, "full-sc");
        assert_eq!(fb_full.as_ref().map(|(_, n)| n.as_str()), Some("bundled-cjk"));
        let mut full_renderer =
            TextRenderer::from_font_arc(p_full, fb_full.map(|(f, _)| f), p_full_name);
        // FullSCGame renders incident string using its wide glyphs, while missing '★' falls back to HostCJK.
        assert!(full_renderer.glyph('鲷', 24.0).advance > full_renderer.glyph('★', 24.0).advance);
        assert!(full_renderer.glyph('★', 24.0).w > 0);

        let ((_, p_sub_name), _) = super::select_font_pair_with_priority(
            Some((subset_arc, "subset-sc".into())),
            (host_arc.clone(), "bundled-cjk".into()),
            true,
        );
        assert_eq!(p_sub_name, "bundled-cjk");

        let ((_, p_jp_name), _) = super::select_font_pair_with_priority(
            Some((jp_arc, "jp-only".into())),
            (host_arc.clone(), "bundled-cjk".into()),
            true,
        );
        assert_eq!(p_jp_name, "bundled-cjk");

        // End-to-end game outline catalog + `.lft` bitmap bypass under font_priority=true.
        super::set_host_cjk_and_overlay_fonts((host_arc, "bundled-cjk".into()), None, true);
        assert_eq!(super::register_game_outline_font_bytes("full_sc.ttf", &full_bytes), 1);
        assert_eq!(super::register_game_outline_font_bytes("subset_sc.ttf", &subset_bytes), 1);
        assert_eq!(super::register_game_outline_font_bytes("jp_only.ttf", &jp_bytes), 1);

        let cov = [255u8; 16];
        let (name_bytes, _, _) = encoding_rs::SHIFT_JIS.encode("07やさしさゴシック");
        let lft = crate::lft::LivePixelFont::parse(&crate::lft::build_synthetic_lft_styled(
            name_bytes.as_ref(),
            20,
            0,
            &[(u16::from(b'A'), 10, &cov)],
        ))
        .unwrap();
        let mut lft_catalog = PixelFontCatalog::default();
        lft_catalog.insert_parsed(lft);

        // Under font_priority=true:
        // 1. FullSCGame is preserved as primary.
        let mut r_full =
            TextRenderer::load_family_for_size("FullSCGame", 24.0, 0, &lft_catalog, None).unwrap();
        assert_eq!(r_full.face(), "GameFont:full_sc.ttf");
        // 2. SubsetSCGame and JpOnlyGame switch to bundled-cjk.
        let mut r_sub =
            TextRenderer::load_family_for_size("SubsetSCGame", 24.0, 0, &lft_catalog, None)
                .unwrap();
        assert_eq!(r_sub.face(), "bundled-cjk");
        let r_jp =
            TextRenderer::load_family_for_size("JpOnlyGame", 24.0, 0, &lft_catalog, None).unwrap();
        assert_eq!(r_jp.face(), "bundled-cjk");
        // 3. `.lft` bitmap font is bypassed to bundled-cjk.
        let r_lft_priority = TextRenderer::load_family_for_size(
            "07やさしさゴシック",
            20.0,
            0,
            &lft_catalog,
            None,
        )
        .unwrap();
        assert!(!r_lft_priority.is_pixel_font());
        assert_eq!(r_lft_priority.face(), "bundled-cjk");

        // Rasterize full incident anomaly string with BOTH preserved FullSCGame and switched HostCJK.
        let incident_items: Vec<TextItem> = INCIDENT_ANOMALY_TEXT
            .chars()
            .map(|c| TextItem::Char(c.to_string()))
            .collect();
        for renderer in [&mut r_full, &mut r_sub] {
            for ch in INCIDENT_ANOMALY_TEXT.chars() {
                let g = renderer.glyph(ch, 24.0);
                assert!(
                    g.w > 0 && g.h > 0 && g.cov.iter().any(|&a| a > 0),
                    "expected visible rasterized pixels for '{ch}' in {}",
                    renderer.face()
                );
            }
            let img = renderer.render(&incident_items, 400, 48, 24.0, [255, 255, 255, 255], false);
            assert!(img.rgba.chunks_exact(4).any(|px| px[3] > 0));
        }

        // Turning font_priority off restores `.lft` bitmap selection.
        super::set_font_priority(false);
        let r_lft_normal = TextRenderer::load_family_for_size(
            "07やさしさゴシック",
            20.0,
            0,
            &lft_catalog,
            None,
        )
        .unwrap();
        assert!(r_lft_normal.is_pixel_font());

        super::clear_text_remaps();
        super::set_host_fonts(None, None);
    }

    #[test]
    fn prepare_display_text_resolves_text_hook_without_codepage_corruption() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::clear_text_remaps();

        let mut table = vec![0u8; super::TEXT_CODEPAGE_BYTES];
        // Map '鲷' -> '誤' in codepage to prove TextHook output is NEVER double-remapped.
        let idx = ('鲷' as usize) * 2;
        table[idx..idx + 2].copy_from_slice(&('誤' as u16).to_le_bytes());
        super::set_text_codepage(Some(&table)).unwrap();

        let payload = crate::text_hook::TextHook::encode(
            true,
            &[("アリス", "爱丽丝")],
            &[],
            &[("テスト本文", INCIDENT_ANOMALY_TEXT)],
        );
        let hook = std::sync::Arc::new(crate::text_hook::TextHook::parse(&payload).unwrap());
        super::set_text_hook(Some(hook));

        assert_eq!(
            super::prepare_display_text("テスト本文").as_ref(),
            INCIDENT_ANOMALY_TEXT
        );
        assert_eq!(
            super::prepare_display_text("【アリス】").as_ref(),
            "【爱丽丝】"
        );
        // Already-translated string is never re-translated or corrupted.
        assert_eq!(
            super::prepare_display_text(INCIDENT_ANOMALY_TEXT).as_ref(),
            INCIDENT_ANOMALY_TEXT
        );

        super::clear_text_remaps();
    }

    /// Builds a valid TrueType font with custom `hhea` ascender/descender (e.g. Noto CJK's
    /// 1160/-288 with unitsPerEm=1000) and per-character advance widths.
    fn minimal_ttf_with_metrics(
        family: &str,
        glyphs: &[(char, u16)],
        hhea_ascender: i16,
        hhea_descender: i16,
    ) -> Vec<u8> {
        let mut sorted: Vec<(u16, u16)> = glyphs
            .iter()
            .filter_map(|&(ch, adv)| u16::try_from(u32::from(ch)).ok().map(|cp| (cp, adv)))
            .collect();
        sorted.sort_unstable_by_key(|&(cp, _)| cp);
        sorted.dedup_by_key(|item| item.0);
        assert!(!sorted.is_empty());

        let num_glyphs = (sorted.len() + 1) as u16;
        let seg_count = sorted.len() + 1;
        let seg_count_x2 = (seg_count * 2) as u16;
        let entry_selector = seg_count.ilog2() as u16;
        let search_range = (1u16 << entry_selector) * 2;
        let range_shift = seg_count_x2 - search_range;
        let subtable_len = (16 + seg_count * 8) as u16;

        let mut cmap = Vec::new();
        for v in [0u16, 1, 3, 1] {
            cmap.extend(v.to_be_bytes());
        }
        cmap.extend(12u32.to_be_bytes());
        for v in [
            4u16,
            subtable_len,
            0,
            seg_count_x2,
            search_range,
            entry_selector,
            range_shift,
        ] {
            cmap.extend(v.to_be_bytes());
        }
        for &(cp, _) in &sorted {
            cmap.extend(cp.to_be_bytes());
        }
        cmap.extend(0xFFFFu16.to_be_bytes());
        cmap.extend(0u16.to_be_bytes());
        for &(cp, _) in &sorted {
            cmap.extend(cp.to_be_bytes());
        }
        cmap.extend(0xFFFFu16.to_be_bytes());
        for (i, &(cp, _)) in sorted.iter().enumerate() {
            let gid = (i + 1) as u16;
            let id_delta = gid.wrapping_sub(cp);
            cmap.extend(id_delta.to_be_bytes());
        }
        cmap.extend(1u16.to_be_bytes());
        for _ in 0..seg_count {
            cmap.extend(0u16.to_be_bytes());
        }

        let mut glyf = Vec::new();
        let mut loca_offsets: Vec<u16> = vec![0, 0]; // gid 0 empty
        for &(_, adv) in &sorted {
            let xmax = (adv.clamp(120, 900)) as i16;
            let ymax = 700i16;
            for v in [1i16, 0, 0, xmax, ymax] {
                glyf.extend(v.to_be_bytes());
            }
            glyf.extend(3u16.to_be_bytes());
            glyf.extend(0u16.to_be_bytes());
            glyf.extend([0x01u8; 4]);
            for v in [0i16, xmax, 0, -xmax, 0, 0, ymax, 0] {
                glyf.extend(v.to_be_bytes());
            }
            if !glyf.len().is_multiple_of(2) {
                glyf.push(0);
            }
            loca_offsets.push((glyf.len() / 2) as u16);
        }

        let mut head = vec![0u8; 54];
        head[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[38..40].copy_from_slice(&1000i16.to_be_bytes());
        head[40..42].copy_from_slice(&1000i16.to_be_bytes());
        head[46..48].copy_from_slice(&8u16.to_be_bytes());
        head[48..50].copy_from_slice(&2i16.to_be_bytes());

        let mut hhea = vec![0u8; 36];
        hhea[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hhea[4..6].copy_from_slice(&hhea_ascender.to_be_bytes());
        hhea[6..8].copy_from_slice(&hhea_descender.to_be_bytes());
        hhea[10..12].copy_from_slice(&1000u16.to_be_bytes());
        hhea[34..36].copy_from_slice(&num_glyphs.to_be_bytes());

        let mut hmtx = Vec::new();
        hmtx.extend(500u16.to_be_bytes());
        hmtx.extend(0i16.to_be_bytes());
        for &(_, adv) in &sorted {
            hmtx.extend(adv.to_be_bytes());
            hmtx.extend(0i16.to_be_bytes());
        }

        let mut loca = Vec::new();
        for off in loca_offsets {
            loca.extend(off.to_be_bytes());
        }

        let mut maxp = vec![0u8; 32];
        maxp[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&num_glyphs.to_be_bytes());
        maxp[6..8].copy_from_slice(&4u16.to_be_bytes());
        maxp[8..10].copy_from_slice(&1u16.to_be_bytes());

        let name_utf16: Vec<u8> = family
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        let mut name = Vec::new();
        for v in [0u16, 1, 18, 3, 1, 0x0409, 1, name_utf16.len() as u16, 0] {
            name.extend(v.to_be_bytes());
        }
        name.extend(&name_utf16);

        let mut os2 = vec![0u8; 96];
        os2[0..2].copy_from_slice(&4u16.to_be_bytes());
        os2[4..6].copy_from_slice(&400u16.to_be_bytes());
        os2[6..8].copy_from_slice(&5u16.to_be_bytes());
        os2[68..70].copy_from_slice(&hhea_ascender.to_be_bytes());
        os2[70..72].copy_from_slice(&hhea_descender.to_be_bytes());
        os2[74..76].copy_from_slice(&(hhea_ascender.max(0) as u16).to_be_bytes());
        os2[76..78].copy_from_slice(&((-hhea_descender).max(0) as u16).to_be_bytes());

        let mut post = vec![0u8; 32];
        post[..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());

        let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"OS/2", os2),
            (b"cmap", cmap),
            (b"glyf", glyf),
            (b"head", head),
            (b"hhea", hhea),
            (b"hmtx", hmtx),
            (b"loca", loca),
            (b"maxp", maxp),
            (b"name", name),
            (b"post", post),
        ];
        tables.sort_by_key(|(tag, _)| **tag);

        let num_tables = tables.len() as u16;
        let entry_sel = num_tables.ilog2() as u16;
        let sr = (1u16 << entry_sel) * 16;
        let rs = num_tables * 16 - sr;
        let mut out = Vec::new();
        out.extend(0x0001_0000u32.to_be_bytes());
        out.extend(num_tables.to_be_bytes());
        out.extend(sr.to_be_bytes());
        out.extend(entry_sel.to_be_bytes());
        out.extend(rs.to_be_bytes());

        let mut offset = 12 + usize::from(num_tables) * 16;
        let mut body = Vec::new();
        for (tag, data) in tables {
            let len = data.len();
            out.extend_from_slice(tag);
            out.extend(0u32.to_be_bytes());
            out.extend((offset as u32).to_be_bytes());
            out.extend((len as u32).to_be_bytes());
            body.extend(&data);
            while !body.len().is_multiple_of(4) {
                body.push(0);
            }
            offset = 12 + usize::from(num_tables) * 16 + body.len();
        }
        out.extend(body);
        out
    }

    #[test]
    fn em_scale_parity_eliminates_hhea_oversize_shrink() {
        // Noto Sans CJK metrics: unitsPerEm = 1000, hhea ascender = 1160, descender = -288
        // (height_unscaled = 1448). Normalizing to WIN32_CJK_CELL_RATIO (1.16) restores Win32
        // CJK cell metrics (~15.52px EM at 18px) without oversizing by +20% or shrinking to 12.4px.
        let bytes = minimal_ttf_with_metrics(
            "NotoLikeCJK",
            &[
                ('あ', 1000),
                ('漢', 1000),
                ('-', 347),
                ('W', 947),
                ('N', 755),
                ('e', 562),
                ('w', 804),
                ('!', 302),
            ],
            1160,
            -288,
        );
        let arc = super::load_font_arc_regular(bytes, 0).unwrap();
        let mut renderer = TextRenderer::from_font_arc(arc, None, "NotoLikeCJK".into());

        let px = 18.0;
        let expected_em = px / super::WIN32_CJK_CELL_RATIO;
        let adv_kana = renderer.glyph('あ', px).advance;
        assert!(
            (adv_kana - expected_em).abs() < 0.05,
            "fullwidth glyph advance at 18px cell must match Win32 CJK cell ratio ({expected_em:.2}px, got {adv_kana})"
        );
        let (ascent, line_h) = renderer.line_metrics(px);
        assert_eq!(line_h, 18.0);
        assert!(
            ascent <= 18.0 * 0.80 + 0.01,
            "line_metrics ascent must stay clamped to <= 0.80 * px (got {ascent})"
        );

        // Compact bold badge "New!!" at 14px must fit single-line inside a 38px clip box.
        let new_badge_w = renderer.measure_text_width_raw_styled("New!!", 14.0, super::STYLE_BOLD);
        assert!(
            new_badge_w <= 38.0,
            "bold 'New!!' @ 14px must fit within 38px without wrapping (got {new_badge_w:.2}px)"
        );
    }

    #[test]
    fn fixed_pitch_cjk_fallback_quantizes_halfwidth_and_fullwidth_advances() {
        let _guard = TEST_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        super::clear_text_remaps();
        super::set_host_fonts(None, None);

        // Proportional Noto-like fallback font where '-' is narrow (347) and 'W' is wide (947).
        let bytes = minimal_ttf_with_metrics(
            "ProportionalCJK",
            &[('-', 347), (' ', 224), ('0', 555), ('W', 947), ('漢', 1000)],
            1160,
            -288,
        );
        let arc = super::load_font_arc_regular(bytes, 0).unwrap();
        super::set_host_fonts(Some((arc, "ProportionalCJK".into())), None);

        let catalog = PixelFontCatalog::default();
        let mut ms_gothic = TextRenderer::load_family("ＭＳ ゴシック", &catalog, None).unwrap();
        let mut ms_mincho = TextRenderer::load_family("MS Mincho", &catalog, None).unwrap();
        let mut ms_pgothic = TextRenderer::load_family("ＭＳ Ｐゴシック", &catalog, None).unwrap();

        let px = 18.0;
        let full = px / super::WIN32_CJK_CELL_RATIO;
        let half = full * 0.5;
        // Fixed-pitch CJK families quantize halfwidth ASCII to 0.5*eff_em and fullwidth CJK to 1.0*eff_em.
        assert!((ms_gothic.glyph('-', px).advance - half).abs() < 0.05);
        assert!((ms_gothic.glyph('W', px).advance - half).abs() < 0.05);
        assert!((ms_gothic.glyph('漢', px).advance - full).abs() < 0.05);
        assert!((ms_gothic.measure_text_width("----", px) - half * 4.0).abs() < 0.05);
        // Synthetic bold on fixed-pitch must NOT bloat advance width per character.
        assert!(
            (ms_gothic.measure_text_width_raw_styled("----", px, super::STYLE_BOLD) - half * 4.0)
                .abs()
                < 0.05
        );
        assert!((ms_mincho.glyph('-', px).advance - half).abs() < 0.05);
        assert!((ms_mincho.glyph('漢', px).advance - full).abs() < 0.05);

        // 53-char bold monospace Save slot line @ 18px stays ~411px (matching Wine ~421px -> ~64% box).
        let save_line = "-".repeat(53);
        let save_w = ms_gothic.measure_text_width_raw_styled(&save_line, 18.0, super::STYLE_BOLD);
        assert!(
            (395.0..=435.0).contains(&save_w),
            "53-char bold monospace save line @ 18px should match Wine ~421px (got {save_w:.1}px)"
        );

        // 13.5-em timeline date line @ 20px widens 120+w tooltip past 345px (all 5 ticks fit inside).
        let tip_w = 120.0
            + ms_mincho.measure_text_width_raw_styled("漢漢漢漢漢漢漢漢漢---------", 20.0, 0);
        assert!(
            tip_w >= 346.0,
            "13.5-em tooltip width must fit 240px tick bar at LEFT=105 (got {tip_w:.1}px)"
        );

        // Proportional family keeps proportional advances (not forced to 0.5*eff_em).
        let prop_dash = ms_pgothic.glyph('-', px).advance;
        let prop_w = ms_pgothic.glyph('W', px).advance;
        assert!(
            prop_w > prop_dash * 2.0,
            "MS PGothic must remain proportional (dash={prop_dash}, W={prop_w})"
        );

        super::set_host_fonts(None, None);
    }

    #[test]
    fn ruby_allocates_per_line_headroom_and_renders_centered_ruby_pixels() {
        let chars: Vec<(char, u16)> = "全裸登校学園ぜんらとうこうスクール普通行"
            .chars()
            .map(|c| (c, 1000))
            .collect();
        let bytes = minimal_ttf_with_metrics("RubyTestFont", &chars, 800, -200);
        let arc = super::load_font_arc_regular(bytes, 0).unwrap();
        let mut renderer = TextRenderer::from_font_arc(arc, None, "RubyTestFont".into());
        let empty = HashMap::new();
        let px = 28.0;
        let expected_headroom = super::ruby_line_headroom(px);

        // Non-ruby line keeps zero extra headroom.
        let plain = vec![TextItem::Char("普通行".into())];
        let plain_h = renderer.measure_total_height(&plain, 400.0, px, 4.0, 0, &empty);
        let (_, plain_y) = renderer.pen_after_styled(&plain, 400.0, px, 4.0, 0, &empty);
        assert_eq!(plain_h, 32);
        assert_eq!(plain_y, 0.0);

        // Ruby line allocates headroom ONLY for the ruby line and keeps non-ruby line 2 unchanged.
        let ruby_items = vec![
            TextItem::Ruby {
                base: "全裸登校学園".into(),
                ruby: "ぜんらとうこうスクール".into(),
            },
            TextItem::Newline,
            TextItem::Char("普通行".into()),
        ];
        let ruby_total_h = renderer.measure_total_height(&ruby_items, 400.0, px, 4.0, 0, &empty);
        assert_eq!(
            ruby_total_h,
            (expected_headroom + 32.0 + 32.0) as u32,
            "only ruby line should reserve ruby headroom"
        );
        let (_, pen_y_ruby_line) = renderer.pen_after_styled(
            &ruby_items[..1],
            400.0,
            px,
            4.0,
            0,
            &empty,
        );
        assert_eq!(
            pen_y_ruby_line, expected_headroom,
            "caret Y on ruby line must align with base text below ruby band"
        );

        // Render and verify non-empty pixels in BOTH top ruby band and base text band.
        let img = renderer.render_styled(
            &ruby_items[..1],
            240,
            64,
            px,
            4.0,
            [255, 255, 255, 255],
            0,
            false,
            [0; 4],
            false,
            [0; 4],
            0,
            0,
            &empty,
        );
        let split_y = expected_headroom as u32;
        let mut ruby_band_pixels = 0usize;
        let mut base_band_pixels = 0usize;
        for y in 0..img.h {
            for x in 0..img.w {
                let a = img.rgba[((y * img.w + x) * 4 + 3) as usize];
                if a > 0 {
                    if y < split_y {
                        ruby_band_pixels += 1;
                    } else if y < split_y + px as u32 {
                        base_band_pixels += 1;
                    }
                }
            }
        }
        assert!(
            ruby_band_pixels > 20,
            "expected visible ruby pixels above base text (got {ruby_band_pixels})"
        );
        assert!(
            base_band_pixels > 50,
            "expected visible base text pixels below ruby headroom (got {base_band_pixels})"
        );

        // Ruby span wraps atomically without splitting mid-word.
        let wrap_items = vec![
            TextItem::Char("普通".into()), // 2 * 28 = 56px
            TextItem::Ruby {
                base: "全裸登校".into(), // 4 * 28 = 112px
                ruby: "ぜんら".into(),
            },
        ];
        let wrapped = renderer.layout_items(&wrap_items, 120.0, px, px, 0, &empty);
        assert_eq!(wrapped.len(), 2);
        assert_eq!(wrapped[0].ruby_height, 0.0, "line 1 without ruby has 0 headroom");
        assert_eq!(wrapped[1].ruby_height, expected_headroom, "line 2 keeps atomic ruby span");
    }
}
