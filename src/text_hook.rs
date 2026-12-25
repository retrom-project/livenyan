//! Unified zero-latency `RTXTTHK1` external translation hook dictionary.
//!
//! Binary layout (all integers little-endian):
//! - Header (16 bytes):
//!   - `magic`: `b"RTXTTHK1"` (8 bytes)
//!   - `version`: `u32` (`== 1`)
//!   - `flags`: `u32` (`bit 0 = font_priority`)
//! - 3 sections in order: `speakers`, `by_id`, `by_text`.
//!   Each section begins with `count: u32` (`<= 2_000_000`), followed by `count`
//!   pairs of `(key_len: u32, key_utf8, val_len: u32, val_utf8)` where each
//!   string is `<= 1_048_576` bytes. Total payload `<= 64 MiB` with no trailing bytes.

use std::collections::{HashMap, HashSet};

pub const TEXT_HOOK_MAGIC: &[u8; 8] = b"RTXTTHK1";
pub const TEXT_HOOK_VERSION: u32 = 1;
pub const TEXT_HOOK_FLAG_FONT_PRIORITY: u32 = 1 << 0;

const MAX_TEXT_HOOK_BYTES: usize = 64 * 1024 * 1024;
const MAX_SECTION_ENTRIES: usize = 2_000_000;
const MAX_STRING_BYTES: usize = 1_048_576;

const SPEAKER_OPEN: char = '\u{3010}'; // 【
const SPEAKER_CLOSE: char = '\u{3011}'; // 】

/// In-memory O(1) lookup table decoded from an `RTXTTHK1` binary blob.
#[derive(Clone, Debug, Default)]
pub struct TextHook {
    active: bool,
    font_priority: bool,
    speakers: HashMap<String, String>,
    by_id: HashMap<String, String>,
    by_text: HashMap<String, String>,
    /// Tracks already-translated outputs (and trimmed/LF-normalized forms) so
    /// text passing through both VM interception and display rendering is never
    /// double-translated.
    translated_values: HashSet<String>,
}

