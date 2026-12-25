//! Bloques de texto enriquecido `TpWord` (port de pylivemaker `lsb/novel.py`).

use super::{LiveParser, ParseError, Reader, Result};
use crate::text_hook::{TextHook, is_likely_speaker_header};
use crate::util::cp932;

#[derive(Debug, Clone)]
pub struct Decorator {
    pub ruby: String,
    pub raw: [u32; 4],
}

#[derive(Debug, Clone)]
pub enum Glyph {
    Char {
        ch: String,
        decorator: i32,
        link: i32,
        speed: u32,
        condition: i32,
    },
    /// Cambio de alineación/div.
    Div {
        align: u8,
    },
    /// 0=línea 1=página 2=pausa 3=borrar
    Return {
        kind: u8,
    },
    Indent,
    Undent,
    Event {
        event: String,
    },
    Var {
        name: String,
        hist: bool,
    },
    Img {
        src: String,
        align: u8,
        condition: i32,
    },
    Unknown(u8),
}

pub mod brk {
    pub const LINE: u8 = 0;
    pub const PAGE: u8 = 1;
    pub const PAUSE: u8 = 2;
    pub const CLEAR: u8 = 3;
}

#[derive(Debug, Clone, Default)]
pub struct TpWord {
    pub version: u32,
    pub decorators: Vec<Decorator>,
    pub conditions: Vec<String>,
    pub links: Vec<String>,
    pub body: Vec<Glyph>,
}

