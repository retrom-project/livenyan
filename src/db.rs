//! Tablas en memoria para las funciones DB* de LiveMaker.
//!
//! Firmas según `docs/livenovel/calc.html`.

use crate::lsb::expr::Value;
use crate::lsb::names::Func;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct Table {
    pub fields: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub recno: usize,
    pub is_status: bool,
}

fn value_list(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(items) => items.clone(),
        other => vec![other.clone()],
    }
}

fn cell_matches(cell: &str, needle: &str, ignore_case: bool, partial: bool) -> bool {
    if ignore_case {
        let cell_l = cell.to_lowercase();
        let needle_l = needle.to_lowercase();
        if partial {
            cell_l.contains(&needle_l)
        } else {
            cell_l == needle_l
        }
    } else if partial {
        cell.contains(needle)
    } else {
        cell == needle
    }
}

impl Table {
    fn col(&mut self, f: &str) -> usize {
        match self.fields.iter().position(|x| x.eq_ignore_ascii_case(f)) {
            Some(i) => i,
            None => {
                self.fields.push(f.to_string());
                for r in &mut self.rows {
                    r.push(Value::Empty);
                }
                self.fields.len() - 1
            }
        }
    }
    fn try_get(&self, row: usize, f: &str) -> Option<Value> {
        let c = self.fields.iter().position(|x| x.eq_ignore_ascii_case(f))?;
        self.rows.get(row).and_then(|r| r.get(c)).cloned()
    }
    fn get(&self, row: usize, f: &str) -> Value {
        self.try_get(row, f).unwrap_or_default()
    }
    fn set(&mut self, row: usize, f: &str, v: Value) {
        let c = self.col(f);
        let n = self.fields.len();
        if row >= self.rows.len() {
            self.rows.resize(row + 1, vec![Value::Empty; n]);
        }
        self.rows[row][c] = v;
    }
    fn row_matches(
        &self,
        row: usize,
        fields: &[Value],
        vals: &[Value],
        ignore_case: bool,
        partial: bool,
    ) -> bool {
        if fields.is_empty() {
            return true;
        }
        let count = fields.len().min(vals.len());
        if count == 0 {
            return false;
        }
        for i in 0..count {
            let field = fields[i].as_str();
            let expected = vals[i].as_str();
            let actual = self.get(row, &field).as_str();
            if !cell_matches(&actual, &expected, ignore_case, partial) {
                return false;
            }
        }
        true
    }
    fn locate(
        &self,
        cond_fields: &Value,
        cond_vals: &Value,
        ignore_case: bool,
        partial: bool,
    ) -> Option<usize> {
        let fields = value_list(cond_fields);
        let vals = value_list(cond_vals);
        (0..self.rows.len()).find(|&r| self.row_matches(r, &fields, &vals, ignore_case, partial))
    }
}

#[derive(Debug, Default)]
pub struct Db {
    pub tables: BTreeMap<String, Table>,
    pub active: String,
}

fn typed(f: u8, v: Value) -> Value {
    match f {
        Func::DBGETINT | Func::DBDIRECTGETINT => Value::Int(v.as_int()),
        Func::DBGETFLOAT | Func::DBDIRECTGETFLOAT => Value::Float(v.as_f64()),
        Func::DBGETBOOL | Func::DBDIRECTGETBOOL => Value::Bool(db_bool(&v)),
        _ => Value::Str(v.as_str()),
    }
}

fn db_bool(value: &Value) -> bool {
    if let Value::Str(text) = value {
        match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => return true,
            "false" | "0" => return false,
            _ => {}
        }
    }
    value.truthy()
}