impl TextHook {
    /// Strictly parses and validates an `RTXTTHK1` binary dictionary payload.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 28 || bytes.len() > MAX_TEXT_HOOK_BYTES {
            return Err(format!(
                "RTXTTHK1 payload size {} is out of bounds",
                bytes.len()
            ));
        }
        if &bytes[..8] != TEXT_HOOK_MAGIC {
            return Err("RTXTTHK1 has invalid magic".to_owned());
        }
        let version = u32::from_le_bytes(bytes[8..12].try_into().expect("4-byte version"));
        if version != TEXT_HOOK_VERSION {
            return Err(format!("RTXTTHK1 unsupported version {version}"));
        }
        let flags = u32::from_le_bytes(bytes[12..16].try_into().expect("4-byte flags"));
        let font_priority = (flags & TEXT_HOOK_FLAG_FONT_PRIORITY) != 0;

        let mut pos = 16usize;
        let speakers = read_section(bytes, &mut pos, "speakers")?;
        let by_id = read_section(bytes, &mut pos, "by_id")?;
        let by_text = read_section(bytes, &mut pos, "by_text")?;
        if pos != bytes.len() {
            return Err(format!(
                "RTXTTHK1 has {} trailing bytes",
                bytes.len() - pos
            ));
        }

        let mut translated_values = HashSet::new();
        for map in [&speakers, &by_id, &by_text] {
            for (key, value) in map {
                if !value.is_empty() && value != key {
                    record_translated_value(&mut translated_values, value);
                }
            }
        }
        let active = !speakers.is_empty() || !by_id.is_empty() || !by_text.is_empty();
        Ok(Self {
            active,
            font_priority,
            speakers,
            by_id,
            by_text,
            translated_values,
        })
    }

    /// Encodes a valid `RTXTTHK1` binary payload.
    pub fn encode(
        font_priority: bool,
        speakers: &[(&str, &str)],
        by_id: &[(&str, &str)],
        by_text: &[(&str, &str)],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(TEXT_HOOK_MAGIC);
        out.extend_from_slice(&TEXT_HOOK_VERSION.to_le_bytes());
        let flags = if font_priority {
            TEXT_HOOK_FLAG_FONT_PRIORITY
        } else {
            0
        };
        out.extend_from_slice(&flags.to_le_bytes());
        for section in [speakers, by_id, by_text] {
            out.extend_from_slice(&(section.len() as u32).to_le_bytes());
            for &(key, val) in section {
                out.extend_from_slice(&(key.len() as u32).to_le_bytes());
                out.extend_from_slice(key.as_bytes());
                out.extend_from_slice(&(val.len() as u32).to_le_bytes());
                out.extend_from_slice(val.as_bytes());
            }
        }
        out
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn font_priority(&self) -> bool {
        self.font_priority
    }

    pub fn is_already_translated(&self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        if self.translated_values.contains(text) {
            return true;
        }
        let trimmed = text.trim();
        !trimmed.is_empty() && trimmed != text && self.translated_values.contains(trimmed)
    }

    pub fn resolve_by_id(&self, id: &str) -> Option<&str> {
        if !self.active || id.is_empty() {
            return None;
        }
        self.by_id
            .get(id)
            .filter(|v| !v.is_empty())
            .map(String::as_str)
    }

    /// Looks up `id` directly, then scoped as `<file_path>\0<id>` (matching
    /// multi-file `compileRetromTextHook` output), checking both native `\` and
    /// `/` path separators.
    pub fn resolve_by_scoped_id(&self, file_path: &str, id: &str) -> Option<&str> {
        if !self.active || id.is_empty() {
            return None;
        }
        if let Some(hit) = self.resolve_by_id(id) {
            return Some(hit);
        }
        if !file_path.is_empty() {
            let scoped = format!("{file_path}\0{id}");
            if let Some(hit) = self.resolve_by_id(&scoped) {
                return Some(hit);
            }
            if file_path.contains('\\') {
                let slash_path = file_path.replace('\\', "/");
                let slash_id = id.replace('\\', "/");
                if let Some(hit) = self.resolve_by_id(&slash_id) {
                    return Some(hit);
                }
                let scoped_slash = format!("{slash_path}\0{slash_id}");
                if let Some(hit) = self.resolve_by_id(&scoped_slash) {
                    return Some(hit);
                }
            }
        }
        None
    }

    /// Resolves a speaker name (`speakers` prioritized over `by_text`),
    /// preserving outer whitespace and `【...】` wrappers.
    pub fn resolve_speaker(&self, name: &str) -> Option<String> {
        if !self.active || name.is_empty() || self.is_already_translated(name) {
            return None;
        }
        let resolved = self.resolve_whole_inner(name, true)?;
        finalize_translation(name, resolved)
    }

    /// Resolves a single block/line without splitting across newlines.
    pub fn resolve_text_whole(&self, text: &str) -> Option<String> {
        if !self.active || text.is_empty() || self.is_already_translated(text) {
            return None;
        }
        let resolved = self.resolve_whole_inner(text, false)?;
        finalize_translation(text, resolved)
    }

    /// Resolves arbitrary display text:
    /// 1. Exact / normalized / whitespace-preserved / `【speaker】` / inline
    ///    `【speaker】body` / outer style tag / ruby-stripped lookup.
    /// 2. Multi-line per-line fallback when `text` contains >= 2 non-empty lines,
    ///    preserving line endings (`\r\n` vs `\n`) and detecting speaker header lines.
    pub fn resolve_text(&self, text: &str) -> Option<String> {
        if !self.active || text.is_empty() || self.is_already_translated(text) {
            return None;
        }
        if let Some(mapped) = self.resolve_text_whole(text) {
            return Some(mapped);
        }
        self.resolve_multiline(text)
    }

    fn lookup_direct(&self, key: &str, speaker_first: bool) -> Option<&str> {
        if key.is_empty() || self.is_already_translated(key) {
            return None;
        }
        let found = if speaker_first {
            self.speakers.get(key).or_else(|| self.by_text.get(key))
        } else {
            self.by_text.get(key).or_else(|| self.speakers.get(key))
        }?;
        (!found.is_empty() && found != key).then_some(found.as_str())
    }

    fn lookup_with_newlines(&self, key: &str, speaker_first: bool) -> Option<&str> {
        if let Some(mapped) = self.lookup_direct(key, speaker_first) {
            return Some(mapped);
        }
        if key.contains('\r') {
            let normalized = key.replace("\r\n", "\n").replace('\r', "\n");
            if let Some(mapped) = self.lookup_direct(&normalized, speaker_first) {
                return Some(mapped);
            }
        }
        None
    }

    fn lookup_speaker_brackets(&self, candidate: &str) -> Option<String> {
        let inner = strip_speaker_brackets(candidate)?;
        if inner.is_empty() || self.is_already_translated(inner) {
            return None;
        }
        if let Some(mapped) = self.lookup_direct(inner, true) {
            return Some(format!("{SPEAKER_OPEN}{mapped}{SPEAKER_CLOSE}"));
        }
        let (lead, trimmed, trail) = split_outer_whitespace(inner);
        if !trimmed.is_empty()
            && trimmed != inner
            && let Some(mapped) = self.lookup_direct(trimmed, true)
        {
            return Some(format!(
                "{SPEAKER_OPEN}{lead}{mapped}{trail}{SPEAKER_CLOSE}"
            ));
        }
        None
    }

    fn resolve_whole_inner(&self, text: &str, speaker_first: bool) -> Option<String> {
        if text.is_empty() || self.is_already_translated(text) {
            return None;
        }
        // 1. Direct & newline-normalized exact lookup.
        if let Some(mapped) = self.lookup_with_newlines(text, speaker_first) {
            return Some(mapped.to_owned());
        }

        // 2. Outer whitespace preservation (including fullwidth U+3000 & newlines).
        let (lead_ws, trimmed, trail_ws) = split_outer_whitespace(text);
        if trimmed.is_empty() || self.is_already_translated(trimmed) {
            return None;
        }
        if trimmed != text
            && let Some(mapped) = self.lookup_with_newlines(trimmed, speaker_first)
        {
            return Some(format!("{lead_ws}{mapped}{trail_ws}"));
        }

        // 3. `【speaker】` wrapper.
        if let Some(mapped) = self.lookup_speaker_brackets(trimmed) {
            return Some(format!("{lead_ws}{mapped}{trail_ws}"));
        }

        // 4. Inline `【speaker】body` prefix split.
        if !speaker_first
            && let Some(mapped) = self.resolve_inline_speaker_prefix(trimmed)
        {
            return Some(format!("{lead_ws}{mapped}{trail_ws}"));
        }

        // 5. Balanced outer formatting tags (`<FONT ...>...</FONT>`, `<B>...</B>`, etc.).
        if let Some((open, inner, close)) = peel_outer_style_tag(trimmed)
            && let Some(mapped) = self.resolve_whole_inner(inner, speaker_first)
        {
            return Some(format!("{lead_ws}{open}{mapped}{close}{trail_ws}"));
        }

        // 6. Inline ruby fallback (`<RUBY ...>base</RUBY>`, `<R ...>base</R>`, `{base/ruby}`).
        if let Some(stripped) = strip_inline_ruby_tags(trimmed)
            && !self.is_already_translated(&stripped)
            && let Some(mapped) = self.lookup_with_newlines(&stripped, speaker_first)
        {
            return Some(format!("{lead_ws}{mapped}{trail_ws}"));
        }

        None
    }

    fn resolve_inline_speaker_prefix(&self, trimmed: &str) -> Option<String> {
        let after_open = trimmed.strip_prefix(SPEAKER_OPEN)?;
        let close_pos = after_open.find(SPEAKER_CLOSE)?;
        let speaker_raw = &after_open[..close_pos];
        let body_raw = &after_open[close_pos + SPEAKER_CLOSE.len_utf8()..];
        if speaker_raw.is_empty() || body_raw.is_empty() {
            return None;
        }
        let speaker_mapped = self.resolve_speaker(speaker_raw);
        let body_mapped = self.resolve_text_whole(body_raw);
        if speaker_mapped.is_none() && body_mapped.is_none() {
            return None;
        }
        let speaker = speaker_mapped.as_deref().unwrap_or(speaker_raw);
        let body = body_mapped.as_deref().unwrap_or(body_raw);
        Some(format!("{SPEAKER_OPEN}{speaker}{SPEAKER_CLOSE}{body}"))
    }

    fn resolve_multiline(&self, text: &str) -> Option<String> {
        if !text.contains('\n') && !text.contains('\r') {
            return None;
        }
        let line_sep = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let raw_lines: Vec<&str> = normalized.split('\n').collect();
        let non_empty_count = raw_lines.iter().filter(|l| !l.trim().is_empty()).count();
        if non_empty_count < 2 {
            return None;
        }

        let mut changed = false;
        let mut out_lines: Vec<String> = Vec::with_capacity(raw_lines.len());
        for (idx, line) in raw_lines.iter().enumerate() {
            let next_non_empty = raw_lines[idx + 1..]
                .iter()
                .copied()
                .find(|l| !l.trim().is_empty());
            let prefer_speaker = is_likely_speaker_header(line, next_non_empty);
            let mapped = if prefer_speaker {
                self.resolve_speaker(line)
                    .or_else(|| self.resolve_text_whole(line))
            } else {
                self.resolve_text_whole(line)
            };
            if let Some(m) = mapped {
                changed = true;
                out_lines.push(m);
            } else {
                out_lines.push((*line).to_owned());
            }
        }
        if !changed {
            return None;
        }
        finalize_translation(text, out_lines.join(line_sep))
    }
}