impl TpWord {
    pub fn parse(d: &[u8]) -> Result<Self> {
        let mut r = Reader::new(d);
        if r.take(6)? != b"TpWord" {
            return Err(ParseError("missing TpWord signature".into()));
        }
        let vs = r.take(3)?;
        let v: u32 = std::str::from_utf8(vs)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| ParseError("bad TpWord version".into()))?;
        let mut tw = TpWord {
            version: v,
            ..Default::default()
        };
        let n = r.count()?;
        for _ in 0..n {
            let _count = r.u32()?;
            let a = r.u32()?;
            let b = r.u32()?;
            let c = r.u32()?;
            let _u5 = r.u8()?;
            let _u6 = r.u8()?;
            let u7 = if v < 100 { r.u8()? as u32 } else { r.u32()? };
            let _u8 = r.string()?;
            let ruby = r.string()?;
            if v >= 100 {
                r.u32()?;
                r.u32()?;
            }
            tw.decorators.push(Decorator {
                ruby,
                raw: [a, b, c, u7],
            });
        }
        if v >= 104 {
            let n = r.count()?;
            for _ in 0..n {
                r.u32()?;
                tw.conditions.push(r.string()?);
            }
        }
        if v >= 105 {
            let n = r.count()?;
            for _ in 0..n {
                r.u32()?;
                tw.links.push(r.string()?);
                r.string()?;
            }
        }
        let n = r.count()?;
        for _ in 0..n {
            tw.body.push(parse_glyph(&mut r, v)?);
        }
        Ok(tw)
    }

    /// Texto plano (solo para --show-text / pruebas).
    pub fn plain_text(&self) -> String {
        let mut s = String::new();
        for g in &self.body {
            match g {
                Glyph::Char { ch, .. } => s.push_str(ch),
                Glyph::Return { .. } => s.push('\n'),
                _ => {}
            }
        }
        s
    }

    pub fn translation_template(&self) -> String {
        let mut text = String::new();
        let mut token_index = 0;
        for glyph in &self.body {
            match glyph {
                Glyph::Char { ch, .. } => text.push_str(ch),
                Glyph::Return { .. } => text.push('\n'),
                glyph => {
                    text.push_str(&translation_token(glyph, token_index));
                    token_index += 1;
                }
            }
        }
        text
    }

    pub fn replace_translation_text(&mut self, translated: &str) -> bool {
        let mut tokens = std::collections::HashMap::new();
        let mut token_index = 0;
        for glyph in &self.body {
            if !matches!(glyph, Glyph::Char { .. } | Glyph::Return { .. }) {
                tokens.insert(translation_token(glyph, token_index), glyph.clone());
                token_index += 1;
            }
        }

        let style = self.body.iter().find_map(|glyph| match glyph {
            Glyph::Char {
                decorator,
                link,
                speed,
                condition,
                ..
            } => Some((*decorator, *link, *speed, *condition)),
            _ => None,
        });
        let mut seen = std::collections::HashSet::new();
        let mut breaks = self.body.iter().filter_map(|glyph| match glyph {
            Glyph::Return { kind } => Some(*kind),
            _ => None,
        });
        let mut body = Vec::new();
        let mut position = 0;
        while position < translated.len() {
            if translated[position..].starts_with("{{LV:") {
                let Some(end) = translated[position..].find("}}") else {
                    return false;
                };
                let end = position + end + 2;
                let token = &translated[position..end];
                let Some(glyph) = tokens.get(token) else {
                    return false;
                };
                if !seen.insert(token) {
                    return false;
                }
                body.push(glyph.clone());
                position = end;
                continue;
            }

            let Some(ch) = translated[position..].chars().next() else {
                break;
            };
            position += ch.len_utf8();
            if ch == '\r' {
                continue;
            }
            if ch == '\n' {
                body.push(Glyph::Return {
                    kind: breaks.next().unwrap_or(brk::LINE),
                });
            } else {
                let (decorator, link, speed, condition) = style.unwrap_or((0, -1, 0, -1));
                body.push(Glyph::Char {
                    ch: ch.to_string(),
                    decorator,
                    link,
                    speed,
                    condition,
                });
            }
        }

        if seen.len() != tokens.len() {
            return false;
        }
        self.body = body;
        true
    }

    /// Applies an external `RTXTTHK1` [`TextHook`] to this `TpWord` in-place while
    /// preserving all inline control events, page/pause breaks, runtime variables,
    /// inline images, alignment divs, conditions, links, speeds, and style decorators.
    ///
    /// Resolution cascade:
    /// 1. `by_id` match using `<script>:line=<line>:command=<pc>:field=Text` (direct or scoped).
    /// 2. Whole-block `translation_template()` lookup in `by_text`.
    /// 3. Structural segment-by-segment translation between hard barriers (`<PG>`, `<PS>`,
    ///    `<CLR>`, `Event`, `Div`, `Img`, `Indent`, `Undent`, condition changes), supporting
    ///    variable-interpolated templates (`{{LV:VAR:n}}`, `{var}`, `%s`), multi-line speaker
    ///    + dialogue blocks, and inline style spans.
    pub fn apply_text_hook(
        &mut self,
        hook: &TextHook,
        script_name: &str,
        line_no: u32,
        cmd_index: usize,
    ) -> bool {
        if !hook.is_active() || self.body.is_empty() {
            return false;
        }

        // 1. Exact ID match (`script.lsb:line=N:command=M:field=Text`).
        let translation_id = format!("{script_name}:line={line_no}:command={cmd_index}:field=Text");
        if let Some(translated) = hook
            .resolve_by_scoped_id(script_name, &translation_id)
            .map(str::to_owned)
        {
            if self.replace_translation_text(&translated)
                || self.replace_plain_text(&translated)
            {
                return true;
            }
        }

        // 2. Whole-TpWord template match (`by_text`).
        let template = self.translation_template();
        if let Some(translated) = hook.resolve_text_whole(&template)
            && self.replace_translation_text(&translated)
        {
            return true;
        }

        // 3. Structural segment-by-segment translation preserving all barriers.
        let orig_body = std::mem::take(&mut self.body);
        let mut new_body: Vec<Glyph> = Vec::with_capacity(orig_body.len());
        let mut changed = false;

        // Track global non-char/non-return token indices matching `translation_template()`.
        let mut token_index = 0usize;
        let mut idx = 0usize;
        while idx < orig_body.len() {
            if is_hard_barrier(&orig_body[idx]) {
                if !matches!(orig_body[idx], Glyph::Return { .. }) {
                    token_index += 1;
                }
                new_body.push(orig_body[idx].clone());
                idx += 1;
                continue;
            }

            // Gather a contiguous segment of Char / Return(LINE) / Var, tracking
            // each glyph's global token index (used only for Glyph::Var).
            let seg_start = idx;
            let mut seg_var_tokens: Vec<(usize, usize)> = Vec::new(); // (offset_in_seg, global_token_idx)
            while idx < orig_body.len() && !is_hard_barrier(&orig_body[idx]) {
                if matches!(orig_body[idx], Glyph::Var { .. }) {
                    seg_var_tokens.push((idx - seg_start, token_index));
                    token_index += 1;
                }
                idx += 1;
            }
            let seg = &orig_body[seg_start..idx];

            // Sub-split on `Glyph::Char.condition` boundaries so history-only and
            // live-only text streams never merge.
            let mut sub_start = 0usize;
            while sub_start < seg.len() {
                let active_cond = seg[sub_start..].iter().find_map(|g| match g {
                    Glyph::Char { condition, .. } => Some(*condition),
                    _ => None,
                });
                let mut sub_end = sub_start;
                while sub_end < seg.len() {
                    if let Glyph::Char { condition, .. } = seg[sub_end]
                        && active_cond.is_some_and(|c| c != condition)
                    {
                        break;
                    }
                    sub_end += 1;
                }
                let sub = &seg[sub_start..sub_end];
                let sub_vars: Vec<(usize, usize)> = seg_var_tokens
                    .iter()
                    .filter(|&&(off, _)| off >= sub_start && off < sub_end)
                    .map(|&(off, tok)| (off - sub_start, tok))
                    .collect();
                if self.translate_segment(hook, sub, &sub_vars, &mut new_body) {
                    changed = true;
                }
                sub_start = sub_end;
            }
        }

        self.body = new_body;
        changed
    }

    fn decorator_without_ruby(&mut self, decorator_idx: i32) -> i32 {
        if decorator_idx < 0 {
            return decorator_idx;
        }
        let Some(orig) = self.decorators.get(decorator_idx as usize) else {
            return decorator_idx;
        };
        if orig.ruby.is_empty() {
            return decorator_idx;
        }
        let raw = orig.raw;
        if let Some(pos) = self
            .decorators
            .iter()
            .position(|d| d.ruby.is_empty() && d.raw == raw)
        {
            return pos as i32;
        }
        let new_idx = self.decorators.len() as i32;
        self.decorators.push(Decorator {
            ruby: String::new(),
            raw,
        });
        new_idx
    }

    fn segment_style(&mut self, glyphs: &[Glyph], strip_ruby: bool) -> (i32, i32, u32, i32) {
        let style = glyphs
            .iter()
            .find_map(|g| match g {
                Glyph::Char {
                    decorator,
                    link,
                    speed,
                    condition,
                    ..
                } => Some((*decorator, *link, *speed, *condition)),
                _ => None,
            })
            .unwrap_or((0, -1, 0, -1));
        if strip_ruby {
            let dec = self.decorator_without_ruby(style.0);
            (dec, style.1, style.2, style.3)
        } else {
            style
        }
    }

    fn translate_segment(
        &mut self,
        hook: &TextHook,
        seg: &[Glyph],
        var_tokens: &[(usize, usize)],
        out: &mut Vec<Glyph>,
    ) -> bool {
        if seg.is_empty() {
            return false;
        }
        if !var_tokens.is_empty() {
            if self.translate_var_segment(hook, seg, var_tokens, out) {
                return true;
            }
            // Fallback: treat each Glyph::Var as a barrier and translate surrounding text runs.
            let mut changed = false;
            let mut cursor = 0usize;
            for &(var_off, _) in var_tokens {
                if var_off > cursor && self.translate_pure_segment(hook, &seg[cursor..var_off], out)
                {
                    changed = true;
                }
                out.push(seg[var_off].clone());
                cursor = var_off + 1;
            }
            if cursor < seg.len() && self.translate_pure_segment(hook, &seg[cursor..], out) {
                changed = true;
            }
            return changed;
        }
        self.translate_pure_segment(hook, seg, out)
    }

    fn translate_var_segment(
        &mut self,
        hook: &TextHook,
        seg: &[Glyph],
        var_tokens: &[(usize, usize)],
        out: &mut Vec<Glyph>,
    ) -> bool {
        let vars: Vec<(usize, usize, &str)> = var_tokens
            .iter()
            .filter_map(|&(off, gtok)| match &seg[off] {
                Glyph::Var { name, .. } => Some((off, gtok, name.as_str())),
                _ => None,
            })
            .collect();
        if vars.len() != var_tokens.len() || vars.is_empty() {
            return false;
        }

        // Build candidate placeholder representations for every Glyph::Var in the segment:
        // 1. Global token `{{LV:VAR:<gtok>}}` (matches `TpWord::translation_template()`).
        // 2. Local token `{{LV:VAR:<local>}}` (0-based within this segment).
        // 3. Named brace `{<var_name>}` (when all var names are non-empty and unique).
        // 4. Sequential `%s` placeholders.
        let mut candidate_sets: Vec<(Vec<String>, bool)> = Vec::new();
        let global_ph: Vec<String> = vars
            .iter()
            .map(|&(_, gtok, _)| format!("{{{{LV:VAR:{gtok}}}}}"))
            .collect();
        let local_ph: Vec<String> = (0..vars.len())
            .map(|i| format!("{{{{LV:VAR:{i}}}}}"))
            .collect();
        candidate_sets.push((global_ph.clone(), false));
        if local_ph != global_ph {
            candidate_sets.push((local_ph, false));
        }
        let unique_names: std::collections::HashSet<&str> =
            vars.iter().map(|&(_, _, n)| n).collect();
        if unique_names.len() == vars.len() && unique_names.iter().all(|n| !n.is_empty()) {
            let named_ph: Vec<String> = vars.iter().map(|&(_, _, n)| format!("{{{n}}}")).collect();
            candidate_sets.push((named_ph, false));
        }
        candidate_sets.push((vec!["%s".to_string(); vars.len()], true));

        for (placeholders, sequential) in candidate_sets {
            let mut tpl = String::new();
            let mut var_idx = 0usize;
            for g in seg {
                match g {
                    Glyph::Char { ch, .. } => tpl.push_str(ch),
                    Glyph::Return { kind: brk::LINE } => tpl.push('\n'),
                    Glyph::Var { .. } => {
                        tpl.push_str(&placeholders[var_idx]);
                        var_idx += 1;
                    }
                    _ => {}
                }
            }
            let Some(translated) = hook.resolve_text_whole(&tpl) else {
                continue;
            };
            let style = self.segment_style(seg, true);
            if let Some(rebuilt) =
                rebuild_var_segment(&translated, seg, &vars, &placeholders, sequential, style)
            {
                out.extend(rebuilt);
                return true;
            }
        }
        false
    }

    fn translate_pure_segment(
        &mut self,
        hook: &TextHook,
        seg: &[Glyph],
        out: &mut Vec<Glyph>,
    ) -> bool {
        if seg.is_empty() {
            return false;
        }
        let has_chars = seg.iter().any(|g| matches!(g, Glyph::Char { .. }));
        if !has_chars {
            out.extend_from_slice(seg);
            return false;
        }

        let seg_text = pure_segment_text(seg);
        // 1. Whole-segment lookup (matches multi-line blocks and single lines verbatim).
        if let Some(translated) = hook.resolve_text_whole(&seg_text) {
            let style = self.segment_style(seg, true);
            push_translated_chars(&translated, style, out);
            return true;
        }

        // 2. If segment contains `\n` (`brk::LINE`), translate line-by-line preserving
        //    each line's own style and detecting speaker header lines.
        let has_line_break = seg
            .iter()
            .any(|g| matches!(g, Glyph::Return { kind: brk::LINE }));
        if has_line_break {
            let lines: Vec<&[Glyph]> = seg
                .split(|g| matches!(g, Glyph::Return { kind: brk::LINE }))
                .collect();
            let line_texts: Vec<String> = lines.iter().map(|l| pure_segment_text(l)).collect();
            let mut changed = false;
            for (li, line_glyphs) in lines.iter().enumerate() {
                if li > 0 {
                    out.push(Glyph::Return { kind: brk::LINE });
                }
                let next_non_empty = line_texts[li + 1..]
                    .iter()
                    .map(String::as_str)
                    .find(|t| !t.trim().is_empty());
                let prefer_speaker = is_likely_speaker_header(&line_texts[li], next_non_empty);
                if self.translate_single_line(
                    hook,
                    line_glyphs,
                    &line_texts[li],
                    prefer_speaker,
                    out,
                ) {
                    changed = true;
                }
            }
            return changed;
        }

        // 3. Single line without `\n`: try style-span fallback if multiple styles exist.
        self.translate_style_spans(hook, seg, out)
    }

    fn translate_single_line(
        &mut self,
        hook: &TextHook,
        line_glyphs: &[Glyph],
        line_text: &str,
        prefer_speaker: bool,
        out: &mut Vec<Glyph>,
    ) -> bool {
        if line_glyphs.is_empty() {
            return false;
        }
        let mapped = if prefer_speaker {
            hook.resolve_speaker(line_text)
                .or_else(|| hook.resolve_text_whole(line_text))
        } else {
            hook.resolve_text_whole(line_text)
        };
        if let Some(translated) = mapped {
            let style = self.segment_style(line_glyphs, true);
            push_translated_chars(&translated, style, out);
            return true;
        }
        self.translate_style_spans(hook, line_glyphs, out)
    }

    fn translate_style_spans(
        &mut self,
        hook: &TextHook,
        glyphs: &[Glyph],
        out: &mut Vec<Glyph>,
    ) -> bool {
        let mut span_count = 0usize;
        let mut prev_style: Option<(i32, i32, u32, i32)> = None;
        for g in glyphs {
            if let Glyph::Char {
                decorator,
                link,
                speed,
                condition,
                ..
            } = g
            {
                let cur = (*decorator, *link, *speed, *condition);
                if prev_style != Some(cur) {
                    span_count += 1;
                    prev_style = Some(cur);
                }
            }
        }
        if span_count <= 1 {
            out.extend_from_slice(glyphs);
            return false;
        }

        let mut changed = false;
        let mut idx = 0usize;
        while idx < glyphs.len() {
            let Glyph::Char {
                decorator,
                link,
                speed,
                condition,
                ..
            } = glyphs[idx]
            else {
                out.push(glyphs[idx].clone());
                idx += 1;
                continue;
            };
            let span_style = (decorator, link, speed, condition);
            let start = idx;
            while idx < glyphs.len() {
                if let Glyph::Char {
                    decorator: d,
                    link: l,
                    speed: s,
                    condition: c,
                    ..
                } = glyphs[idx]
                    && (d, l, s, c) == span_style
                {
                    idx += 1;
                } else {
                    break;
                }
            }
            let span = &glyphs[start..idx];
            let text = pure_segment_text(span);
            if let Some(translated) = hook.resolve_text_whole(&text) {
                let dec = self.decorator_without_ruby(decorator);
                push_translated_chars(&translated, (dec, link, speed, condition), out);
                changed = true;
            } else {
                out.extend_from_slice(span);
            }
        }
        changed
    }

    pub fn replace_plain_text(&mut self, translated: &str) -> bool {
        if self.body.is_empty()
            || self
                .body
                .iter()
                .any(|glyph| !matches!(glyph, Glyph::Char { .. } | Glyph::Return { .. }))
        {
            return false;
        }
        let Some((decorator, link, speed, condition)) =
            self.body.iter().find_map(|glyph| match glyph {
                Glyph::Char {
                    decorator,
                    link,
                    speed,
                    condition,
                    ..
                } => Some((*decorator, *link, *speed, *condition)),
                _ => None,
            })
        else {
            return false;
        };
        let mut breaks = self.body.iter().filter_map(|glyph| match glyph {
            Glyph::Return { kind } => Some(*kind),
            _ => None,
        });
        let mut body = Vec::new();
        for ch in translated.chars() {
            if ch == '\n' {
                body.push(Glyph::Return {
                    kind: breaks.next().unwrap_or(brk::LINE),
                });
            } else {
                body.push(Glyph::Char {
                    ch: ch.to_string(),
                    decorator,
                    link,
                    speed,
                    condition,
                });
            }
        }
        body.extend(breaks.map(|kind| Glyph::Return { kind }));
        self.body = body;
        true
    }

    pub fn char_count(&self) -> usize {
        self.body
            .iter()
            .filter(|g| matches!(g, Glyph::Char { .. }))
            .count()
    }

    pub fn images(&self) -> impl Iterator<Item = &str> {
        self.body.iter().filter_map(|g| match g {
            Glyph::Img { src, .. } => Some(src.as_str()),
            _ => None,
        })
    }
}