/// LiveMaker TSV text fields encode line breaks as literal `\n` and escaped
/// backslashes as `\\`, while single-backslash Windows asset paths inside TSV
/// tables (e.g. `グラフィック\new.gal`) must preserve `\n` verbatim.
fn unescape_tsv_cell(cell: &str) -> String {
    if !cell.contains('\\') {
        return cell.to_string();
    }
    let lower = cell.to_ascii_lowercase();
    let looks_like_asset_path = [
        ".gal", ".ogg", ".wav", ".mp3", ".mid", ".midi", ".lcm", ".lmt", ".lsb", ".lpm", ".imp",
        ".wmv", ".avi", ".mpg", ".mpeg", ".mp4", ".png", ".bmp", ".jpg", ".jpeg", ".txt", ".tsv",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext));
    let mut out = String::with_capacity(cell.len());
    let mut chars = cell.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('\\') => {
                    chars.next();
                    out.push('\\');
                }
                Some('n') if !looks_like_asset_path => {
                    chars.next();
                    out.push('\n');
                }
                _ => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

impl Db {
    fn target_table_name(&self, a: &[Value]) -> String {
        let name = a.first().map(|v| v.as_str()).unwrap_or_default();
        if name.is_empty() {
            self.active.clone()
        } else {
            name
        }
    }

    /// Carga TSV: primera línea = especificaciones `nombre tipo [ancho]`.
    pub fn load_tsv(&mut self, table: &str, text: &str) -> usize {
        let t = self.tables.entry(table.to_string()).or_default();
        let mut lines = text.lines().filter(|l| !l.is_empty());
        if t.fields.is_empty()
            && let Some(h) = lines.next()
        {
            t.fields = h
                .split('\t')
                .map(|spec| {
                    spec.split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_string()
                })
                .collect();
        }
        for l in lines {
            let mut row: Vec<Value> = l
                .split('\t')
                .map(|s| Value::Str(unescape_tsv_cell(s)))
                .collect();
            row.resize(t.fields.len(), Value::Empty);
            t.rows.push(row);
        }
        t.recno = 0;
        t.rows.len()
    }

    pub fn table_at(&self, index: usize) -> Option<(&str, bool)> {
        self.tables
            .iter()
            .nth(index)
            .map(|(name, tb)| (name.as_str(), tb.is_status))
    }