/// Returns `true` when `line` looks like a standalone speaker header immediately
/// preceding a quoted dialogue line (e.g. `十弥\n「ふぅ、いい天気だ」`).
pub(crate) fn is_likely_speaker_header(line: &str, next_non_empty: Option<&str>) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 32 {
        return false;
    }
    let starts_with_quote = trimmed.starts_with(['「', '『', '（', '(', '"']);
    if starts_with_quote {
        return false;
    }
    next_non_empty
        .map(str::trim_start)
        .is_some_and(|next| next.starts_with(['「', '『', '（', '(']))
}

fn finalize_translation(original: &str, candidate: String) -> Option<String> {
    (candidate != original).then_some(candidate)
}

fn record_translated_value(set: &mut HashSet<String>, value: &str) {
    set.insert(value.to_owned());
    let trimmed = value.trim();
    if !trimmed.is_empty() && trimmed != value {
        set.insert(trimmed.to_owned());
    }
    if value.contains('\r') {
        let norm = value.replace("\r\n", "\n").replace('\r', "\n");
        let norm_trimmed = norm.trim().to_owned();
        set.insert(norm);
        if !norm_trimmed.is_empty() {
            set.insert(norm_trimmed);
        }
    }
}

fn split_outer_whitespace(text: &str) -> (&str, &str, &str) {
    let trimmed_start = text.trim_start();
    let lead_len = text.len() - trimmed_start.len();
    let trimmed = trimmed_start.trim_end();
    let trail_start = lead_len + trimmed.len();
    (&text[..lead_len], trimmed, &text[trail_start..])
}