fn is_hard_barrier(glyph: &Glyph) -> bool {
    !matches!(
        glyph,
        Glyph::Char { .. } | Glyph::Return { kind: brk::LINE } | Glyph::Var { .. }
    )
}

fn pure_segment_text(glyphs: &[Glyph]) -> String {
    let mut s = String::new();
    for g in glyphs {
        match g {
            Glyph::Char { ch, .. } => s.push_str(ch),
            Glyph::Return { kind: brk::LINE } => s.push('\n'),
            _ => {}
        }
    }
    s
}

fn push_translated_chars(translated: &str, style: (i32, i32, u32, i32), out: &mut Vec<Glyph>) {
    let (decorator, link, speed, condition) = style;
    for ch in translated.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            out.push(Glyph::Return { kind: brk::LINE });
        } else {
            out.push(Glyph::Char {
                ch: ch.to_string(),
                decorator,
                link,
                speed,
                condition,
            });
        }
    }
}

fn rebuild_var_segment(
    translated: &str,
    seg: &[Glyph],
    vars: &[(usize, usize, &str)],
    placeholders: &[String],
    sequential: bool,
    style: (i32, i32, u32, i32),
) -> Option<Vec<Glyph>> {
    let mut out = Vec::new();
    if sequential {
        let mut cursor = 0usize;
        let mut next_var = 0usize;
        while let Some(rel) = translated[cursor..].find("%s") {
            let pos = cursor + rel;
            if next_var >= vars.len() {
                return None;
            }
            push_translated_chars(&translated[cursor..pos], style, &mut out);
            out.push(seg[vars[next_var].0].clone());
            next_var += 1;
            cursor = pos + 2;
        }
        if next_var != vars.len() {
            return None;
        }
        push_translated_chars(&translated[cursor..], style, &mut out);
        return Some(out);
    }

    // Distinct placeholders (`{{LV:VAR:n}}` or `{var_name}`): allow reordering while
    // strictly requiring every variable placeholder to appear exactly once.
    let mut seen = vec![false; vars.len()];
    let mut cursor = 0usize;
    while cursor < translated.len() {
        let mut matched: Option<(usize, usize)> = None;
        for (i, ph) in placeholders.iter().enumerate() {
            if !ph.is_empty() && translated[cursor..].starts_with(ph.as_str()) {
                matched = Some((i, ph.len()));
                break;
            }
        }
        if let Some((var_i, ph_len)) = matched {
            if seen[var_i] {
                return None;
            }
            seen[var_i] = true;
            out.push(seg[vars[var_i].0].clone());
            cursor += ph_len;
            continue;
        }
        let ch = translated[cursor..].chars().next()?;
        cursor += ch.len_utf8();
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            out.push(Glyph::Return { kind: brk::LINE });
        } else {
            out.push(Glyph::Char {
                ch: ch.to_string(),
                decorator: style.0,
                link: style.1,
                speed: style.2,
                condition: style.3,
            });
        }
    }
    seen.iter().all(|&s| s).then_some(out)
}

