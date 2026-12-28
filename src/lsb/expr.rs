//! Evaluador de expresiones `TLiveParser` y tipo de valor dinámico.

use super::names::Func;
use super::{LiveParser, Param, op};
use crate::util::{cp932, to_cp932};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Value {
    #[default]
    Empty,
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Array(Vec<Value>),
}

/// Parse a LiveMaker/Delphi integer string (decimal or `$`-prefixed hexadecimal, e.g. `"$FF80FF"`).
pub fn parse_lm_int(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('$') {
        i64::from_str_radix(hex, 16).ok()
    } else if let Some(hex) = s.strip_prefix("-$") {
        i64::from_str_radix(hex, 16).ok().map(|v| -v)
    } else {
        s.parse::<i64>().ok()
    }
}

impl Value {
    pub fn truthy(&self) -> bool {
        match self {
            Value::Empty => false,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Bool(b) => *b,
            Value::Str(s) => !s.is_empty() && s != "0",
            Value::Array(a) => !a.is_empty(),
        }
    }
    pub fn as_int(&self) -> i64 {
        match self {
            Value::Int(i) => *i,
            Value::Float(f) => *f as i64,
            Value::Bool(b) => *b as i64,
            Value::Str(s) => parse_lm_int(s).unwrap_or(0),
            _ => 0,
        }
    }
    pub fn as_f64(&self) -> f64 {
        match self {
            Value::Int(i) => *i as f64,
            Value::Float(f) => *f,
            Value::Bool(b) => *b as i64 as f64,
            Value::Str(s) => s
                .trim()
                .parse::<f64>()
                .ok()
                .or_else(|| parse_lm_int(s).map(|v| v as f64))
                .unwrap_or(0.0),
            _ => 0.0,
        }
    }
    pub fn as_str(&self) -> String {
        match self {
            Value::Empty => String::new(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => f.to_string(),
            Value::Bool(b) => {
                if *b {
                    "1".into()
                } else {
                    "0".into()
                }
            }
            Value::Str(s) => s.clone(),
            Value::Array(a) => a
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join("\r\n"),
        }
    }
    pub fn from_param(p: &Param) -> Value {
        match p {
            Param::Int(i) => Value::Int(*i as i64),
            Param::Float(f) => Value::Float(*f),
            Param::Flag(b) => Value::Bool(*b),
            Param::Str(s) => Value::Str(s.clone()),
            Param::Var(_) => Value::Empty,
        }
    }
    /// Valor por defecto según ParamType (0=Var 1=Int 2=Float 3=Flag 4=Str).
    pub fn default_for(t: u8) -> Value {
        match t {
            1 => Value::Int(0),
            2 => Value::Float(0.0),
            3 => Value::Bool(false),
            4 => Value::Str(String::new()),
            _ => Value::Empty,
        }
    }
    fn is_num(&self) -> bool {
        matches!(
            self,
            Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Empty
        )
    }
}

/// Entorno que el VM provee al evaluador.
pub trait Env {
    fn get_var(&mut self, name: &str) -> Value;
    fn set_var(&mut self, name: &str, v: Value);
    /// Funciones dependientes del motor (GetProp, Exists, …). `None` => no soportada.
    fn call_engine(&mut self, func: u8, args: &[Value], raw: &[Param]) -> Option<Value>;
    fn random(&mut self) -> f64;
    fn warn_once(&mut self, key: &str, msg: &str);
}

fn cmp(a: &Value, b: &Value) -> std::cmp::Ordering {
    let number = |value: &Value| match value {
        Value::Str(s) => {
            let s = s.trim();
            if s.is_empty() {
                Some(0.0)
            } else {
                s.parse::<f64>()
                    .ok()
                    .or_else(|| parse_lm_int(s).map(|v| v as f64))
            }
        }
        value if value.is_num() => Some(value.as_f64()),
        _ => None,
    };
    match (number(a), number(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => a.as_str().cmp(&b.as_str()),
    }
}

fn arith(a: &Value, b: &Value, fi: fn(i64, i64) -> Option<i64>, ff: fn(f64, f64) -> f64) -> Value {
    match (a, b) {
        (Value::Float(_), _) | (_, Value::Float(_)) => Value::Float(ff(a.as_f64(), b.as_f64())),
        _ => match fi(a.as_int(), b.as_int()) {
            Some(v) => Value::Int(v),
            None => Value::Int(0),
        },
    }
}

fn numeric_value(value: &Value) -> Value {
    let Value::Str(s) = value else {
        return value.clone();
    };
    let s = s.trim();
    parse_lm_int(s)
        .map(Value::Int)
        .or_else(|| s.parse::<f64>().ok().map(Value::Float))
        .unwrap_or(Value::Int(0))
}

fn ensure_array(slot: &mut Value) -> &mut Vec<Value> {
    if !matches!(slot, Value::Array(_)) {
        let prev = std::mem::replace(slot, Value::Empty);
        *slot = match prev {
            Value::Empty => Value::Array(Vec::new()),
            other => Value::Array(vec![other]),
        };
    }
    match slot {
        Value::Array(v) => v,
        _ => unreachable!(),
    }
}

fn set_nested_array(slot: &mut Value, indices: &[usize], val: Value) {
    let Some((&first, rest)) = indices.split_first() else {
        *slot = val;
        return;
    };
    let arr = ensure_array(slot);
    if first >= arr.len() {
        arr.resize(first + 1, Value::Empty);
    }
    set_nested_array(&mut arr[first], rest, val);
}

fn typed_default(value: &Value) -> Value {
    match value {
        Value::Int(_) => Value::Int(0),
        Value::Float(_) => Value::Float(0.0),
        Value::Bool(_) => Value::Bool(false),
        Value::Str(_) => Value::Str(String::new()),
        Value::Array(items) => items.first().map(typed_default).unwrap_or(Value::Empty),
        Value::Empty => Value::Empty,
    }
}

fn resize_nested_array_with_default(slot: &mut Value, dims: &[usize], default: &Value) {
    let Some((&first, rest)) = dims.split_first() else {
        return;
    };
    let arr = ensure_array(slot);
    let fill = if rest.is_empty() {
        default.clone()
    } else {
        Value::Empty
    };
    arr.resize(first, fill);
    if !rest.is_empty() {
        for elem in arr.iter_mut() {
            resize_nested_array_with_default(elem, rest, default);
        }
    }
}

fn resize_nested_array(slot: &mut Value, dims: &[usize]) {
    let default = typed_default(slot);
    resize_nested_array_with_default(slot, dims, &default);
}

/// Evalúa una expresión. Las temporales `____*` viven solo durante la evaluación.
pub fn eval(lp: &LiveParser, env: &mut dyn Env) -> Value {
    let mut temps: HashMap<&str, Value> = HashMap::new();
    let mut array_lvalues: HashMap<&str, (String, Vec<usize>)> = HashMap::new();
    let mut last = Value::Empty;
    for e in &lp.entries {
        let mut args = Vec::with_capacity(e.operands.len());
        for p in &e.operands {
            args.push(match p {
                Param::Var(n) if n.starts_with("____") => {
                    temps.get(n.as_str()).cloned().unwrap_or_default()
                }
                Param::Var(n) => env.get_var(n),
                other => Value::from_param(other),
            });
        }
        let a = args.first().cloned().unwrap_or_default();
        let b = args.get(1).cloned().unwrap_or_default();
        let v = match e.op {
            op::TO => {
                let val = args.last().cloned().unwrap_or_default();
                if let Some((arr_name, indices)) = array_lvalues.get(e.name.as_str()) {
                    let mut root = env.get_var(arr_name);
                    set_nested_array(&mut root, indices, val.clone());
                    env.set_var(arr_name, root);
                }
                val
            }
            op::PLUS => {
                let (a, b) = (numeric_value(&a), numeric_value(&b));
                arith(&a, &b, |x, y| Some(x.wrapping_add(y)), |x, y| x + y)
            }
            op::MINUS => arith(&a, &b, |x, y| Some(x.wrapping_sub(y)), |x, y| x - y),
            op::MUL => arith(&a, &b, |x, y| Some(x.wrapping_mul(y)), |x, y| x * y),
            // División entera: semántica en LiveMaker **no confirmada**.
            op::DIV => arith(&a, &b, |x, y| x.checked_div(y), |x, y| x / y),
            op::MOD => arith(&a, &b, |x, y| x.checked_rem(y), |x, y| x % y),
            op::OR | op::AND | op::XOR => {
                if matches!(a, Value::Bool(_)) || matches!(b, Value::Bool(_)) {
                    let (x, y) = (a.truthy(), b.truthy());
                    Value::Bool(match e.op {
                        op::OR => x || y,
                        op::AND => x && y,
                        _ => x ^ y,
                    })
                } else {
                    let (x, y) = (a.as_int(), b.as_int());
                    Value::Int(match e.op {
                        op::OR => x | y,
                        op::AND => x & y,
                        _ => x ^ y,
                    })
                }
            }
            op::SHIFTL => Value::Int(a.as_int().wrapping_shl(b.as_int() as u32)),
            op::SHIFTR => Value::Int(a.as_int().wrapping_shr(b.as_int() as u32)),
            op::EQUAL => Value::Bool(cmp(&a, &b).is_eq()),
            op::NEQUAL => Value::Bool(!cmp(&a, &b).is_eq()),
            op::BIG => Value::Bool(cmp(&a, &b).is_gt()),
            op::SMALL => Value::Bool(cmp(&a, &b).is_lt()),
            op::EBIG => Value::Bool(cmp(&a, &b).is_ge()),
            op::ESMALL => Value::Bool(cmp(&a, &b).is_le()),
            op::COMBOSTR => Value::Str(concat_legacy_strings(&a.as_str(), &b.as_str())),
            op::DIMTO => {
                if let Some(Param::Var(arr_var)) = e.operands.first()
                    && !arr_var.starts_with("____")
                    && args.len() >= 2
                {
                    let indices: Vec<usize> = args[1..]
                        .iter()
                        .map(|idx| idx.as_int().max(0) as usize)
                        .collect();
                    array_lvalues.insert(e.name.as_str(), (arr_var.clone(), indices));
                }
                let mut cur = a;
                for idx in &args[1.min(args.len())..] {
                    cur = match cur {
                        Value::Array(v) => v
                            .get(idx.as_int().max(0) as usize)
                            .cloned()
                            .unwrap_or_default(),
                        _ => Value::Empty,
                    };
                }
                cur
            }
            op::FUNC => call_func(e.func.unwrap_or(255), &args, &e.operands, env),
            op::NONE => Value::Empty,
            other => {
                env.warn_once(&format!("op{other}"), &format!("unknown operator {other}"));
                Value::Empty
            }
        };
        if e.name.starts_with("____") {
            temps.insert(e.name.as_str(), v.clone());
        } else if !e.name.is_empty() {
            env.set_var(&e.name, v.clone());
        }
        last = v;
    }
    last
}

fn var_name(raw: &[Param], i: usize) -> Option<&str> {
    match raw.get(i) {
        Some(Param::Var(n)) if !n.starts_with("____") => Some(n),
        Some(Param::Str(s)) => Some(s),
        _ => None,
    }
}

fn chars(s: &str) -> Vec<char> {
    s.chars().collect()
}

/// Lead byte CP932 / Shift_JIS (pares de 2 bytes). **fuente primaria** calc.html FixStr/Copy.
fn is_sjis_lead(b: u8) -> bool {
    (0x81..=0x9f).contains(&b) || (0xe0..=0xfc).contains(&b)
}

fn is_active_dbcs_lead(b: u8) -> bool {
    match crate::util::text_encoding() {
        crate::util::TextEncoding::Gbk => (0x81..=0xfe).contains(&b),
        crate::util::TextEncoding::Auto
        | crate::util::TextEncoding::Sjis
        | crate::util::TextEncoding::Utf8 => is_sjis_lead(b),
    }
}

fn is_active_dbcs_trail(b: u8) -> bool {
    match crate::util::text_encoding() {
        crate::util::TextEncoding::Gbk => (0x40..=0xfe).contains(&b) && b != 0x7f,
        crate::util::TextEncoding::Auto
        | crate::util::TextEncoding::Sjis
        | crate::util::TextEncoding::Utf8 => {
            (0x40..=0x7e).contains(&b) || (0x80..=0xfc).contains(&b)
        }
    }
}

fn raw_trail_byte(c: char) -> Option<u8> {
    let cp = c as u32;
    if cp <= 0xff {
        Some(cp as u8)
    } else if ('\u{FF61}'..='\u{FF9F}').contains(&c)
        && !matches!(crate::util::text_encoding(), crate::util::TextEncoding::Gbk)
    {
        // Inverse of single-byte CP932 halfwidth katakana (0xA1..=0xDF), allowing a lead byte
        // from Chr() followed by Chr(0xA1..=0xDF) to recombine into its 2-byte Shift-JIS char.
        Some((cp - 0xFF61 + 0xA1) as u8)
    } else {
        None
    }
}

/// Delphi/LiveMaker ANSI `Chr(n)` for single bytes (`0..=255`).
/// ASCII (`0..=0x7F`) maps directly; single-byte Shift-JIS halfwidth katakana (`0xA1..=0xDF`)
/// decodes to `U+FF61..=U+FF9F`; DBCS lead bytes (`0x81..=0x9F`, `0xE0..=0xFC` in CP932, or
/// `0x81..=0xFE` in GBK) stay as raw byte codepoints (`U+0081..=U+00FE`) so concatenating with
/// the following trail byte via `++` decodes the complete 2-byte character in `concat_legacy_strings`.
fn chr_legacy_byte(n: i64) -> String {
    let Ok(code) = u32::try_from(n) else {
        return String::new();
    };
    if code <= 0x7f {
        return char::from_u32(code).map(String::from).unwrap_or_default();
    }
    if code <= 0xff {
        let b = code as u8;
        if !matches!(crate::util::text_encoding(), crate::util::TextEncoding::Gbk)
            && (0xa1..=0xdf).contains(&b)
        {
            return cp932(&[b]);
        }
        return char::from(b).to_string();
    }
    char::from_u32(code).map(String::from).unwrap_or_default()
}

/// Concatenates two strings (`++`), decoding any pending single DBCS lead byte at the end of `a`
/// combined with a trail byte at the start of `b` (as produced by LiveNovel `■関数.lsb` `文字列計算`
/// looping `@Result = @Result ++ Chr(__ss[__i])`).
fn concat_legacy_strings(a: &str, b: &str) -> String {
    if let Some(last_a) = a.chars().next_back()
        && let Some(first_b) = b.chars().next()
    {
        let cp_a = last_a as u32;
        if cp_a >= 0x80
            && cp_a <= 0xff
            && is_active_dbcs_lead(cp_a as u8)
            && let Some(b2) = raw_trail_byte(first_b)
            && is_active_dbcs_trail(b2)
        {
            let pair = [cp_a as u8, b2];
            let decoded = match crate::util::text_encoding() {
                crate::util::TextEncoding::Gbk => encoding_rs::GBK.decode(&pair).0.into_owned(),
                _ => encoding_rs::SHIFT_JIS.decode(&pair).0.into_owned(),
            };
            let prefix = &a[..a.len() - last_a.len_utf8()];
            let suffix = &b[first_b.len_utf8()..];
            let mut out = String::with_capacity(prefix.len() + decoded.len() + suffix.len());
            out.push_str(prefix);
            out.push_str(&decoded);
            out.push_str(suffix);
            return out;
        }
    }
    let mut out = String::with_capacity(a.len() + b.len());
    out.push_str(a);
    out.push_str(b);
    out
}

/// Returns `true` when `s` cannot be losslessly encoded in the active legacy single/double-byte
/// encoding (for example, UTF-8 Simplified Chinese injected by an external `RTXTTHK1` translation
/// hook while the game runs in Shift-JIS/CP932). Calling `encoding_rs::Encoding::encode` on such
/// strings would replace unmappable characters with `&#NNNNN;` HTML entities.
fn has_unmappable_legacy_chars(s: &str) -> bool {
    match crate::util::text_encoding() {
        crate::util::TextEncoding::Utf8 => false,
        crate::util::TextEncoding::Gbk => encoding_rs::GBK.encode(s).2,
        crate::util::TextEncoding::Auto | crate::util::TextEncoding::Sjis => {
            encoding_rs::SHIFT_JIS.encode(s).2
        }
    }
}

fn dbcs_char_width(ch: char) -> usize {
    if ch.is_ascii() { 1 } else { 2 }
}

fn dbcs_byte_len(s: &str) -> usize {
    s.chars().map(dbcs_char_width).sum()
}

/// Quita un lead byte final incompleto tras un Copy por bytes (calc.html FixStr).
/// En livenyan las cadenas son Unicode: un corte SJIS a mitad de carácter suele
/// decodificar como `U+FFFD` al final — se elimina (**interpretación** del mismo caso).
fn fix_str_sjis(s: &str) -> String {
    // Primero el síntoma Unicode del corte a mitad de carácter.
    let mut trimmed = s.to_string();
    while trimmed.ends_with('\u{FFFD}') {
        trimmed.pop();
    }
    if has_unmappable_legacy_chars(&trimmed) {
        return trimmed;
    }
    // Luego lead SJIS huérfano si aún quedara tras re-encode.
    let mut bytes = to_cp932(&trimmed);
    let mut i = 0usize;
    while i < bytes.len() {
        if is_sjis_lead(bytes[i]) {
            if i + 1 >= bytes.len() {
                bytes.pop();
                break;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    cp932(&bytes)
}

/// `Copy` por bytes CP932, índice 1-based; `count == None` → hasta el final.
fn sjis_copy(s: &str, start_1based: i64, count: Option<i64>) -> String {
    if has_unmappable_legacy_chars(s) {
        let start = (start_1based - 1).max(0) as usize;
        let max_cols = count.map(|n| n.max(0) as usize);
        let mut col = 0usize;
        let mut taken = 0usize;
        let mut out = String::new();
        for ch in s.chars() {
            let w = dbcs_char_width(ch);
            if col + w <= start {
                col += w;
                continue;
            }
            if let Some(limit) = max_cols
                && taken + w > limit
            {
                break;
            }
            out.push(ch);
            taken += w;
            col += w;
        }
        return out;
    }
    let bytes = to_cp932(s);
    let start = (start_1based - 1).max(0) as usize;
    if start >= bytes.len() {
        return String::new();
    }
    let end = match count {
        Some(n) => (start + n.max(0) as usize).min(bytes.len()),
        None => bytes.len(),
    };
    cp932(&bytes[start..end])
}

fn sjis_delete(s: &str, start_1based: i64, count: Option<i64>) -> String {
    if has_unmappable_legacy_chars(s) {
        let start = (start_1based - 1).max(0) as usize;
        let end = count
            .map(|n| start.saturating_add(n.max(0) as usize))
            .unwrap_or(usize::MAX);
        let mut col = 0usize;
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            let w = dbcs_char_width(ch);
            if col >= end || col + w <= start {
                out.push(ch);
            }
            col += w;
        }
        return out;
    }
    let mut bytes = to_cp932(s);
    let start = ((start_1based - 1).max(0) as usize).min(bytes.len());
    let end = match count {
        Some(n) => (start + n.max(0) as usize).min(bytes.len()),
        None => bytes.len(),
    };
    bytes.drain(start..end);
    cp932(&bytes)
}

fn sjis_insert(target: &str, ins: &str, pos_1based: i64) -> String {
    if has_unmappable_legacy_chars(target) || has_unmappable_legacy_chars(ins) {
        let at = (pos_1based - 1).max(0) as usize;
        let mut col = 0usize;
        let mut byte_idx = target.len();
        for (idx, ch) in target.char_indices() {
            if col >= at {
                byte_idx = idx;
                break;
            }
            col += dbcs_char_width(ch);
        }
        let mut out = String::with_capacity(target.len() + ins.len());
        out.push_str(&target[..byte_idx]);
        out.push_str(ins);
        out.push_str(&target[byte_idx..]);
        return out;
    }
    let mut bytes = to_cp932(target);
    let ins_bytes = to_cp932(ins);
    let at = ((pos_1based - 1).max(0) as usize).min(bytes.len());
    bytes.splice(at..at, ins_bytes);
    cp932(&bytes)
}

fn string_replace(
    haystack: &str,
    old: &str,
    new: &str,
    replace_all: bool,
    ignore_case: bool,
) -> String {
    if old.is_empty() {
        return haystack.to_string();
    }
    if !ignore_case {
        return if replace_all {
            haystack.replace(old, new)
        } else {
            haystack.replacen(old, new, 1)
        };
    }
    let hay_chars: Vec<char> = haystack.chars().collect();
    let old_low: Vec<String> = old
        .chars()
        .map(|c| c.to_lowercase().collect::<String>())
        .collect();
    let hay_low: Vec<String> = hay_chars
        .iter()
        .map(|c| c.to_lowercase().collect::<String>())
        .collect();
    let old_len = old_low.len();
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0;
    let mut replaced = false;
    while i < hay_chars.len() {
        if (!replaced || replace_all)
            && i + old_len <= hay_chars.len()
            && hay_low[i..i + old_len] == old_low[..]
        {
            out.push_str(new);
            i += old_len;
            replaced = true;
        } else {
            out.push(hay_chars[i]);
            i += 1;
        }
    }
    out
}

/// Delphi `TDateTime` days since 1899-12-30 (Howard Hinnant civil-from-days algorithm).
fn encode_date_delphi(year: i64, month: i64, day: i64) -> f64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_unix = era * 146_097 + doe - 719_468;
    // 1899-12-30 is 25569 days before 1970-01-01.
    (days_since_unix + 25_569) as f64
}

fn encode_time_delphi(hour: i64, min: i64, sec: i64, msec: i64) -> f64 {
    let total_ms = hour * 3_600_000 + min * 60_000 + sec * 1_000 + msec;
    total_ms as f64 / 86_400_000.0
}

fn han_to_zen(input: &str) -> String {
    const KANA_TABLE: [char; 63] = [
        '。', '「', '」', '、', '・', 'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ',
        'ー', 'ア', 'イ', 'ウ', 'エ', 'オ', 'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ',
        'ソ', 'タ', 'チ', 'ツ', 'テ', 'ト', 'ナ', 'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ',
        'ホ', 'マ', 'ミ', 'ム', 'メ', 'モ', 'ヤ', 'ユ', 'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ',
        'ン', '゛', '゜',
    ];
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len() * 2);
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        match ch {
            ' ' => out.push('\u{3000}'),
            '!'..='~' => {
                if let Some(full) = char::from_u32(ch as u32 + 0xFEE0) {
                    out.push(full);
                } else {
                    out.push(ch);
                }
            }
            '\u{FF61}'..='\u{FF9F}' => {
                let base = KANA_TABLE[(ch as usize) - 0xFF61];
                let next = chars.get(i + 1).copied();
                let combined = match next {
                    Some('\u{FF9E}') => match base {
                        'ウ' => Some('ヴ'),
                        'カ' => Some('ガ'),
                        'キ' => Some('ギ'),
                        'ク' => Some('グ'),
                        'ケ' => Some('ゲ'),
                        'コ' => Some('ゴ'),
                        'サ' => Some('ザ'),
                        'シ' => Some('ジ'),
                        'ス' => Some('ズ'),
                        'セ' => Some('ゼ'),
                        'ソ' => Some('ゾ'),
                        'タ' => Some('ダ'),
                        'チ' => Some('ヂ'),
                        'ツ' => Some('ヅ'),
                        'テ' => Some('デ'),
                        'ト' => Some('ド'),
                        'ハ' => Some('バ'),
                        'ヒ' => Some('ビ'),
                        'フ' => Some('ブ'),
                        'ヘ' => Some('ベ'),
                        'ホ' => Some('ボ'),
                        _ => None,
                    },
                    Some('\u{FF9F}') => match base {
                        'ハ' => Some('パ'),
                        'ヒ' => Some('ピ'),
                        'フ' => Some('プ'),
                        'ヘ' => Some('ペ'),
                        'ホ' => Some('ポ'),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(c) = combined {
                    out.push(c);
                    i += 1;
                } else {
                    out.push(base);
                }
            }
            _ => out.push(ch),
        }
        i += 1;
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
enum CalcTok {
    Int(i64),
    Float(f64),
    Str(String),
    Ident(String),
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    PlusPlus,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    EqEq,
    NotEq,
    LtEq,
    GtEq,
    Lt,
    Gt,
    Eq,
    Bang,
    And,
    Or,
}

fn tokenize_calc(src: &str) -> Option<Vec<CalcTok>> {
    let chars: Vec<char> = src.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        match ch {
            '(' => {
                tokens.push(CalcTok::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(CalcTok::RParen);
                i += 1;
            }
            '[' => {
                tokens.push(CalcTok::LBracket);
                i += 1;
            }
            ']' => {
                tokens.push(CalcTok::RBracket);
                i += 1;
            }
            ',' => {
                tokens.push(CalcTok::Comma);
                i += 1;
            }
            '+' => {
                if chars.get(i + 1) == Some(&'+') {
                    tokens.push(CalcTok::PlusPlus);
                    i += 2;
                } else {
                    tokens.push(CalcTok::Plus);
                    i += 1;
                }
            }
            '-' => {
                tokens.push(CalcTok::Minus);
                i += 1;
            }
            '*' => {
                tokens.push(CalcTok::Star);
                i += 1;
            }
            '/' => {
                tokens.push(CalcTok::Slash);
                i += 1;
            }
            '%' => {
                tokens.push(CalcTok::Percent);
                i += 1;
            }
            '=' => {
                if chars.get(i + 1) == Some(&'=') {
                    tokens.push(CalcTok::EqEq);
                    i += 2;
                } else {
                    tokens.push(CalcTok::Eq);
                    i += 1;
                }
            }
            '!' => {
                if chars.get(i + 1) == Some(&'=') {
                    tokens.push(CalcTok::NotEq);
                    i += 2;
                } else {
                    tokens.push(CalcTok::Bang);
                    i += 1;
                }
            }
            '<' => match chars.get(i + 1) {
                Some(&'=') => {
                    tokens.push(CalcTok::LtEq);
                    i += 2;
                }
                Some(&'>') => {
                    tokens.push(CalcTok::NotEq);
                    i += 2;
                }
                _ => {
                    tokens.push(CalcTok::Lt);
                    i += 1;
                }
            },
            '>' => {
                if chars.get(i + 1) == Some(&'=') {
                    tokens.push(CalcTok::GtEq);
                    i += 2;
                } else {
                    tokens.push(CalcTok::Gt);
                    i += 1;
                }
            }
            '&' => {
                tokens.push(CalcTok::And);
                i += if chars.get(i + 1) == Some(&'&') {
                    2
                } else {
                    1
                };
            }
            '|' => {
                tokens.push(CalcTok::Or);
                i += if chars.get(i + 1) == Some(&'|') {
                    2
                } else {
                    1
                };
            }
            '"' => {
                i += 1;
                let mut s = String::new();
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                        match chars[i] {
                            'n' => s.push('\n'),
                            'r' => s.push('\r'),
                            't' => s.push('\t'),
                            '"' => s.push('"'),
                            '\\' => s.push('\\'),
                            other => {
                                s.push('\\');
                                s.push(other);
                            }
                        }
                    } else {
                        s.push(chars[i]);
                    }
                    i += 1;
                }
                if i >= chars.len() {
                    return None;
                }
                i += 1;
                tokens.push(CalcTok::Str(s));
            }
            '\'' => {
                i += 1;
                let mut s = String::new();
                while i < chars.len() {
                    if chars[i] == '\'' {
                        if chars.get(i + 1) == Some(&'\'') {
                            s.push('\'');
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    s.push(chars[i]);
                    i += 1;
                }
                if i >= chars.len() {
                    return None;
                }
                i += 1;
                tokens.push(CalcTok::Str(s));
            }
            '$' => {
                i += 1;
                let start = i;
                while i < chars.len() && chars[i].is_ascii_hexdigit() {
                    i += 1;
                }
                if i == start {
                    return None;
                }
                let hex: String = chars[start..i].iter().collect();
                let v = i64::from_str_radix(&hex, 16).ok()?;
                tokens.push(CalcTok::Int(v));
            }
            c if c.is_ascii_digit() => {
                let start = i;
                let mut is_float = false;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if chars.get(i) == Some(&'.')
                    && chars.get(i + 1).is_some_and(char::is_ascii_digit)
                {
                    is_float = true;
                    i += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let raw: String = chars[start..i].iter().collect();
                if is_float {
                    tokens.push(CalcTok::Float(raw.parse::<f64>().ok()?));
                } else {
                    tokens.push(CalcTok::Int(raw.parse::<i64>().ok()?));
                }
            }
            _ => {
                let start = i;
                while i < chars.len() {
                    let c = chars[i];
                    if c.is_whitespace()
                        || matches!(
                            c,
                            '(' | ')'
                                | '['
                                | ']'
                                | ','
                                | '+'
                                | '-'
                                | '*'
                                | '/'
                                | '%'
                                | '='
                                | '!'
                                | '<'
                                | '>'
                                | '&'
                                | '|'
                                | '"'
                                | '\''
                        )
                    {
                        break;
                    }
                    i += 1;
                }
                if i == start {
                    return None;
                }
                let ident: String = chars[start..i].iter().collect();
                tokens.push(CalcTok::Ident(ident));
            }
        }
    }
    Some(tokens)
}

struct CalcParser<'a> {
    toks: Vec<CalcTok>,
    pos: usize,
    env: &'a mut dyn Env,
}

impl<'a> CalcParser<'a> {
    fn peek(&self) -> Option<&CalcTok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<CalcTok> {
        let tok = self.toks.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_stmt(&mut self) -> Option<Value> {
        // Check for assignment: Ident ([expr])* '=' expr
        let saved = self.pos;
        if let Some(CalcTok::Ident(name)) = self.peek().cloned() {
            self.pos += 1;
            let mut indices = Vec::new();
            let mut ok_lvalue = true;
            while self.peek() == Some(&CalcTok::LBracket) {
                self.pos += 1;
                loop {
                    let Some(idx) = self.parse_or() else {
                        ok_lvalue = false;
                        break;
                    };
                    indices.push(idx.as_int().max(0) as usize);
                    if self.peek() == Some(&CalcTok::Comma) {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if !ok_lvalue || self.peek() != Some(&CalcTok::RBracket) {
                    ok_lvalue = false;
                    break;
                }
                self.pos += 1;
            }
            if ok_lvalue && self.peek() == Some(&CalcTok::Eq) {
                self.pos += 1;
                let rhs = self.parse_or()?;
                if indices.is_empty() {
                    self.env.set_var(&name, rhs.clone());
                } else {
                    let mut root = self.env.get_var(&name);
                    set_nested_array(&mut root, &indices, rhs.clone());
                    self.env.set_var(&name, root);
                }
                return Some(rhs);
            }
        }
        self.pos = saved;
        self.parse_or()
    }

    fn parse_or(&mut self) -> Option<Value> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some(&CalcTok::Or) {
            self.pos += 1;
            let rhs = self.parse_and()?;
            lhs = Value::Bool(lhs.truthy() || rhs.truthy());
        }
        Some(lhs)
    }

    fn parse_and(&mut self) -> Option<Value> {
        let mut lhs = self.parse_cmp()?;
        while self.peek() == Some(&CalcTok::And) {
            self.pos += 1;
            let rhs = self.parse_cmp()?;
            lhs = Value::Bool(lhs.truthy() && rhs.truthy());
        }
        Some(lhs)
    }

    fn parse_cmp(&mut self) -> Option<Value> {
        let mut lhs = self.parse_add()?;
        loop {
            let op_tok = match self.peek() {
                Some(
                    tok @ (CalcTok::EqEq
                    | CalcTok::NotEq
                    | CalcTok::Lt
                    | CalcTok::LtEq
                    | CalcTok::Gt
                    | CalcTok::GtEq),
                ) => tok.clone(),
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_add()?;
            let ord = cmp(&lhs, &rhs);
            lhs = Value::Bool(match op_tok {
                CalcTok::EqEq => ord == std::cmp::Ordering::Equal,
                CalcTok::NotEq => ord != std::cmp::Ordering::Equal,
                CalcTok::Lt => ord == std::cmp::Ordering::Less,
                CalcTok::LtEq => ord != std::cmp::Ordering::Greater,
                CalcTok::Gt => ord == std::cmp::Ordering::Greater,
                CalcTok::GtEq => ord != std::cmp::Ordering::Less,
                _ => unreachable!(),
            });
        }
        Some(lhs)
    }

    fn parse_add(&mut self) -> Option<Value> {
        let mut lhs = self.parse_mul()?;
        loop {
            let op_tok = match self.peek() {
                Some(tok @ (CalcTok::Plus | CalcTok::Minus | CalcTok::PlusPlus)) => tok.clone(),
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_mul()?;
            lhs = match op_tok {
                CalcTok::PlusPlus => Value::Str(concat_legacy_strings(&lhs.as_str(), &rhs.as_str())),
                CalcTok::Plus => {
                    let ln = numeric_value(&lhs);
                    let rn = numeric_value(&rhs);
                    arith(&ln, &rn, |x, y| Some(x.wrapping_add(y)), |x, y| x + y)
                }
                CalcTok::Minus => {
                    if matches!(lhs, Value::Float(_)) || matches!(rhs, Value::Float(_)) {
                        Value::Float(lhs.as_f64() - rhs.as_f64())
                    } else {
                        Value::Int(lhs.as_int().wrapping_sub(rhs.as_int()))
                    }
                }
                _ => unreachable!(),
            };
        }
        Some(lhs)
    }

    fn parse_mul(&mut self) -> Option<Value> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op_tok = match self.peek() {
                Some(tok @ (CalcTok::Star | CalcTok::Slash | CalcTok::Percent)) => tok.clone(),
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_unary()?;
            lhs = match op_tok {
                CalcTok::Star => {
                    if matches!(lhs, Value::Float(_)) || matches!(rhs, Value::Float(_)) {
                        Value::Float(lhs.as_f64() * rhs.as_f64())
                    } else {
                        Value::Int(lhs.as_int().wrapping_mul(rhs.as_int()))
                    }
                }
                CalcTok::Slash => {
                    let b = rhs.as_f64();
                    if b == 0.0 {
                        Value::Int(0)
                    } else if matches!(lhs, Value::Float(_)) || matches!(rhs, Value::Float(_)) {
                        Value::Float(lhs.as_f64() / b)
                    } else {
                        Value::Int(lhs.as_int() / rhs.as_int())
                    }
                }
                CalcTok::Percent => {
                    let b = rhs.as_int();
                    Value::Int(if b == 0 { 0 } else { lhs.as_int() % b })
                }
                _ => unreachable!(),
            };
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<Value> {
        match self.peek() {
            Some(CalcTok::Plus) => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(CalcTok::Minus) => {
                self.pos += 1;
                let v = self.parse_unary()?;
                Some(match v {
                    Value::Float(f) => Value::Float(-f),
                    other => Value::Int(-other.as_int()),
                })
            }
            Some(CalcTok::Bang) => {
                self.pos += 1;
                let v = self.parse_unary()?;
                Some(Value::Bool(!v.truthy()))
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<Value> {
        match self.next()? {
            CalcTok::Int(v) => Some(Value::Int(v)),
            CalcTok::Float(v) => Some(Value::Float(v)),
            CalcTok::Str(s) => Some(Value::Str(s)),
            CalcTok::LParen => {
                let v = self.parse_or()?;
                if self.peek() != Some(&CalcTok::RParen) {
                    return None;
                }
                self.pos += 1;
                Some(v)
            }
            CalcTok::Ident(name) => {
                if name.eq_ignore_ascii_case("TRUE") {
                    return Some(Value::Bool(true));
                }
                if name.eq_ignore_ascii_case("FALSE") {
                    return Some(Value::Bool(false));
                }
                if self.peek() == Some(&CalcTok::LParen) {
                    self.pos += 1;
                    let mut vals = Vec::new();
                    let mut raws = Vec::new();
                    if self.peek() != Some(&CalcTok::RParen) {
                        loop {
                            let arg_start = self.pos;
                            let val = self.parse_or()?;
                            let raw = if self.pos == arg_start + 1 {
                                match &self.toks[arg_start] {
                                    CalcTok::Ident(vname)
                                        if !vname.eq_ignore_ascii_case("TRUE")
                                            && !vname.eq_ignore_ascii_case("FALSE") =>
                                    {
                                        Param::Var(vname.clone())
                                    }
                                    CalcTok::Str(s) => Param::Str(s.clone()),
                                    CalcTok::Int(n) => Param::Int(*n as i32),
                                    CalcTok::Float(f) => Param::Float(*f),
                                    _ => Param::Str(val.as_str()),
                                }
                            } else {
                                Param::Str(val.as_str())
                            };
                            vals.push(val);
                            raws.push(raw);
                            if self.peek() == Some(&CalcTok::Comma) {
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    if self.peek() != Some(&CalcTok::RParen) {
                        return None;
                    }
                    self.pos += 1;
                    let code = (0..=170u8)
                        .find(|&c| super::func_name(c).eq_ignore_ascii_case(&name))?;
                    return Some(call_func(code, &vals, &raws, self.env));
                }
                let mut val = self.env.get_var(&name);
                while self.peek() == Some(&CalcTok::LBracket) {
                    self.pos += 1;
                    loop {
                        let idx = self.parse_or()?.as_int().max(0) as usize;
                        val = match val {
                            Value::Array(items) => items.get(idx).cloned().unwrap_or_default(),
                            _ => Value::Empty,
                        };
                        if self.peek() == Some(&CalcTok::Comma) {
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    if self.peek() != Some(&CalcTok::RBracket) {
                        return None;
                    }
                    self.pos += 1;
                }
                Some(val)
            }
            _ => None,
        }
    }
}

pub(crate) fn eval_calc_expression(source: &str, env: &mut dyn Env) -> Option<Value> {
    let toks = tokenize_calc(source)?;
    if toks.is_empty() {
        return Some(Value::Empty);
    }
    let mut parser = CalcParser { toks, pos: 0, env };
    let val = parser.parse_stmt()?;
    if parser.pos == parser.toks.len() {
        Some(val)
    } else {
        None
    }
}

/// Funciones puras + manipulación de arrays por nombre de variable.
fn call_func(f: u8, a: &[Value], raw: &[Param], env: &mut dyn Env) -> Value {
    let g = |i: usize| a.get(i).cloned().unwrap_or_default();
    let s = |i: usize| g(i).as_str();
    let n = |i: usize| g(i).as_int();
    let x = |i: usize| g(i).as_f64();
    match f {
        Func::INTTOSTR => {
            let val = n(0);
            let width = a.get(1).map(|v| v.as_int().max(0) as usize).unwrap_or(0);
            if width > 0 {
                Value::Str(format!("{val:0width$}"))
            } else {
                Value::Str(val.to_string())
            }
        }
        Func::INTTOHEX => Value::Str(format!("{:X}", n(0))),
        Func::LENGTH | Func::JLENGTH => match g(0) {
            Value::Array(v) => Value::Int(v.len() as i64),
            v => {
                let text = v.as_str();
                Value::Int(if f == Func::LENGTH {
                    let (encoded, _, had_errors) = encoding_rs::SHIFT_JIS.encode(&text);
                    if had_errors {
                        dbcs_byte_len(&text)
                    } else {
                        encoded.len()
                    }
                } else {
                    text.chars().count()
                } as i64)
            }
        },
        Func::GETARRAYSIZE => Value::Int(match g(0) {
            Value::Array(v) => v.len() as i64,
            _ => 0,
        }),
        // Copy: índices en **bytes** CP932 (calc.html). JCopy: caracteres Unicode.
        Func::COPY => Value::Str(sjis_copy(&s(0), n(1), a.get(2).map(|v| v.as_int()))),
        Func::JCOPY => {
            let c = chars(&s(0));
            let st = (n(1) - 1).max(0) as usize;
            let cnt = match a.get(2) {
                Some(v) => v.as_int().max(0) as usize,
                None => c.len().saturating_sub(st),
            };
            Value::Str(c.iter().skip(st).take(cnt).collect())
        }
        // Delete: bytes CP932; muta la variable (calc.html「なし」). JDelete: chars.
        Func::DELETE => {
            let out = Value::Str(sjis_delete(&s(0), n(1), a.get(2).map(|v| v.as_int())));
            if let Some(name) = var_name(raw, 0) {
                env.set_var(name, out.clone());
            }
            out
        }
        Func::JDELETE => {
            let mut c = chars(&s(0));
            let st = ((n(1) - 1).max(0) as usize).min(c.len());
            let end = match a.get(2) {
                Some(v) => (st + v.as_int().max(0) as usize).min(c.len()),
                None => c.len(),
            };
            c.drain(st..end);
            let out = Value::Str(c.into_iter().collect());
            if let Some(name) = var_name(raw, 0) {
                env.set_var(name, out.clone());
            }
            out
        }
        // FixStr: si el final es lead byte SJIS huérfano, lo quita (calc.html).
        Func::FIXSTR => Value::Str(fix_str_sjis(&s(0))),
        // LiveMaker 3: Insert/JInsert(target, ins, pos_1based) — mutates target var if named
        // (consistent with Delete/JDelete) and returns the inserted string.
        Func::INSERT => {
            let out = Value::Str(sjis_insert(&s(0), &s(1), n(2)));
            if let Some(name) = var_name(raw, 0) {
                env.set_var(name, out.clone());
            }
            out
        }
        Func::JINSERT => {
            let mut c = chars(&s(0));
            let at = ((n(2) - 1).max(0) as usize).min(c.len());
            for (k, ch) in s(1).chars().enumerate() {
                c.insert(at + k, ch);
            }
            let out = Value::Str(c.into_iter().collect());
            if let Some(name) = var_name(raw, 0) {
                env.set_var(name, out.clone());
            }
            out
        }
        Func::POS | Func::JPOS => Value::Int(
            s(1).find(&s(0))
                .map(|b| s(1)[..b].chars().count() as i64 + 1)
                .unwrap_or(0),
        ),
        Func::COMPARESTR => Value::Int(s(0).cmp(&s(1)) as i64),
        Func::COMPARETEXT => Value::Int(s(0).to_lowercase().cmp(&s(1).to_lowercase()) as i64),
        Func::TRIM | Func::JTRIM => match g(0) {
            Value::Array(v) => Value::Array(v),
            v => Value::Str(v.as_str().trim().to_string()),
        },
        Func::NOT => Value::Bool(!g(0).truthy()),
        Func::RANDOM => {
            let m = n(0).max(1);
            Value::Int((env.random() * m as f64) as i64)
        }
        Func::INT => Value::Int(x(0) as i64),
        Func::FLOAT => Value::Float(x(0)),
        Func::SIN => Value::Float(x(0).sin()),
        Func::COS => Value::Float(x(0).cos()),
        Func::TAN => Value::Float(x(0).tan()),
        Func::ARCSIN => Value::Float(x(0).asin()),
        Func::ARCCOS => Value::Float(x(0).acos()),
        Func::ARCTAN => Value::Float(x(0).atan()),
        Func::ARCTAN2 => Value::Float(x(0).atan2(x(1))),
        Func::HYPOT => Value::Float(x(0).hypot(x(1))),
        Func::ABS => Value::Int(n(0).abs()),
        Func::FABS => Value::Float(x(0).abs()),
        Func::MIN => Value::Int(n(0).min(n(1))),
        Func::MAX => Value::Int(n(0).max(n(1))),
        Func::FMIN => Value::Float(x(0).min(x(1))),
        Func::FMAX => Value::Float(x(0).max(x(1))),
        Func::STRTOINTDEF => Value::Int(s(0).trim().parse().unwrap_or(n(1))),
        Func::STRTOFLOATDEF => Value::Float(s(0).trim().parse().unwrap_or(x(1))),
        Func::LOWERCASE => Value::Str(s(0).to_lowercase()),
        Func::UPPERCASE => Value::Str(s(0).to_uppercase()),
        Func::STRINGOFCHAR => Value::Str(s(0).repeat(n(1).max(0) as usize)),
        Func::STRINGREPLACE => {
            let replace_all = a.get(3).is_some_and(Value::truthy);
            let ignore_case = a.get(4).is_some_and(Value::truthy);
            Value::Str(string_replace(&s(0), &s(1), &s(2), replace_all, ignore_case))
        }
        Func::HANTOZEN => Value::Str(han_to_zen(&s(0))),
        Func::ENCODEDATE => Value::Float(encode_date_delphi(n(0), n(1), n(2))),
        Func::ENCODETIME => Value::Float(encode_time_delphi(n(0), n(1), n(2), n(3))),
        Func::CHR => Value::Str(chr_legacy_byte(n(0))),
        // Delphi IsDelimiter(Delimiters, S, Index): ¿S[Index] (base 1) está en Delimiters?
        Func::ISDELIMITER => {
            let c = chars(&s(1));
            let i = n(2);
            Value::Bool(i >= 1 && (i as usize) <= c.len() && s(0).contains(c[i as usize - 1]))
        }
        // calc.html: si la cadena no está vacía, le añade el separador al final.
        Func::ADDDELIMITER => {
            let text = s(1);
            if text.is_empty() {
                Value::Str(String::new())
            } else {
                Value::Str(text + &s(0))
            }
        }
        Func::ORD => Value::Int(s(0).chars().next().map(|c| c as i64).unwrap_or(0)),
        Func::EXTRACTFILENAME => {
            Value::Str(s(0).rsplit(['\\', '/']).next().unwrap_or("").to_string())
        }
        Func::EXTRACTFILEEXT => {
            let f = s(0);
            let base = f.rsplit(['\\', '/']).next().unwrap_or("");
            Value::Str(
                base.rfind('.')
                    .map(|i| base[i..].to_string())
                    .unwrap_or_default(),
            )
        }
        Func::EXTRACTFILEPATH => {
            let f = s(0);
            Value::Str(
                f.rfind(['\\', '/'])
                    .map(|i| f[..=i].to_string())
                    .unwrap_or_default(),
            )
        }
        Func::CHANGEFILEEXT => {
            let f = s(0);
            let stem = match f.rfind('.') {
                Some(i) if !f[i..].contains(['\\', '/']) => &f[..i],
                _ => &f[..],
            };
            Value::Str(format!("{stem}{}", s(1)))
        }
        Func::ADDBACKSLASH => {
            let f = s(0);
            Value::Str(if f.ends_with('\\') { f } else { f + "\\" })
        }
        Func::INDEXOFSTR => match g(0) {
            Value::Array(v) => {
                let needle = s(1);
                let case_sensitive = a.get(2).map(Value::truthy).unwrap_or(true);
                let partial = a.get(3).is_some_and(Value::truthy);
                let needle_low = if case_sensitive {
                    String::new()
                } else {
                    needle.to_lowercase()
                };
                Value::Int(
                    v.iter()
                        .position(|e| {
                            let item = e.as_str();
                            if case_sensitive {
                                if partial {
                                    item.contains(&needle)
                                } else {
                                    item == needle
                                }
                            } else {
                                let item_low = item.to_lowercase();
                                if partial {
                                    item_low.contains(&needle_low)
                                } else {
                                    item_low == needle_low
                                }
                            }
                        })
                        .map(|i| i as i64)
                        .unwrap_or(-1),
                )
            }
            _ => Value::Int(-1),
        },
        Func::ARRAYTOSTRING => Value::Str(match g(0) {
            Value::Array(v) => v
                .iter()
                .map(|e| e.as_str())
                .collect::<Vec<_>>()
                .join(&if a.len() > 1 { s(1) } else { "\r\n".into() }),
            v => v.as_str(),
        }),
        Func::STRINGTOARRAY => {
            let sep = if a.len() > 2 {
                s(2)
            } else {
                "\r\n".to_string()
            };
            let arr: Vec<Value> = s(0)
                .split(sep.as_str())
                .map(|p| Value::Str(p.to_string()))
                .collect();
            if let Some(name) = var_name(raw, 1) {
                env.set_var(name, Value::Array(arr.clone()));
            }
            Value::Int(arr.len() as i64)
        }
        Func::ADDARRAY
        | Func::INSERTARRAY
        | Func::DELETEARRAY
        | Func::SETARRAY
        | Func::TRIMARRAY
        | Func::UNIQUEARRAY
        | Func::SORTSTR => {
            let Some(name) = var_name(raw, 0) else {
                return Value::Empty;
            };
            let mut arr = match env.get_var(name) {
                Value::Array(v) => v,
                Value::Empty => vec![],
                other => vec![other],
            };
            match f {
                Func::ADDARRAY => arr.extend(a.iter().skip(1).cloned()),
                Func::INSERTARRAY => {
                    let i = (n(1).max(0) as usize).min(arr.len());
                    arr.insert(i, g(2));
                }
                Func::DELETEARRAY => {
                    let i = n(1).max(0) as usize;
                    let count = a.get(2).map(|v| v.as_int().max(0) as usize).unwrap_or(1);
                    if i < arr.len() && count > 0 {
                        let end = (i + count).min(arr.len());
                        arr.drain(i..end);
                    }
                }
                Func::SETARRAY => {
                    // LiveMaker SetArray(arr, size1[, size2, ...]) resizes array dimensions.
                    let dims: Vec<usize> = a
                        .iter()
                        .skip(1)
                        .map(|v| v.as_int().max(0) as usize)
                        .collect();
                    let mut root = Value::Array(arr);
                    resize_nested_array(&mut root, &dims);
                    let len = match &root {
                        Value::Array(v) => v.len(),
                        _ => 0,
                    };
                    env.set_var(name, root);
                    return Value::Int(len as i64);
                }
                Func::TRIMARRAY => arr.retain(|v| !v.as_str().trim().is_empty()),
                Func::UNIQUEARRAY => {
                    let mut seen = std::collections::HashSet::new();
                    arr.retain(|v| seen.insert(v.as_str()));
                }
                _ => arr.sort_by_key(|v| v.as_str()),
            }
            let len = arr.len();
            env.set_var(name, Value::Array(arr));
            Value::Int(len as i64)
        }
        Func::COPYARRAY | Func::COPYMEM => {
            if let (Some(dst), src) = (var_name(raw, 0), g(1)) {
                env.set_var(dst, src);
            }
            Value::Empty
        }
        Func::FILLMEM => {
            if let Some(name) = var_name(raw, 0) {
                let len = match env.get_var(name) {
                    Value::Array(v) => v.len(),
                    _ => 0,
                };
                env.set_var(name, Value::Array(vec![g(1); len]));
            }
            Value::Empty
        }
        Func::CALC => {
            let source = s(0);
            match eval_calc_expression(&source, env) {
                Some(value) => value,
                None => {
                    env.warn_once(
                        "Calc()",
                        &format!("Calc() failed to evaluate expression: {source:?}"),
                    );
                    Value::Int(0)
                }
            }
        }
        _ => match env.call_engine(f, a, raw) {
            Some(v) => v,
            None => {
                let nm = super::func_name(f);
                env.warn_once(nm, &format!("unimplemented function {nm}()"));
                Value::Int(0)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsb::OpeData;
    struct E(HashMap<String, Value>);
    impl Env for E {
        fn get_var(&mut self, n: &str) -> Value {
            self.0.get(n).cloned().unwrap_or_default()
        }
        fn set_var(&mut self, n: &str, v: Value) {
            self.0.insert(n.into(), v);
        }
        fn call_engine(&mut self, func: u8, args: &[Value], _: &[Param]) -> Option<Value> {
            if func == Func::GETPROP {
                self.0.get(&args.first()?.as_str()).cloned()
            } else {
                None
            }
        }
        fn random(&mut self) -> f64 {
            0.5
        }
        fn warn_once(&mut self, _: &str, _: &str) {}
    }
    fn od(op: u8, name: &str, func: Option<u8>, ops: Vec<Param>) -> OpeData {
        OpeData {
            op,
            name: name.into(),
            func,
            operands: ops,
        }
    }
    #[test]
    fn basic_ops() {
        let mut e = E(HashMap::new());
        e.0.insert("a".into(), Value::Int(5));
        let lp = LiveParser {
            entries: vec![
                od(
                    op::MUL,
                    "____1",
                    None,
                    vec![Param::Var("a".into()), Param::Int(3)],
                ),
                od(
                    op::PLUS,
                    "____2",
                    None,
                    vec![Param::Var("____1".into()), Param::Int(1)],
                ),
                od(op::TO, "b", None, vec![Param::Var("____2".into())]),
            ],
        };
        assert_eq!(eval(&lp, &mut e), Value::Int(16));
        assert_eq!(e.0["b"], Value::Int(16));
        let lp = LiveParser {
            entries: vec![
                od(
                    op::FUNC,
                    "____1",
                    Some(Func::ADDARRAY),
                    vec![Param::Var("_tmp".into()), Param::Str("x".into())],
                ),
                od(
                    op::FUNC,
                    "____2",
                    Some(Func::ADDARRAY),
                    vec![Param::Var("_tmp".into()), Param::Str("y".into())],
                ),
                od(
                    op::FUNC,
                    "____arg",
                    Some(Func::GETARRAYSIZE),
                    vec![Param::Var("_tmp".into())],
                ),
            ],
        };
        assert_eq!(eval(&lp, &mut e), Value::Int(2));
        // calc.html: Copy es por bytes CP932 — Copy("あいうえお", 3, 2) == "い"
        let lp = LiveParser {
            entries: vec![od(
                op::FUNC,
                "____arg",
                Some(Func::COPY),
                vec![
                    Param::Str("あいうえお".into()),
                    Param::Int(3),
                    Param::Int(2),
                ],
            )],
        };
        assert_eq!(eval(&lp, &mut e), Value::Str("い".into()));

        // JCopy: por caracteres — JCopy("あいうえお", 3, 2) == "うえ"
        let lp = LiveParser {
            entries: vec![od(
                op::FUNC,
                "____arg",
                Some(Func::JCOPY),
                vec![
                    Param::Str("あいうえお".into()),
                    Param::Int(3),
                    Param::Int(2),
                ],
            )],
        };
        assert_eq!(eval(&lp, &mut e), Value::Str("うえ".into()));

        // FixStr(Copy("あい", 1, 3)) == "あ" (calc.html)
        let lp = LiveParser {
            entries: vec![
                od(
                    op::FUNC,
                    "____c",
                    Some(Func::COPY),
                    vec![Param::Str("あい".into()), Param::Int(1), Param::Int(3)],
                ),
                od(
                    op::FUNC,
                    "____arg",
                    Some(Func::FIXSTR),
                    vec![Param::Var("____c".into())],
                ),
            ],
        };
        assert_eq!(eval(&lp, &mut e), Value::Str("あ".into()));

        // Asignación a elemento de array con DIMTO y TO (p. ej. @Result[i] = S).
        e.0.insert("@Result".into(), Value::Array(vec![Value::Empty; 3]));
        e.0.insert("i".into(), Value::Int(1));
        e.0.insert("S".into(), Value::Str("Ranura 1".into()));
        let lp_arr = LiveParser {
            entries: vec![
                od(
                    op::DIMTO,
                    "____d_0",
                    None,
                    vec![Param::Var("@Result".into()), Param::Var("i".into())],
                ),
                od(op::TO, "____d_0", None, vec![Param::Var("S".into())]),
            ],
        };
        eval(&lp_arr, &mut e);
        assert_eq!(
            e.0["@Result"],
            Value::Array(vec![
                Value::Empty,
                Value::Str("Ranura 1".into()),
                Value::Empty
            ])
        );
    }

    #[test]
    fn plus_adds_numeric_strings_while_concat_operator_joins_strings() {
        let mut env = E(HashMap::new());
        let add = LiveParser {
            entries: vec![od(
                op::PLUS,
                "result",
                None,
                vec![Param::Str("500".into()), Param::Int(306)],
            )],
        };
        assert_eq!(eval(&add, &mut env), Value::Int(806));

        let add_float = LiveParser {
            entries: vec![od(
                op::PLUS,
                "result",
                None,
                vec![Param::Str("1.5".into()), Param::Float(0.25)],
            )],
        };
        assert_eq!(eval(&add_float, &mut env), Value::Float(1.75));

        let concat = LiveParser {
            entries: vec![od(
                op::COMBOSTR,
                "result",
                None,
                vec![Param::Str("500".into()), Param::Int(306)],
            )],
        };
        assert_eq!(eval(&concat, &mut env), Value::Str("500306".into()));
    }

    #[test]
    fn add_delimiter_appends_only_when_the_string_is_not_empty() {
        let mut env = E(HashMap::new());
        let empty = LiveParser {
            entries: vec![od(
                op::FUNC,
                "result",
                Some(Func::ADDDELIMITER),
                vec![Param::Str("+".into()), Param::Str(String::new())],
            )],
        };
        assert_eq!(eval(&empty, &mut env), Value::Str(String::new()));
        let appended = LiveParser {
            entries: vec![od(
                op::FUNC,
                "result",
                Some(Func::ADDDELIMITER),
                vec![Param::Str("\r\n".into()), Param::Str("item".into())],
            )],
        };
        assert_eq!(eval(&appended, &mut env), Value::Str("item\r\n".into()));
    }

    #[test]
    fn calc_assigns_existing_and_indexed_getprop_values() {
        let mut env = E(HashMap::new());
        env.0.insert("i".into(), Value::Int(0));
        env.0.insert("エディット0".into(), Value::Str("12".into()));
        env.0
            .insert("職業（姉）".into(), Value::Str("初期値".into()));
        let initial_value = LiveParser {
            entries: vec![od(
                op::FUNC,
                "____result",
                Some(Func::CALC),
                vec![Param::Str("__s = 職業（姉）".into())],
            )],
        };
        assert_eq!(eval(&initial_value, &mut env), Value::Str("初期値".into()));
        assert_eq!(env.0["__s"], Value::Str("初期値".into()));

        let calc = LiveParser {
            entries: vec![od(
                op::FUNC,
                "____result",
                Some(Func::CALC),
                vec![Param::Str(
                    "職業（姉） = GetProp(\"エディット\"++i,50)".into(),
                )],
            )],
        };

        assert_eq!(eval(&calc, &mut env), Value::Str("12".into()));
        assert_eq!(env.0["職業（姉）"], Value::Str("12".into()));
    }

    #[test]
    fn comparisons_coerce_numeric_strings_but_keep_text_order_for_non_numbers() {
        let mut env = E(HashMap::new());
        let less_than_limit = LiveParser {
            entries: vec![od(
                op::SMALL,
                "result",
                None,
                vec![Param::Int(3), Param::Str("15".into())],
            )],
        };
        assert_eq!(eval(&less_than_limit, &mut env), Value::Bool(true));

        let text_order = LiveParser {
            entries: vec![od(
                op::SMALL,
                "result",
                None,
                vec![Param::Str("alpha".into()), Param::Str("beta".into())],
            )],
        };
        assert_eq!(eval(&text_order, &mut env), Value::Bool(true));

        let zero_is_not_different_from_empty_string = LiveParser {
            entries: vec![od(
                op::NEQUAL,
                "result",
                None,
                vec![Param::Int(0), Param::Str(String::new())],
            )],
        };
        assert_eq!(
            eval(&zero_is_not_different_from_empty_string, &mut env),
            Value::Bool(false)
        );
    }

    #[test]
    fn fix_str_strips_orphan_after_byte_copy() {
        let broken = sjis_copy("あい", 1, Some(3));
        let codes: Vec<u32> = broken.chars().map(|c| c as u32).collect();
        assert!(
            codes.contains(&0xfffd) || codes == [0x3042],
            "unexpected copy codes {codes:?} for {broken:?}"
        );
        let fixed = fix_str_sjis(&broken);
        assert_eq!(fixed, "あ", "broken={broken:?} codes={codes:?}");
    }

    #[test]
    fn multidimensional_array_lvalue_assign_and_read() {
        let mut env = E(HashMap::new());
        // Simulate: arr[0][1] = "明徴編"; arr[0][3] = "000";
        let set_field1 = LiveParser {
            entries: vec![
                od(
                    op::DIMTO,
                    "____d_0",
                    None,
                    vec![Param::Var("セーブ内容".into()), Param::Int(0), Param::Int(1)],
                ),
                od(
                    op::TO,
                    "____d_0",
                    None,
                    vec![Param::Str("明徴編".into())],
                ),
            ],
        };
        let set_field3 = LiveParser {
            entries: vec![
                od(
                    op::DIMTO,
                    "____d_0",
                    None,
                    vec![Param::Var("セーブ内容".into()), Param::Int(0), Param::Int(3)],
                ),
                od(op::TO, "____d_0", None, vec![Param::Str("000".into())]),
            ],
        };
        eval(&set_field1, &mut env);
        eval(&set_field3, &mut env);

        let read_field1 = LiveParser {
            entries: vec![od(
                op::DIMTO,
                "____arg",
                None,
                vec![Param::Var("セーブ内容".into()), Param::Int(0), Param::Int(1)],
            )],
        };
        let read_field3 = LiveParser {
            entries: vec![od(
                op::DIMTO,
                "____arg",
                None,
                vec![Param::Var("セーブ内容".into()), Param::Int(0), Param::Int(3)],
            )],
        };
        assert_eq!(eval(&read_field1, &mut env), Value::Str("明徴編".into()));
        assert_eq!(eval(&read_field3, &mut env), Value::Str("000".into()));
    }

    #[test]
    fn set_array_resizes_and_preserves_existing_elements() {
        let mut env = E(HashMap::from([(
            "slots".into(),
            Value::Array(vec![Value::Int(1)]),
        )]));
        let resize = LiveParser {
            entries: vec![od(
                op::FUNC,
                "____arg",
                Some(Func::SETARRAY),
                vec![Param::Var("slots".into()), Param::Int(4)],
            )],
        };
        assert_eq!(eval(&resize, &mut env), Value::Int(4));
        assert_eq!(
            env.0["slots"],
            Value::Array(vec![
                Value::Int(1),
                Value::Int(0),
                Value::Int(0),
                Value::Int(0)
            ])
        );
    }

    #[test]
    fn delphi_dollar_hex_strings_parse_as_integers_and_compare_numerically() {
        assert_eq!(Value::Str("$FF80FF".into()).as_int(), 0x00FF_80FF);
        assert_eq!(Value::Str("-$10".into()).as_int(), -16);
        assert_eq!(Value::Str("$FF80FF".into()).as_f64(), 0x00FF_80FF as f64);
        assert_ne!(
            cmp(&Value::Str("$FF80FF".into()), &Value::Int(0)),
            std::cmp::Ordering::Equal
        );
    }

    #[test]
    fn builtin_signatures_and_missing_funcs_work_correctly() {
        let mut env = E(HashMap::new());
        // IntToStr(val, width)
        let f_pad = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::INTTOSTR),
                vec![Param::Int(87), Param::Int(3)],
            )],
        };
        assert_eq!(eval(&f_pad, &mut env), Value::Str("087".into()));
        let f_neg = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::INTTOSTR),
                vec![Param::Int(-5), Param::Int(3)],
            )],
        };
        assert_eq!(eval(&f_neg, &mut env), Value::Str("-05".into()));

        // JInsert(target, ins, pos) matches LiveMaker 3 (00001FE4.lsb:23)
        env.0.insert("読み仮名".into(), Value::Str("(あいう)".into()));
        let f_jins = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::JINSERT),
                vec![Param::Var("読み仮名".into()), Param::Str("\r\n".into()), Param::Int(4)],
            )],
        };
        assert_eq!(eval(&f_jins, &mut env), Value::Str("(あい\r\nう)".into()));
        assert_eq!(env.0["読み仮名"], Value::Str("(あい\r\nう)".into()));

        // StringReplace(s, old, new[, replace_all[, ignore_case]])
        let f_sr1 = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::STRINGREPLACE),
                vec![
                    Param::Str("ABCabc".into()),
                    Param::Str("A".into()),
                    Param::Str("X".into()),
                ],
            )],
        };
        assert_eq!(eval(&f_sr1, &mut env), Value::Str("XBCabc".into()));
        let f_sr2 = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::STRINGREPLACE),
                vec![
                    Param::Str("ABCabc".into()),
                    Param::Str("A".into()),
                    Param::Str("X".into()),
                    Param::Flag(true),
                    Param::Flag(true),
                ],
            )],
        };
        assert_eq!(eval(&f_sr2, &mut env), Value::Str("XBCXbc".into()));

        // IndexOfStr(arr, needle[, case_sensitive=true[, partial=false]])
        env.0.insert(
            "arr".into(),
            Value::Array(vec![Value::Str("Alpha".into()), Value::Str("BetaItem".into())]),
        );
        let f_idx_cs = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::INDEXOFSTR),
                vec![Param::Var("arr".into()), Param::Str("alpha".into())],
            )],
        };
        assert_eq!(eval(&f_idx_cs, &mut env), Value::Int(-1));
        let f_idx_ci = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::INDEXOFSTR),
                vec![
                    Param::Var("arr".into()),
                    Param::Str("alpha".into()),
                    Param::Flag(false),
                ],
            )],
        };
        assert_eq!(eval(&f_idx_ci, &mut env), Value::Int(0));
        let f_idx_part = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::INDEXOFSTR),
                vec![
                    Param::Var("arr".into()),
                    Param::Str("item".into()),
                    Param::Flag(false),
                    Param::Flag(true),
                ],
            )],
        };
        assert_eq!(eval(&f_idx_part, &mut env), Value::Int(1));

        // DeleteArray(arr, idx, count)
        env.0.insert(
            "da".into(),
            Value::Array(vec![Value::Int(0), Value::Int(1), Value::Int(2), Value::Int(3)]),
        );
        let f_del = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::DELETEARRAY),
                vec![Param::Var("da".into()), Param::Int(1), Param::Int(2)],
            )],
        };
        assert_eq!(eval(&f_del, &mut env), Value::Int(2));
        assert_eq!(
            env.0["da"],
            Value::Array(vec![Value::Int(0), Value::Int(3)])
        );

        // CopyMem(dst, src)
        let f_cp = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::COPYMEM),
                vec![Param::Var("copied".into()), Param::Var("da".into())],
            )],
        };
        eval(&f_cp, &mut env);
        assert_eq!(env.0["copied"], env.0["da"]);

        // EncodeDate / EncodeTime (Delphi TDateTime epoch 1899-12-30)
        let f_date = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::ENCODEDATE),
                vec![Param::Int(2002), Param::Int(8), Param::Int(10)],
            )],
        };
        assert_eq!(eval(&f_date, &mut env), Value::Float(37478.0));
        let f_time = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::ENCODETIME),
                vec![Param::Int(12), Param::Int(0), Param::Int(0)],
            )],
        };
        assert_eq!(eval(&f_time, &mut env), Value::Float(0.5));

        // HanToZen
        let f_hz = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::HANTOZEN),
                vec![Param::Str("今日は2月15日だ! ｶﾞｷﾞﾊﾟｳﾞ".into())],
            )],
        };
        assert_eq!(
            eval(&f_hz, &mut env),
            Value::Str("今日は２月１５日だ！\u{3000}ガギパヴ".into())
        );

        // General Calc() parser: literals, arithmetic, builtins, arrays
        env.0.insert("EXP".into(), Value::Int(50));
        let c1 = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::CALC),
                vec![Param::Str("vol = 500".into())],
            )],
        };
        assert_eq!(eval(&c1, &mut env), Value::Int(500));
        assert_eq!(env.0["vol"], Value::Int(500));

        let c2 = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::CALC),
                vec![Param::Str("@Result = (1 + EXP / 10) * 2".into())],
            )],
        };
        assert_eq!(eval(&c2, &mut env), Value::Int(12));
        assert_eq!(env.0["@Result"], Value::Int(12));

        let c3 = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::CALC),
                vec![Param::Str("label = \"No.\" ++ IntToStr(7, 2)".into())],
            )],
        };
        assert_eq!(eval(&c3, &mut env), Value::Str("No.07".into()));
        assert_eq!(env.0["label"], Value::Str("No.07".into()));
    }

    #[test]
    fn sjis_string_ops_preserve_utf8_simplified_chinese_without_entity_mojibake() {
        let prev = crate::util::text_encoding();
        crate::util::set_text_encoding(crate::util::TextEncoding::Sjis);

        let text = "【Retrom实测】鲷鱼烧·邋遢·骤";
        assert_eq!(super::fix_str_sjis(text), text);
        assert_eq!(super::fix_str_sjis(&format!("{text}\u{FFFD}")), text);

        // Copy first 14 DBCS columns: 【(2) + Retrom(6) + 实(2) + 测(2) + 】(2) = 14.
        let copied = super::sjis_copy(text, 1, Some(14));
        assert_eq!(copied, "【Retrom实测】");
        assert!(!copied.contains("&#"));

        // Copy tail after column 14 -> "鲷鱼烧·邋遢·骤".
        let tail = super::sjis_copy(text, 15, None);
        assert_eq!(tail, "鲷鱼烧·邋遢·骤");
        assert!(!tail.contains("&#"));

        // Delete & Insert stay valid UTF-8 with zero HTML numeric entities.
        let deleted = super::sjis_delete(text, 1, Some(14));
        assert_eq!(deleted, "鲷鱼烧·邋遢·骤");
        let inserted = super::sjis_insert("鲷鱼烧", "【实测】", 1);
        assert_eq!(inserted, "【实测】鲷鱼烧");

        // Length returns DBCS column length (not inflated &#NNNNN; byte count).
        let mut env = E(HashMap::new());
        let len_expr = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::LENGTH),
                vec![Param::Str(text.into())],
            )],
        };
        // 6 ASCII chars * 1 + 12 non-ASCII chars * 2 = 30.
        assert_eq!(eval(&len_expr, &mut env), Value::Int(30));

        crate::util::set_text_encoding(prev);
    }

    #[test]
    fn calc_parser_handles_multidim_and_nested_comma_subscripts() {
        let mut env = E(HashMap::new());
        // party[2, 1] == 3
        let mut party = Value::Empty;
        set_nested_array(&mut party, &[2, 1], Value::Int(3));
        env.0.insert("パーティ管理".into(), party);
        // table[3, 4] == "グラフィック\\UI\\p1.gal"
        let mut table = Value::Empty;
        set_nested_array(
            &mut table,
            &[3, 4],
            Value::Str("グラフィック\\UI\\p1.gal".into()),
        );
        // mixed 3D: table[1, 2][3] == "deep"
        set_nested_array(&mut table, &[1, 2, 3], Value::Str("deep".into()));
        env.0.insert("戦闘汎用".into(), table);

        assert_eq!(
            eval_calc_expression("パーティ管理[2, 1]", &mut env),
            Some(Value::Int(3))
        );
        assert_eq!(
            eval_calc_expression("戦闘汎用[パーティ管理[2,1],4]", &mut env),
            Some(Value::Str("グラフィック\\UI\\p1.gal".into()))
        );
        assert_eq!(
            eval_calc_expression("戦闘汎用[1,2][3]", &mut env),
            Some(Value::Str("deep".into()))
        );
        assert_eq!(
            eval_calc_expression("戦闘汎用[1, 2] = 'ok'", &mut env),
            Some(Value::Str("ok".into()))
        );
        assert_eq!(
            eval_calc_expression("戦闘汎用[1, 2]", &mut env),
            Some(Value::Str("ok".into()))
        );
    }

    #[test]
    fn chr_and_combostr_decode_cp932_multibyte_sequences_for_calc() {
        let mut env = E(HashMap::new());
        // CP932 bytes for "戦闘_HP[前衛キャラ番号]":
        // '戦'=[144,237], '闘'=[147,172 (0xAC halfwidth-kana range!)], 'ー'=[129,91 (0x5B ASCII '[')]
        let bytes = encoding_rs::SHIFT_JIS.encode("戦闘_HP[前衛キャラ番号]").0;
        let mut rebuilt = Value::Str(String::new());
        for &b in bytes.as_ref() {
            let chr_lp = LiveParser {
                entries: vec![od(
                    op::FUNC,
                    "____c",
                    Some(Func::CHR),
                    vec![Param::Int(i32::from(b))],
                )],
            };
            let ch = eval(&chr_lp, &mut env);
            let cat_lp = LiveParser {
                entries: vec![od(
                    op::COMBOSTR,
                    "____r",
                    None,
                    vec![Param::Str(rebuilt.as_str()), Param::Str(ch.as_str())],
                )],
            };
            rebuilt = eval(&cat_lp, &mut env);
        }
        assert_eq!(rebuilt, Value::Str("戦闘_HP[前衛キャラ番号]".into()));

        // Also test Shift-JIS char with ASCII trail byte ('ー' = 0x81, 0x5B) and standalone halfwidth kana.
        let dash = concat_legacy_strings(&chr_legacy_byte(0x81), &chr_legacy_byte(0x5b));
        assert_eq!(dash, "ー");
        assert_eq!(chr_legacy_byte(0xac), "ｬ");

        // Verify Calc() evaluates the decoded expression against array state.
        env.0.insert("前衛キャラ番号".into(), Value::Int(1));
        env.0.insert(
            "戦闘_HP".into(),
            Value::Array(vec![Value::Int(0), Value::Int(345)]),
        );
        let calc_lp = LiveParser {
            entries: vec![od(
                op::FUNC,
                "r",
                Some(Func::CALC),
                vec![Param::Str(format!("@Result = {}", rebuilt.as_str()))],
            )],
        };
        assert_eq!(eval(&calc_lp, &mut env), Value::Int(345));
        assert_eq!(env.0["@Result"], Value::Int(345));
    }
}