fn strip_speaker_brackets(text: &str) -> Option<&str> {
    text.strip_prefix(SPEAKER_OPEN)
        .and_then(|rest| rest.strip_suffix(SPEAKER_CLOSE))
}

fn classify_paired_style_tag(body: &str) -> Option<(&'static str, bool)> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix('/') {
        let name = rest.trim();
        return match name {
            "b" => Some(("b", true)),
            "i" => Some(("i", true)),
            "u" => Some(("u", true)),
            "s" => Some(("s", true)),
            "c" => Some(("c", true)),
            "color" => Some(("color", true)),
            "font" => Some(("font", true)),
            "size" => Some(("size", true)),
            "style" => Some(("style", true)),
            "align" => Some(("align", true)),
            "2x" => Some(("2x", true)),
            _ => None,
        };
    }
    let tag_name = lower
        .split(|c: char| c.is_ascii_whitespace() || c == '=')
        .next()
        .unwrap_or("");
    match tag_name {
        "b" if lower == "b" => Some(("b", false)),
        "i" if lower == "i" => Some(("i", false)),
        "u" if lower == "u" => Some(("u", false)),
        "s" if lower == "s" => Some(("s", false)),
        "2x" if lower == "2x" => Some(("2x", false)),
        "c" => Some(("c", false)),
        "color" => Some(("color", false)),
        "font" => Some(("font", false)),
        "size" => Some(("size", false)),
        "style" => Some(("style", false)),
        "align" => Some(("align", false)),
        _ => None,
    }
}