    /// Ejecuta una función DB*. `load` lee un fichero del juego (para DBLoadTsvFile).
    pub fn call(
        &mut self,
        f: u8,
        a: &[Value],
        load: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Value> {
        let s = |v: &[Value], i: usize| v.get(i).map(|x| x.as_str()).unwrap_or_default();
        let n = |v: &[Value], i: usize| v.get(i).map(|x| x.as_int()).unwrap_or(0);
        let b = |v: &[Value], i: usize| v.get(i).is_some_and(db_bool);
        Some(match f {
            Func::DBCREATETABLE => {
                let name = s(a, 0);
                let is_status = b(a, 1);
                self.tables.insert(
                    name.clone(),
                    Table {
                        is_status,
                        ..Table::default()
                    },
                );
                self.active = name;
                Value::Bool(true)
            }
            Func::DBDELETETABLE => {
                let name = self.target_table_name(a);
                let removed = self.tables.remove(&name).is_some();
                if self.active == name {
                    self.active.clear();
                }
                Value::Bool(removed)
            }
            Func::DBCLEARTABLE => {
                self.tables.clear();
                self.active.clear();
                Value::Bool(true)
            }
            Func::DBSETACTIVE => {
                let name = s(a, 0);
                if self.tables.contains_key(&name) {
                    self.active = name;
                    Value::Bool(true)
                } else {
                    Value::Bool(false)
                }
            }
            Func::DBGETACTIVE => Value::Str(self.active.clone()),
            Func::DBGETTABLECOUNT => Value::Int(self.tables.len() as i64),
            Func::DBGETTABLE => Value::Str(
                self.tables
                    .keys()
                    .nth(n(a, 0).max(0) as usize)
                    .cloned()
                    .unwrap_or_default(),
            ),
            Func::DBRECORDCOUNT => {
                let name = self.target_table_name(a);
                match self.tables.get(&name) {
                    Some(tb) => Value::Int(tb.rows.len() as i64),
                    None => Value::Int(-1),
                }
            }
            Func::DBGETRECNO => {
                let name = self.target_table_name(a);
                match self.tables.get(&name) {
                    Some(tb) => Value::Int(tb.recno.min(tb.rows.len()) as i64),
                    None => Value::Int(-1),
                }
            }
            Func::DBCLEARRECORD => {
                let name = self.target_table_name(a);
                if let Some(tb) = self.tables.get_mut(&name) {
                    tb.rows.clear();
                    tb.recno = 0;
                    Value::Bool(true)
                } else {
                    Value::Bool(false)
                }
            }
            Func::DBCOPYTABLE => {
                let dst_name = s(a, 0);
                let Some(src) = self.tables.get(&self.active).cloned() else {
                    return Some(Value::Bool(false));
                };
                let mut dst = Table {
                    fields: src.fields.clone(),
                    rows: Vec::new(),
                    recno: 0,
                    is_status: src.is_status,
                };
                if a.len() >= 3 {
                    let fields = value_list(&a[1]);
                    let vals = value_list(&a[2]);
                    let ignore_case = b(a, 3);
                    let partial = b(a, 4);
                    for (idx, row) in src.rows.iter().enumerate() {
                        if src.row_matches(idx, &fields, &vals, ignore_case, partial) {
                            dst.rows.push(row.clone());
                        }
                    }
                } else {
                    dst.rows = src.rows;
                }
                self.tables.insert(dst_name, dst);
                Value::Bool(true)
            }
            Func::DBINSERTTABLE => {
                let src_name = s(a, 0);
                let Some(src) = self.tables.get(&src_name).cloned() else {
                    return Some(Value::Bool(false));
                };
                let Some(dst) = self.tables.get_mut(&self.active) else {
                    return Some(Value::Bool(false));
                };
                if dst.fields.is_empty() {
                    dst.fields = src.fields.clone();
                }
                let filter = if a.len() >= 3 {
                    Some((value_list(&a[1]), value_list(&a[2]), b(a, 3), b(a, 4)))
                } else {
                    None
                };
                for idx in 0..src.rows.len() {
                    if let Some((ref fields, ref vals, ic, partial)) = filter
                        && !src.row_matches(idx, fields, vals, ic, partial)
                    {
                        continue;
                    }
                    let new_row = dst.rows.len();
                    dst.rows.push(vec![Value::Empty; dst.fields.len()]);
                    for (ci, field) in src.fields.iter().enumerate() {
                        if let Some(val) = src.rows[idx].get(ci) {
                            dst.set(new_row, field, val.clone());
                        }
                    }
                }
                Value::Bool(true)
            }
            Func::DBCOPY => {
                let dst_name = s(a, 0);
                let Some(src) = self.tables.get(&self.active) else {
                    return Some(Value::Bool(false));
                };
                if src.recno >= src.rows.len() {
                    return Some(Value::Bool(false));
                }
                let row_pairs: Vec<(String, Value)> = src
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, name)| {
                        (
                            name.clone(),
                            src.rows[src.recno].get(i).cloned().unwrap_or_default(),
                        )
                    })
                    .collect();
                let Some(dst) = self.tables.get_mut(&dst_name) else {
                    return Some(Value::Bool(false));
                };
                let new_row = dst.rows.len();
                dst.rows.push(vec![Value::Empty; dst.fields.len()]);
                for (field, val) in row_pairs {
                    dst.set(new_row, &field, val);
                }
                dst.recno = new_row;
                Value::Bool(true)
            }
            Func::DBLOADTSVFILE => {
                let (t, file) = if a.len() >= 2 && self.tables.contains_key(&s(a, 0)) {
                    (s(a, 0), s(a, 1))
                } else {
                    (self.active.clone(), s(a, 0))
                };
                match load(&file) {
                    Some(text) => {
                        self.load_tsv(&t, &text);
                        Value::Bool(true)
                    }
                    None => Value::Bool(false),
                }
            }
            // DBDirectGet*(table, condField, condVal, ignoreCase, partial, targetField, defaultVal)
            Func::DBDIRECTGETINT
            | Func::DBDIRECTGETFLOAT
            | Func::DBDIRECTGETBOOL
            | Func::DBDIRECTGETSTR => {
                let table_name = s(a, 0);
                let default_val = a.get(6).cloned().unwrap_or_default();
                let Some(tb) = self.tables.get(&table_name) else {
                    return Some(typed(f, default_val));
                };
                if a.len() >= 6 {
                    let ignore_case = b(a, 3);
                    let partial = b(a, 4);
                    let target_field = s(a, 5);
                    if let Some(row) = tb.locate(&a[1], &a[2], ignore_case, partial)
                        && let Some(val) = tb.try_get(row, &target_field)
                    {
                        typed(f, val)
                    } else {
                        typed(f, default_val)
                    }
                } else {
                    typed(f, tb.get(n(a, 2).max(0) as usize, &s(a, 1)))
                }
            }
            // DBDirectSet*(table, condField, condVal, ignoreCase, partial, targetField, value)
            Func::DBDIRECTSETINT
            | Func::DBDIRECTSETFLOAT
            | Func::DBDIRECTSETBOOL
            | Func::DBDIRECTSETSTR => {
                let table_name = s(a, 0);
                let Some(tb) = self.tables.get_mut(&table_name) else {
                    return Some(Value::Bool(false));
                };
                if a.len() >= 7 {
                    let ignore_case = b(a, 3);
                    let partial = b(a, 4);
                    let target_field = s(a, 5);
                    if let Some(row) = tb.locate(&a[1], &a[2], ignore_case, partial) {
                        tb.set(row, &target_field, a[6].clone());
                        Value::Bool(true)
                    } else {
                        Value::Bool(false)
                    }
                } else {
                    tb.set(
                        n(a, 2).max(0) as usize,
                        &s(a, 1),
                        a.get(3).cloned().unwrap_or_default(),
                    );
                    Value::Bool(true)
                }
            }
            _ => {
                let active = self.active.clone();
                let tb = self.tables.entry(active).or_default();
                match f {
                    Func::DBADDFIELD => {
                        tb.col(&s(a, 0));
                        Value::Bool(true)
                    }
                    Func::DBSETRECNO => {
                        let idx = n(a, 0);
                        if idx >= 0 && (idx as usize) < tb.rows.len() {
                            tb.recno = idx as usize;
                            Value::Bool(true)
                        } else {
                            Value::Bool(false)
                        }
                    }
                    Func::DBINSERT => {
                        let mut row = vec![Value::Empty; tb.fields.len()];
                        for (i, val) in a.iter().enumerate() {
                            if i < row.len() {
                                row[i] = val.clone();
                            }
                        }
                        tb.rows.push(row);
                        tb.recno = tb.rows.len() - 1;
                        Value::Bool(true)
                    }
                    Func::DBDELETE => {
                        if tb.recno < tb.rows.len() {
                            tb.rows.remove(tb.recno);
                            if tb.recno >= tb.rows.len() && !tb.rows.is_empty() {
                                tb.recno = tb.rows.len() - 1;
                            }
                            Value::Bool(true)
                        } else {
                            Value::Bool(false)
                        }
                    }
                    Func::DBGETINT | Func::DBGETFLOAT | Func::DBGETBOOL | Func::DBGETSTR => {
                        typed(f, tb.get(tb.recno, &s(a, 0)))
                    }
                    Func::DBSETINT | Func::DBSETFLOAT | Func::DBSETBOOL | Func::DBSETSTR => {
                        if tb.recno < tb.rows.len() {
                            let rn = tb.recno;
                            tb.set(rn, &s(a, 0), a.get(1).cloned().unwrap_or_default());
                            Value::Bool(true)
                        } else {
                            Value::Bool(false)
                        }
                    }
                    Func::DBFINDFIRST => {
                        if tb.rows.is_empty() {
                            Value::Bool(false)
                        } else {
                            tb.recno = 0;
                            Value::Bool(true)
                        }
                    }
                    Func::DBFINDLAST => {
                        if tb.rows.is_empty() {
                            Value::Bool(false)
                        } else {
                            tb.recno = tb.rows.len() - 1;
                            Value::Bool(true)
                        }
                    }
                    Func::DBFINDNEXT => {
                        if tb.recno + 1 < tb.rows.len() {
                            tb.recno += 1;
                            Value::Bool(true)
                        } else {
                            tb.recno = tb.rows.len();
                            Value::Bool(false)
                        }
                    }
                    Func::DBFINDPRIOR => {
                        if tb.recno > 0 && !tb.rows.is_empty() {
                            tb.recno -= 1;
                            Value::Bool(true)
                        } else {
                            Value::Bool(false)
                        }
                    }
                    Func::DBLOCATE => {
                        let fields = a.first().cloned().unwrap_or_default();
                        let vals = a.get(1).cloned().unwrap_or_default();
                        let ignore_case = b(a, 2);
                        let partial = b(a, 3);
                        if let Some(row) = tb.locate(&fields, &vals, ignore_case, partial) {
                            tb.recno = row;
                            Value::Bool(true)
                        } else {
                            Value::Bool(false)
                        }
                    }
                    Func::DBSORT => {
                        let keys: Vec<usize> = a
                            .first()
                            .map(value_list)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|v| tb.col(&v.as_str()))
                            .collect();
                        let revs: Vec<bool> = a
                            .get(1)
                            .map(value_list)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|v| db_bool(&v))
                            .collect();
                        tb.rows.sort_by(|x, y| {
                            for (ki, &c) in keys.iter().enumerate() {
                                let (a, b) = (&x[c], &y[c]);
                                let mut ord = if matches!(a, Value::Int(_) | Value::Float(_))
                                    || (a.as_str().parse::<f64>().is_ok()
                                        && b.as_str().parse::<f64>().is_ok())
                                {
                                    a.as_f64()
                                        .partial_cmp(&b.as_f64())
                                        .unwrap_or(std::cmp::Ordering::Equal)
                                } else {
                                    a.as_str().cmp(&b.as_str())
                                };
                                if revs.get(ki).copied().unwrap_or(false) {
                                    ord = ord.reverse();
                                }
                                if ord != std::cmp::Ordering::Equal {
                                    return ord;
                                }
                            }
                            std::cmp::Ordering::Equal
                        });
                        Value::Bool(true)
                    }
                    _ => return None,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tsv_locate_cursor_and_direct_get() {
        let mut db = Db::default();
        let load = |_: &str| Some("id\tname\tdesc\n1\ta\tfirst\n2\tb\tsecond\n".to_string());
        db.call(Func::DBCREATETABLE, &[Value::Str("t".into())], &load);
        assert_eq!(
            db.call(Func::DBLOADTSVFILE, &[Value::Str("x.tsv".into())], &load),
            Some(Value::Bool(true))
        );
        assert_eq!(db.call(Func::DBRECORDCOUNT, &[], &load), Some(Value::Int(2)));
        assert_eq!(db.call(Func::DBFINDFIRST, &[], &load), Some(Value::Bool(true)));
        assert_eq!(db.call(Func::DBGETRECNO, &[], &load), Some(Value::Int(0)));
        assert_eq!(db.call(Func::DBFINDNEXT, &[], &load), Some(Value::Bool(true)));
        assert_eq!(db.call(Func::DBGETRECNO, &[], &load), Some(Value::Int(1)));
        assert_eq!(db.call(Func::DBFINDNEXT, &[], &load), Some(Value::Bool(false)));
        assert_eq!(db.call(Func::DBGETRECNO, &[], &load), Some(Value::Int(2)));
        assert_eq!(db.call(Func::DBFINDPRIOR, &[], &load), Some(Value::Bool(true)));
        assert_eq!(db.call(Func::DBGETRECNO, &[], &load), Some(Value::Int(1)));
        assert_eq!(db.call(Func::DBFINDPRIOR, &[], &load), Some(Value::Bool(true)));
        assert_eq!(db.call(Func::DBGETRECNO, &[], &load), Some(Value::Int(0)));

        assert_eq!(
            db.call(
                Func::DBLOCATE,
                &[Value::Str("name".into()), Value::Str("b".into())],
                &load
            ),
            Some(Value::Bool(true))
        );
        assert_eq!(
            db.call(Func::DBGETINT, &[Value::Str("id".into())], &load),
            Some(Value::Int(2))
        );
        assert_eq!(
            db.call(
                Func::DBLOCATE,
                &[Value::Str("name".into()), Value::Str("missing".into())],
                &load
            ),
            Some(Value::Bool(false))
        );
        assert_eq!(
            db.call(
                Func::DBDIRECTGETSTR,
                &[
                    Value::Str("t".into()),
                    Value::Str("name".into()),
                    Value::Str("b".into()),
                    Value::Bool(false),
                    Value::Bool(false),
                    Value::Str("desc".into()),
                    Value::Str("fallback".into()),
                ],
                &load
            ),
            Some(Value::Str("second".into()))
        );
        assert_eq!(
            db.call(
                Func::DBDIRECTGETSTR,
                &[
                    Value::Str("t".into()),
                    Value::Str("name".into()),
                    Value::Str("nope".into()),
                    Value::Bool(false),
                    Value::Bool(false),
                    Value::Str("desc".into()),
                    Value::Str("fallback".into()),
                ],
                &load
            ),
            Some(Value::Str("fallback".into()))
        );
        // Missing target column must also return default value (e.g. "NG").
        assert_eq!(
            db.call(
                Func::DBDIRECTGETSTR,
                &[
                    Value::Str("t".into()),
                    Value::Str("name".into()),
                    Value::Str("b".into()),
                    Value::Bool(true),
                    Value::Bool(false),
                    Value::Str("missing_col".into()),
                    Value::Str("NG".into()),
                ],
                &load
            ),
            Some(Value::Str("NG".into()))
        );
        assert_eq!(
            db.call(
                Func::DBCOPYTABLE,
                &[
                    Value::Str("filtered".into()),
                    Value::Str("name".into()),
                    Value::Str("b".into()),
                    Value::Bool(false),
                    Value::Bool(false),
                ],
                &load
            ),
            Some(Value::Bool(true))
        );
        assert_eq!(
            db.call(Func::DBRECORDCOUNT, &[Value::Str("filtered".into())], &load),
            Some(Value::Int(1))
        );
    }

    #[test]
    fn load_tsv_unescapes_newlines_without_corrupting_asset_paths() {
        let mut db = Db::default();
        db.load_tsv(
            "notice",
            "No\t内容 cha 500\t画像\r\n0\tline1\\nline2\\nline3\tグラフィック\\new.gal\r\n",
        );
        assert_eq!(
            db.tables["notice"].get(0, "内容"),
            Value::Str("line1\nline2\nline3".into())
        );
        assert_eq!(
            db.tables["notice"].get(0, "画像"),
            Value::Str("グラフィック\\new.gal".into())
        );
    }

    #[test]
    fn load_tsv_collapses_escaped_double_backslashes_in_paths_and_text() {
        let mut db = Db::default();
        db.load_tsv(
            "enshuthu",
            "id\tse\tanim\tnote\r\n1\tサウンド\\\\SE2\\\\new.ogg\tグラフィック\\\\UI\\\\waza10.lcm\tfoo\\\\nbar\\nbaz\r\n",
        );
        assert_eq!(
            db.tables["enshuthu"].get(0, "se"),
            Value::Str("サウンド\\SE2\\new.ogg".into())
        );
        assert_eq!(
            db.tables["enshuthu"].get(0, "anim"),
            Value::Str("グラフィック\\UI\\waza10.lcm".into())
        );
        assert_eq!(
            db.tables["enshuthu"].get(0, "note"),
            Value::Str("foo\\nbar\nbaz".into())
        );
    }
}