fn translation_token(glyph: &Glyph, index: usize) -> String {
    let kind = match glyph {
        Glyph::Div { .. } => "DIV",
        Glyph::Indent => "INDENT",
        Glyph::Undent => "UNDENT",
        Glyph::Event { .. } => "EVENT",
        Glyph::Var { .. } => "VAR",
        Glyph::Img { .. } => "IMG",
        Glyph::Unknown(_) => "UNKNOWN",
        Glyph::Char { .. } | Glyph::Return { .. } => unreachable!(),
    };
    format!("{{{{LV:{kind}:{index}}}}}")
}

fn parse_glyph(r: &mut Reader, v: u32) -> Result<Glyph> {
    let t = r.u8()?;
    if !matches!(t, 1..=7 | 9 | 10) {
        // pylivemaker: Select(..., Byte) consume solo el byte de tipo
        return Ok(Glyph::Unknown(t));
    }
    let condition = if v >= 104 { r.i32()? } else { -1 };
    let real = |r: &mut Reader| -> Result<(i32, u32)> {
        let link = if v < 105 {
            r.string()?;
            -1
        } else {
            r.i32()?
        };
        Ok((link, r.u32()?))
    };
    Ok(match t {
        1 => {
            let (link, speed) = real(r)?;
            let raw = r.u16()?;
            let ch = if raw >> 8 == 0 {
                cp932(&[raw as u8])
            } else {
                cp932(&[(raw >> 8) as u8, raw as u8])
            };
            let decorator = r.i32()?;
            Glyph::Char {
                ch,
                decorator,
                link,
                speed,
                condition,
            }
        }
        2 => {
            let align = r.u8()?;
            if v >= 105 {
                r.i32()?;
                r.i32()?;
                r.u8()?;
            }
            Glyph::Div { align }
        }
        3 => Glyph::Return { kind: r.u8()? },
        4 => Glyph::Indent,
        5 => Glyph::Undent,
        6 => Glyph::Event { event: r.string()? },
        7 | 10 => {
            r.i32()?;
            if v > 100 {
                r.u32()?;
            }
            if v > 100 && v < 105 {
                r.string()?;
            }
            if v >= 105 {
                r.i32()?;
            }
            let name = if v < 102 {
                LiveParser::parse(r)?.render(false)
            } else {
                r.string()?
            };
            Glyph::Var {
                name,
                hist: t == 10,
            }
        }
        9 => {
            real(r)?;
            let src = r.string()?;
            let align = r.u8()?;
            if v >= 103 {
                r.string()?;
            }
            if v >= 105 {
                for _ in 0..4 {
                    r.i32()?;
                }
                r.string()?;
            }
            Glyph::Img {
                src,
                align,
                condition,
            }
        }
        _ => unreachable!(),
    })
}