/// Peels a single balanced outer paired formatting tag such as `<FONT COLOR=#FF0000>...</FONT>`
/// or `<B>...</B>` while verifying nesting so `<B>a</B><B>b</B>` is never mis-peeled.
fn peel_outer_style_tag(s: &str) -> Option<(&str, &str, &str)> {
    if !s.starts_with('<') || !s.ends_with('>') {
        return None;
    }
    let open_end = s.find('>')?;
    if open_end <= 1 {
        return None;
    }
    let (tag, is_closing) = classify_paired_style_tag(&s[1..open_end])?;
    if is_closing {
        return None;
    }
    let close_len = tag.len() + 3; // "</" + tag + ">"
    if open_end + 1 + close_len > s.len() {
        return None;
    }
    let close_start = s.len() - close_len;
    let close_slice = &s[close_start..];
    if !close_slice.starts_with("</")
        || !close_slice.ends_with('>')
        || !close_slice[2..close_slice.len() - 1].eq_ignore_ascii_case(tag)
    {
        return None;
    }
    let inner = &s[open_end + 1..close_start];
    let mut depth = 1usize;
    let mut cursor = 0usize;
    while let Some(rel) = inner[cursor..].find('<') {
        let tag_start = cursor + rel;
        let Some(rel_end) = inner[tag_start + 1..].find('>') else {
            break;
        };
        let tag_end = tag_start + 1 + rel_end;
        let body = &inner[tag_start + 1..tag_end];
        if let Some((inner_tag, closing)) = classify_paired_style_tag(body)
            && inner_tag == tag
        {
            if closing {
                depth -= 1;
                if depth == 0 {
                    return None;
                }
            } else {
                depth += 1;
            }
        }
        cursor = tag_end + 1;
    }
    (depth == 1).then_some((&s[..=open_end], inner, close_slice))
}