#[cfg(test)]
mod tests {
    use super::{Glyph, TpWord, brk};

    #[test]
    fn replaces_static_text_and_preserves_non_text_markup() {
        let mut text = TpWord {
            body: vec![
                Glyph::Char {
                    ch: "A".into(),
                    decorator: 2,
                    link: -1,
                    speed: 30,
                    condition: -1,
                },
                Glyph::Return { kind: brk::LINE },
                Glyph::Char {
                    ch: "B".into(),
                    decorator: 2,
                    link: -1,
                    speed: 30,
                    condition: -1,
                },
            ],
            ..TpWord::default()
        };

        assert!(text.replace_plain_text("Hola\nmundo"));
        assert_eq!(text.plain_text(), "Hola\nmundo");
        assert!(matches!(
            text.body.first(),
            Some(Glyph::Char {
                decorator: 2,
                speed: 30,
                ..
            })
        ));
    }

    #[test]
    fn does_not_replace_text_containing_runtime_variables() {
        let mut text = TpWord {
            body: vec![
                Glyph::Char {
                    ch: "A".into(),
                    decorator: 0,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Var {
                    name: "player".into(),
                    hist: false,
                },
            ],
            ..TpWord::default()
        };

        assert!(!text.replace_plain_text("translated"));
        assert_eq!(text.plain_text(), "A");
    }

    #[test]
    fn translation_template_preserves_runtime_variables_and_events() {
        let mut text = TpWord {
            body: vec![
                Glyph::Char {
                    ch: "A".into(),
                    decorator: 0,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Var {
                    name: "player".into(),
                    hist: false,
                },
                Glyph::Char {
                    ch: "B".into(),
                    decorator: 0,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Event {
                    event: "notify".into(),
                },
            ],
            ..TpWord::default()
        };
        let template = text.translation_template();
        assert_eq!(template, "A{{LV:VAR:0}}B{{LV:EVENT:1}}");
        assert!(text.replace_translation_text("Hola {{LV:VAR:0}}{{LV:EVENT:1}}"));
        assert_eq!(text.plain_text(), "Hola ");
        assert!(matches!(text.body[5], Glyph::Var { ref name, .. } if name == "player"));
        assert!(matches!(text.body[6], Glyph::Event { ref event } if event == "notify"));
    }

    #[test]
    fn rejects_translations_with_missing_or_unknown_runtime_tokens() {
        let mut text = TpWord {
            body: vec![Glyph::Var {
                name: "player".into(),
                hist: false,
            }],
            ..TpWord::default()
        };
        assert!(!text.replace_translation_text("Hola"));
        assert!(!text.replace_translation_text("Hola {{LV:VAR:9}}"));
        assert!(matches!(text.body[0], Glyph::Var { .. }));
    }

    #[test]
    fn apply_text_hook_translates_multipage_tpword_and_preserves_events_vars_and_styles() {
        use super::Decorator;
        use crate::text_hook::TextHook;

        let make_chars = |s: &str, decorator: i32| -> Vec<Glyph> {
            s.chars()
                .map(|c| Glyph::Char {
                    ch: c.to_string(),
                    decorator,
                    link: -1,
                    speed: 20,
                    condition: 0,
                })
                .collect()
        };

        // Multi-page LiveMaker TpWord combining:
        // - Leading MESON/PLAYSND events + history IMG
        // - Page 1: speaker line + quoted dialogue + <PG>
        // - Page 2: runtime variable interpolation (`お疲れ様です。{プレイヤー名}様。`) + <PS>
        // - Page 3: ruby-decorated line whose old JP furigana is cleared while color/style raw stays intact
        let mut body = vec![
            Glyph::Event {
                event: "\x01MESON\r\n1".into(),
            },
            Glyph::Div { align: 0 },
            Glyph::Img {
                src: "voice.gal".into(),
                align: 0,
                condition: 1,
            },
        ];
        body.extend(make_chars("十弥", 0));
        body.push(Glyph::Return { kind: brk::LINE });
        body.extend(make_chars("「ふぅ、いい天気だ」", 0));
        body.push(Glyph::Return { kind: brk::PAGE });
        body.extend(make_chars("お疲れ様です。", 0));
        body.push(Glyph::Var {
            name: "プレイヤー名".into(),
            hist: false,
        });
        body.extend(make_chars("様。", 0));
        body.push(Glyph::Return { kind: brk::PAUSE });
        body.extend(make_chars("漢字のテスト", 1));
        body.push(Glyph::Event {
            event: "MESEND".into(),
        });

        let mut tw = TpWord {
            version: 105,
            decorators: vec![
                Decorator {
                    ruby: String::new(),
                    raw: [0x00FF_FFFF, 0, 0, 0],
                },
                Decorator {
                    ruby: "かんじ".into(),
                    raw: [0x0000_00FF, 0, 1, 0],
                },
            ],
            conditions: vec![String::new(), "履歴用メッセージボックス".into()],
            links: Vec::new(),
            body,
        };

        let payload = TextHook::encode(
            true,
            &[("十弥", "时弥")],
            &[],
            &[
                ("「ふぅ、いい天気だ」", "【Retrom实测】鲷鱼烧·邋遢·骤"),
                ("お疲れ様です。{プレイヤー名}様。", "辛苦了，{プレイヤー名}大人。"),
                ("漢字のテスト", "汉字测试"),
            ],
        );
        let hook = TextHook::parse(&payload).unwrap();

        assert!(tw.apply_text_hook(&hook, "00000001.lsb", 40, 40));

        // Events, Div, Img, Return(PAGE/PAUSE), and Var MUST all survive intact.
        assert!(matches!(
            &tw.body[0],
            Glyph::Event { event } if event == "\x01MESON\r\n1"
        ));
        assert!(matches!(&tw.body[1], Glyph::Div { align: 0 }));
        assert!(matches!(
            &tw.body[2],
            Glyph::Img { src, condition: 1, .. } if src == "voice.gal"
        ));
        assert!(tw.body.iter().any(|g| matches!(g, Glyph::Return { kind: brk::PAGE })));
        assert!(tw.body.iter().any(|g| matches!(g, Glyph::Return { kind: brk::PAUSE })));
        assert!(tw.body.iter().any(|g| matches!(
            g,
            Glyph::Var { name, .. } if name == "プレイヤー名"
        )));
        assert!(matches!(
            tw.body.last(),
            Some(Glyph::Event { event }) if event == "MESEND"
        ));

        let plain = tw.plain_text();
        assert_eq!(
            plain,
            "时弥\n【Retrom实测】鲷鱼烧·邋遢·骤\n辛苦了，大人。\n汉字测试"
        );

        // The ruby-decorated span's color/bold raw is preserved on a ruby-stripped decorator.
        let hanzi_dec = tw
            .body
            .iter()
            .rev()
            .find_map(|g| match g {
                Glyph::Char { ch, decorator, .. } if ch == "汉" => Some(*decorator),
                _ => None,
            })
            .expect("translated char");
        let dec = &tw.decorators[hanzi_dec as usize];
        assert!(dec.ruby.is_empty(), "stale JP ruby must be stripped");
        assert_eq!(dec.raw, [0x0000_00FF, 0, 1, 0], "color and bold raw must be preserved");
    }

    #[test]
    fn apply_text_hook_supports_by_id_lv_var_tokens_style_spans_and_conditions() {
        use crate::text_hook::TextHook;

        // 1. Scoped by_id match with {{LV:VAR:0}} placeholder.
        let mut tw_id = TpWord {
            body: vec![
                Glyph::Char {
                    ch: "名".into(),
                    decorator: 0,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Var {
                    name: "player".into(),
                    hist: false,
                },
            ],
            ..TpWord::default()
        };
        let hook_id = TextHook::parse(&TextHook::encode(
            true,
            &[],
            &[(
                "scene.lsb\0scene.lsb:line=7:command=2:field=Text",
                "你好，{{LV:VAR:0}}！",
            )],
            &[],
        ))
        .unwrap();
        assert!(tw_id.apply_text_hook(&hook_id, "scene.lsb", 7, 2));
        assert_eq!(tw_id.plain_text(), "你好，！");
        assert!(matches!(
            tw_id.body[3],
            Glyph::Var { ref name, .. } if name == "player"
        ));

        // 2. Inline style-span translation inside a mixed-decorator line & condition isolation.
        let mut tw_spans = TpWord {
            body: vec![
                Glyph::Char {
                    ch: "前".into(),
                    decorator: 0,
                    link: -1,
                    speed: 0,
                    condition: 0,
                },
                Glyph::Char {
                    ch: "赤".into(),
                    decorator: 1,
                    link: -1,
                    speed: 0,
                    condition: 0,
                },
                Glyph::Char {
                    ch: "歴".into(),
                    decorator: 0,
                    link: -1,
                    speed: 0,
                    condition: 1,
                },
            ],
            conditions: vec![String::new(), "履歴用メッセージボックス".into()],
            ..TpWord::default()
        };
        let hook_spans = TextHook::parse(&TextHook::encode(
            true,
            &[],
            &[],
            &[("赤", "红"), ("歴", "史")],
        ))
        .unwrap();
        assert!(tw_spans.apply_text_hook(&hook_spans, "scene.lsb", 1, 0));
        assert_eq!(tw_spans.plain_text(), "前红史");
        assert!(matches!(
            &tw_spans.body[1],
            Glyph::Char { ch, decorator: 1, condition: 0, .. } if ch == "红"
        ));
        assert!(matches!(
            &tw_spans.body[2],
            Glyph::Char { ch, decorator: 0, condition: 1, .. } if ch == "史"
        ));
    }
}