/// Strips inline ruby annotations (`<RUBY ...>base</RUBY>`, `<R ...>base</R>`,
/// `{base/ruby}`) for fallback dictionary matching, aborting if control/event
/// tags (`<EVENT`, `<WAIT`, `<PG>`, `<PS>`, `{{LV:`) are present.
fn strip_inline_ruby_tags(s: &str) -> Option<String> {
    if s.contains("{{LV:") {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    let mut stripped_any = false;

    // Pass 1: `<RUBY ...>` / `</RUBY>` / `<R ...>` / `</R>`.
    if s.contains('<') {
        let mut cursor = 0usize;
        while let Some(rel) = s[cursor..].find('<') {
            let tag_start = cursor + rel;
            out.push_str(&s[cursor..tag_start]);
            let Some(rel_end) = s[tag_start + 1..].find('>') else {
                out.push_str(&s[tag_start..]);
                cursor = s.len();
                break;
            };
            let tag_end = tag_start + 1 + rel_end;
            let body = s[tag_start + 1..tag_end].trim();
            let lower = body.to_ascii_lowercase();
            if lower.starts_with("event")
                || lower.starts_with("wait")
                || lower == "pg"
                || lower == "ps"
                || lower == "clr"
            {
                return None;
            }
            let is_ruby = lower == "/ruby"
                || lower == "/r"
                || lower == "ruby"
                || lower.starts_with("ruby ")
                || lower.starts_with("ruby=")
                || (lower.starts_with('r')
                    && lower.len() > 1
                    && lower.as_bytes()[1].is_ascii_whitespace());
            if is_ruby {
                stripped_any = true;
            } else {
                out.push_str(&s[tag_start..=tag_end]);
            }
            cursor = tag_end + 1;
        }
        if cursor < s.len() {
            out.push_str(&s[cursor..]);
        }
    } else {
        out.push_str(s);
    }

    // Pass 2: `{base/ruby}` syntax -> `base`.
    if out.contains('{') && out.contains('/') && out.contains('}') {
        let src = out;
        out = String::with_capacity(src.len());
        let mut cursor = 0usize;
        while let Some(rel) = src[cursor..].find('{') {
            let start = cursor + rel;
            out.push_str(&src[cursor..start]);
            let Some(rel_end) = src[start + 1..].find('}') else {
                out.push_str(&src[start..]);
                cursor = src.len();
                break;
            };
            let end = start + 1 + rel_end;
            let body = &src[start + 1..end];
            if let Some((base, ruby)) = body.split_once('/')
                && !base.is_empty()
                && !ruby.is_empty()
                && !base.contains('{')
                && !ruby.contains('/')
            {
                out.push_str(base);
                stripped_any = true;
            } else {
                out.push_str(&src[start..=end]);
            }
            cursor = end + 1;
        }
        if cursor < src.len() {
            out.push_str(&src[cursor..]);
        }
    }

    stripped_any.then_some(out)
}

fn read_section(
    bytes: &[u8],
    pos: &mut usize,
    label: &str,
) -> Result<HashMap<String, String>, String> {
    if *pos + 4 > bytes.len() {
        return Err(format!("RTXTTHK1 truncated reading {label} count"));
    }
    let count =
        u32::from_le_bytes(bytes[*pos..*pos + 4].try_into().expect("4-byte count")) as usize;
    *pos += 4;
    if count > MAX_SECTION_ENTRIES {
        return Err(format!(
            "RTXTTHK1 {label} entry count {count} exceeds limit"
        ));
    }
    let max_possible = bytes.len().saturating_sub(*pos) / 8;
    if count > max_possible {
        return Err(format!("RTXTTHK1 truncated reading {label} entries"));
    }
    let mut map = HashMap::with_capacity(count);
    for index in 0..count {
        let key = read_utf8_string(bytes, pos, label, index)?;
        let value = read_utf8_string(bytes, pos, label, index)?;
        map.insert(key, value);
    }
    Ok(map)
}

fn read_utf8_string(
    bytes: &[u8],
    pos: &mut usize,
    label: &str,
    index: usize,
) -> Result<String, String> {
    if *pos + 4 > bytes.len() {
        return Err(format!(
            "RTXTTHK1 truncated reading {label}[{index}] length"
        ));
    }
    let len = u32::from_le_bytes(bytes[*pos..*pos + 4].try_into().expect("4-byte len")) as usize;
    *pos += 4;
    if len > MAX_STRING_BYTES {
        return Err(format!(
            "RTXTTHK1 {label}[{index}] exceeds string byte limit"
        ));
    }
    let end = pos
        .checked_add(len)
        .ok_or_else(|| format!("RTXTTHK1 offset overflow in {label}[{index}]"))?;
    if end > bytes.len() {
        return Err(format!(
            "RTXTTHK1 {label}[{index}] extends past payload end"
        ));
    }
    let text = std::str::from_utf8(&bytes[*pos..end])
        .map_err(|err| format!("RTXTTHK1 {label}[{index}] is invalid UTF-8: {err}"))?;
    *pos = end;
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_resolves_text_speakers_ids_and_incident_strings() {
        let payload = TextHook::encode(
            true,
            &[("十弥", "时弥"), ("共有", "角色译名")],
            &[
                ("00000001.lsb:line=40:command=40:field=Text", "按ID整块译文"),
                ("00000002.lsb\0entry_1", "多文件按ID译文"),
            ],
            &[
                ("共有", "正文译名"),
                ("そこは暗く、冷たく、静かだった。", "【Retrom实测】鲷鱼烧·邋遢·骤"),
                ("「ふぅ、いい天気だ」", "「呼，天气真好」"),
                ("一行目\n二行目", "第一行\n第二行"),
                ("漢字のテスト", "汉字测试"),
            ],
        );
        let hook = TextHook::parse(&payload).expect("valid RTXTTHK1");
        assert!(hook.is_active());
        assert!(hook.font_priority());

        // Scoped & direct by_id lookup.
        assert_eq!(
            hook.resolve_by_id("00000001.lsb:line=40:command=40:field=Text"),
            Some("按ID整块译文")
        );
        assert_eq!(
            hook.resolve_by_scoped_id("00000002.lsb", "entry_1"),
            Some("多文件按ID译文")
        );

        // Precedence: resolve_text prefers by_text; resolve_speaker prefers speakers.
        assert_eq!(hook.resolve_text("共有").as_deref(), Some("正文译名"));
        assert_eq!(hook.resolve_speaker("共有").as_deref(), Some("角色译名"));

        // Exact UTF-8 incident anomaly string + anti-double-translation.
        let translated = hook
            .resolve_text("そこは暗く、冷たく、静かだった。")
            .expect("incident string");
        assert_eq!(translated, "【Retrom实测】鲷鱼烧·邋遢·骤");
        assert_eq!(hook.resolve_text(&translated), None);

        // Outer whitespace & fullwidth U+3000 preservation.
        assert_eq!(
            hook.resolve_text("\u{3000}そこは暗く、冷たく、静かだった。\n\n")
                .as_deref(),
            Some("\u{3000}【Retrom实测】鲷鱼烧·邋遢·骤\n\n")
        );

        // 【speaker】 & 【speaker】body prefix splitting.
        assert_eq!(hook.resolve_text("【十弥】").as_deref(), Some("【时弥】"));
        assert_eq!(
            hook.resolve_text("【十弥】「ふぅ、いい天気だ」").as_deref(),
            Some("【时弥】「呼，天气真好」")
        );

        // Multi-line speaker header + quoted dialogue (LiveMaker style).
        assert_eq!(
            hook.resolve_text("共有\n「ふぅ、いい天気だ」").as_deref(),
            Some("角色译名\n「呼，天气真好」")
        );

        // CRLF normalization.
        assert_eq!(
            hook.resolve_text("一行目\r\n二行目").as_deref(),
            Some("第一行\n第二行")
        );

        // Balanced outer style tag preservation.
        assert_eq!(
            hook.resolve_text("<FONT COLOR=#FF0000><B>「ふぅ、いい天気だ」</B></FONT>")
                .as_deref(),
            Some("<FONT COLOR=#FF0000><B>「呼，天气真好」</B></FONT>")
        );
        // Must not mis-peel adjacent sibling tags.
        assert_eq!(
            hook.resolve_text("<B>「ふぅ、いい天気だ」</B><B>未訳</B>"),
            None
        );

        // Inline ruby stripping fallback (both <RUBY> and {base/ruby}).
        assert_eq!(
            hook.resolve_text("<RUBY text=\"かんじ\">漢字</RUBY>のテスト")
                .as_deref(),
            Some("汉字测试")
        );
        assert_eq!(
            hook.resolve_text("{漢字/かんじ}のテスト").as_deref(),
            Some("汉字测试")
        );
        // Must not strip when control tags are present.
        assert_eq!(
            hook.resolve_text("<EVENT VALUE=\"PAUSE\"><RUBY text=\"かんじ\">漢字</RUBY>のテスト"),
            None
        );
    }

    #[test]
    fn rejects_invalid_rtxtthk1_payloads() {
        assert!(TextHook::parse(b"BAD").is_err());

        let mut wrong_magic = TextHook::encode(false, &[], &[], &[]);
        wrong_magic[0] = b'X';
        assert!(TextHook::parse(&wrong_magic).is_err());

        let mut wrong_version = TextHook::encode(false, &[], &[], &[]);
        wrong_version[8..12].copy_from_slice(&2u32.to_le_bytes());
        assert!(TextHook::parse(&wrong_version).is_err());

        let mut trailing = TextHook::encode(false, &[], &[], &[]);
        trailing.push(0);
        assert!(TextHook::parse(&trailing).is_err());

        let mut forged_count = TextHook::encode(false, &[], &[], &[]);
        forged_count[16..20].copy_from_slice(&2_000_000u32.to_le_bytes());
        assert!(TextHook::parse(&forged_count).is_err());

        let mut bad_utf8 = TextHook::encode(false, &[], &[], &[("ab", "cd")]);
        let last = bad_utf8.len() - 1;
        bad_utf8[last] = 0xFF;
        assert!(TextHook::parse(&bad_utf8).is_err());

        // Empty valid table preserves font_priority flag while remaining inactive.
        let empty = TextHook::encode(true, &[], &[], &[]);
        let parsed = TextHook::parse(&empty).expect("valid empty table");
        assert!(!parsed.is_active());
        assert!(parsed.font_priority());
    }
}
