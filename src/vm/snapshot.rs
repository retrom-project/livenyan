//! Full VM state snapshot serialization for `GameSave` / `GameLoad`.
//!
//! Captures call frames, scene objects (including `TextIns` playback & `back` surface),
//! cabinets, `PrevMenu` flags, variables (including arrays), history, and audio state
//! in a compact zlib-compressed binary blob stored inside `NySave103`.

use super::{Event, Frame, HistoryEntry, MenuItemKey, PmButton, PrevMenu, State, Vm};
use crate::assets::{IMAGE_EXTS, SOUND_EXTS};
use crate::lsb::CmdType;
use crate::lsb::expr::Value;
use crate::lsb::names::Prop;
use crate::scene::{
    Anim, Kind, Obj, ObjSnapshot, Pending, Playback, Scene, SceneSnapshot, TextItem, TextStyle,
};
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};

const SNAP_MAGIC_V1: &[u8] = b"LNYM1";
const SNAP_MAGIC_V2: &[u8] = b"LNYM2";
const SNAP_MAGIC_V3: &[u8] = b"LNYM3";

struct Writer(Vec<u8>);

impl Writer {
    fn new() -> Self {
        let mut w = Self(Vec::with_capacity(4096));
        w.0.extend_from_slice(SNAP_MAGIC_V3);
        w
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        let b = s.as_bytes();
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
    }
    fn opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(v) => {
                self.u8(1);
                self.str(v);
            }
            None => self.u8(0),
        }
    }
    fn value(&mut self, v: &Value) {
        match v {
            Value::Empty => self.u8(0),
            Value::Int(i) => {
                self.u8(1);
                self.i64(*i);
            }
            Value::Float(f) => {
                self.u8(2);
                self.f64(*f);
            }
            Value::Bool(b) => {
                self.u8(3);
                self.bool(*b);
            }
            Value::Str(s) => {
                self.u8(4);
                self.str(s);
            }
            Value::Array(items) => {
                self.u8(5);
                self.u32(items.len() as u32);
                for item in items {
                    self.value(item);
                }
            }
        }
    }
    fn val_map(&mut self, map: &HashMap<String, Value>) {
        self.u32(map.len() as u32);
        for (k, v) in map {
            self.str(k);
            self.value(v);
        }
    }
    fn prop_map(&mut self, map: &HashMap<u8, Value>) {
        self.u32(map.len() as u32);
        for (&k, v) in map {
            self.u8(k);
            self.value(v);
        }
    }
    fn kind(&mut self, k: Kind) {
        match k {
            Kind::Image => self.u8(1),
            Kind::Message => self.u8(2),
            Kind::Box => self.u8(3),
            Kind::Tile => self.u8(4),
            Kind::Button => self.u8(5),
            Kind::Slider => self.u8(6),
            Kind::Edit => self.u8(7),
            Kind::Caption => self.u8(8),
            Kind::Menu => self.u8(9),
            Kind::Movie => self.u8(10),
            Kind::Other(c) => {
                self.u8(11);
                self.u8(c);
            }
        }
    }
    fn state(&mut self, s: &State) {
        match s {
            State::Running => self.u8(0),
            State::WaitText { target } => {
                self.u8(1);
                self.str(target);
            }
            State::WaitUntil { until, skippable } => {
                self.u8(2);
                self.f64(*until);
                self.bool(*skippable);
            }
            State::Menu {
                name,
                choices,
                values,
                var,
            } => {
                self.u8(3);
                self.str(name);
                self.u32(choices.len() as u32);
                for c in choices {
                    self.str(c);
                }
                self.u32(values.len() as u32);
                for v in values {
                    self.str(v);
                }
                self.str(var);
            }
            State::Ended => self.u8(4),
        }
    }
    fn text_item(&mut self, item: &TextItem) {
        match item {
            TextItem::Char(s) => {
                self.u8(0);
                self.str(s);
            }
            TextItem::Newline => self.u8(1),
            TextItem::Image { source, align } => {
                self.u8(2);
                self.str(source);
                self.u8(*align);
            }
            TextItem::Style(style) => {
                self.u8(3);
                self.u32(style.color.unwrap_or(u32::MAX));
                self.u8(style.font_style.unwrap_or(u8::MAX));
            }
            TextItem::Ruby { base, ruby } => {
                self.u8(4);
                self.str(base);
                self.str(ruby);
            }
        }
    }
    fn pending(&mut self, p: &Pending) {
        match p {
            Pending::Clear => self.u8(0),
            Pending::Text {
                items,
                already_read,
            } => {
                self.u8(1);
                self.bool(*already_read);
                self.u32(items.len() as u32);
                for it in items {
                    self.text_item(it);
                }
            }
            Pending::Click => self.u8(2),
            Pending::Pause => self.u8(3),
            Pending::Notify(s) => {
                self.u8(4);
                self.str(s);
            }
            Pending::History {
                page,
                items,
                new_entry,
            } => {
                self.u8(5);
                self.str(page);
                self.bool(*new_entry);
                self.u32(items.len() as u32);
                for it in items {
                    self.text_item(it);
                }
            }
        }
    }
    fn obj(&mut self, o: &Obj, archived: bool, born: u64, presented: bool) {
        self.str(&o.name);
        self.kind(o.kind);
        self.u64(o.seq);
        self.prop_map(&o.props);
        self.u32(o.text.len() as u32);
        for it in &o.text {
            self.text_item(it);
        }
        self.u32(o.shown as u32);
        self.u64(o.text_rev);
        self.u32(o.frame as u32);
        self.bool(archived);
        self.u64(born);
        self.bool(presented);
        self.bool(o.placeholder);
        self.bool(o.ended_unnotified);
        self.u8(o.layer_type);
        self.bool(o.is_cinema_component);
        match &o.play {
            Some(p) => {
                self.u8(1);
                self.u32(p.plan.len() as u32);
                for item in &p.plan {
                    self.pending(item);
                }
                self.u32(p.cur.len() as u32);
                for it in &p.cur {
                    self.text_item(it);
                }
                self.u32(p.pos as u32);
                self.bool(p.waiting_click);
                self.bool(p.already_read);
                self.bool(p.click_skips_wait);
                self.str(&p.last_tag);
            }
            None => self.u8(0),
        }
        match &o.anim {
            Some(a) => {
                self.u8(1);
                self.str(&a.source);
            }
            None => self.u8(0),
        }
    }
    fn flag_map(&mut self, map: &HashMap<(String, MenuItemKey), bool>) {
        self.u32(map.len() as u32);
        for ((menu, key), &val) in map {
            self.str(menu);
            match key {
                MenuItemKey::Index(i) => {
                    self.u8(0);
                    self.i64(*i);
                }
                MenuItemKey::Name(n) => {
                    self.u8(1);
                    self.str(n);
                }
            }
            self.bool(val);
        }
    }
}

struct Reader<'a> {
    d: &'a [u8],
    p: usize,
    version: u8,
}

impl<'a> Reader<'a> {
    fn new(d: &'a [u8]) -> Result<Self, String> {
        if d.len() >= SNAP_MAGIC_V3.len() && &d[..SNAP_MAGIC_V3.len()] == SNAP_MAGIC_V3 {
            Ok(Self {
                d,
                p: SNAP_MAGIC_V3.len(),
                version: 3,
            })
        } else if d.len() >= SNAP_MAGIC_V2.len() && &d[..SNAP_MAGIC_V2.len()] == SNAP_MAGIC_V2 {
            Ok(Self {
                d,
                p: SNAP_MAGIC_V2.len(),
                version: 2,
            })
        } else if d.len() >= SNAP_MAGIC_V1.len() && &d[..SNAP_MAGIC_V1.len()] == SNAP_MAGIC_V1 {
            Ok(Self {
                d,
                p: SNAP_MAGIC_V1.len(),
                version: 1,
            })
        } else {
            Err("invalid snapshot magic".into())
        }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .p
            .checked_add(n)
            .filter(|&e| e <= self.d.len())
            .ok_or_else(|| "truncated snapshot".to_string())?;
        let slice = &self.d[self.p..end];
        self.p = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool, String> {
        Ok(self.u8()? != 0)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn str(&mut self) -> Result<String, String> {
        let len = self.u32()? as usize;
        let b = self.take(len)?;
        Ok(String::from_utf8_lossy(b).into_owned())
    }
    fn opt_str(&mut self) -> Result<Option<String>, String> {
        if self.u8()? == 0 {
            Ok(None)
        } else {
            Ok(Some(self.str()?))
        }
    }
    fn value(&mut self) -> Result<Value, String> {
        match self.u8()? {
            0 => Ok(Value::Empty),
            1 => Ok(Value::Int(self.i64()?)),
            2 => Ok(Value::Float(self.f64()?)),
            3 => Ok(Value::Bool(self.bool()?)),
            4 => Ok(Value::Str(self.str()?)),
            5 => {
                let n = self.u32()? as usize;
                let mut v = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    v.push(self.value()?);
                }
                Ok(Value::Array(v))
            }
            tag => Err(format!("bad Value tag {tag}")),
        }
    }
    fn val_map(&mut self) -> Result<HashMap<String, Value>, String> {
        let n = self.u32()? as usize;
        let mut map = HashMap::with_capacity(n.min(1024));
        for _ in 0..n {
            let k = self.str()?;
            let v = self.value()?;
            map.insert(k, v);
        }
        Ok(map)
    }
    fn prop_map(&mut self) -> Result<HashMap<u8, Value>, String> {
        let n = self.u32()? as usize;
        let mut map = HashMap::with_capacity(n.min(128));
        for _ in 0..n {
            let k = self.u8()?;
            let v = self.value()?;
            map.insert(k, v);
        }
        Ok(map)
    }
    fn kind(&mut self) -> Result<Kind, String> {
        match self.u8()? {
            1 => Ok(Kind::Image),
            2 => Ok(Kind::Message),
            3 => Ok(Kind::Box),
            4 => Ok(Kind::Tile),
            5 => Ok(Kind::Button),
            6 => Ok(Kind::Slider),
            7 => Ok(Kind::Edit),
            8 => Ok(Kind::Caption),
            9 => Ok(Kind::Menu),
            10 => Ok(Kind::Movie),
            11 => Ok(Kind::Other(self.u8()?)),
            tag => Err(format!("bad Kind tag {tag}")),
        }
    }
    fn state(&mut self) -> Result<State, String> {
        match self.u8()? {
            0 => Ok(State::Running),
            1 => Ok(State::WaitText {
                target: self.str()?,
            }),
            2 => Ok(State::WaitUntil {
                until: self.f64()?,
                skippable: self.bool()?,
            }),
            3 => {
                let name = self.str()?;
                let cn = self.u32()? as usize;
                let mut choices = Vec::with_capacity(cn.min(256));
                for _ in 0..cn {
                    choices.push(self.str()?);
                }
                let vn = self.u32()? as usize;
                let mut values = Vec::with_capacity(vn.min(256));
                for _ in 0..vn {
                    values.push(self.str()?);
                }
                let var = self.str()?;
                Ok(State::Menu {
                    name,
                    choices,
                    values,
                    var,
                })
            }
            4 => Ok(State::Ended),
            tag => Err(format!("bad State tag {tag}")),
        }
    }
    fn text_item(&mut self) -> Result<TextItem, String> {
        match self.u8()? {
            0 => Ok(TextItem::Char(self.str()?)),
            1 => Ok(TextItem::Newline),
            2 => Ok(TextItem::Image {
                source: self.str()?,
                align: self.u8()?,
            }),
            3 => {
                let c = self.u32()?;
                let s = self.u8()?;
                Ok(TextItem::Style(TextStyle {
                    color: (c != u32::MAX).then_some(c),
                    font_style: (s != u8::MAX).then_some(s),
                }))
            }
            4 => Ok(TextItem::Ruby {
                base: self.str()?,
                ruby: self.str()?,
            }),
            tag => Err(format!("bad TextItem tag {tag}")),
        }
    }
    fn pending(&mut self) -> Result<Pending, String> {
        match self.u8()? {
            0 => Ok(Pending::Clear),
            1 => {
                let already_read = self.bool()?;
                let n = self.u32()? as usize;
                let mut items = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    items.push(self.text_item()?);
                }
                Ok(Pending::Text {
                    items,
                    already_read,
                })
            }
            2 => Ok(Pending::Click),
            3 => Ok(Pending::Pause),
            4 => Ok(Pending::Notify(self.str()?)),
            5 => {
                let page = self.str()?;
                let new_entry = self.bool()?;
                let n = self.u32()? as usize;
                let mut items = Vec::with_capacity(n.min(1024));
                for _ in 0..n {
                    items.push(self.text_item()?);
                }
                Ok(Pending::History {
                    page,
                    items,
                    new_entry,
                })
            }
            tag => Err(format!("bad Pending tag {tag}")),
        }
    }
    fn obj(&mut self) -> Result<ObjSnapshot, String> {
        let name = self.str()?;
        let kind = self.kind()?;
        let seq = self.u64()?;
        let props = self.prop_map()?;
        let tn = self.u32()? as usize;
        let mut text = Vec::with_capacity(tn.min(1024));
        for _ in 0..tn {
            text.push(self.text_item()?);
        }
        let shown = self.u32()? as usize;
        let text_rev = self.u64()?;
        let frame = self.u32()? as usize;
        let archived = self.bool()?;
        let born = self.u64()?;
        let presented = self.bool()?;
        let placeholder = self.bool()?;
        let ended_unnotified = self.bool()?;
        let (layer_type, is_cinema_component) = if self.version >= 2 {
            (self.u8()?, self.bool()?)
        } else {
            let is_lcm = kind == Kind::Image
                && props.get(&Prop::SOURCE).is_some_and(|v| {
                    let s = v.as_str().to_ascii_lowercase();
                    s.ends_with(".lcm") || s.ends_with(".lmt")
                });
            let lt = if is_lcm {
                crate::scene::LayerType::Cinema as u8
            } else {
                crate::scene::LayerType::from_kind(kind)
            };
            (lt, is_lcm)
        };
        let play = if self.u8()? != 0 {
            let pn = self.u32()? as usize;
            let mut plan = VecDeque::with_capacity(pn.min(1024));
            for _ in 0..pn {
                plan.push_back(self.pending()?);
            }
            let cn = self.u32()? as usize;
            let mut cur = Vec::with_capacity(cn.min(1024));
            for _ in 0..cn {
                cur.push(self.text_item()?);
            }
            let pos = self.u32()? as usize;
            let waiting_click = self.bool()?;
            let already_read = self.bool()?;
            let click_skips_wait = self.bool()?;
            let last_tag = self.str()?;
            Some(Playback {
                plan,
                cur,
                pos,
                next: 0.0,
                waiting_click,
                already_read,
                wait_for: None,
                click_skips_wait,
                last_tag,
            })
        } else {
            None
        };
        let anim = if self.u8()? != 0 {
            Some(Anim {
                source: self.str()?,
                started: None,
            })
        } else {
            None
        };
        let mut obj = Scene::blank_obj(name, kind, seq, props);
        obj.text = text;
        obj.shown = shown;
        obj.text_rev = text_rev;
        obj.frame = frame;
        obj.play = play;
        obj.anim = anim;
        obj.placeholder = placeholder;
        obj.ended_unnotified = ended_unnotified;
        obj.layer_type = layer_type;
        obj.is_cinema_component = is_cinema_component;
        Ok(ObjSnapshot {
            obj,
            archived,
            born,
            presented,
        })
    }
    fn flag_map(&mut self) -> Result<HashMap<(String, MenuItemKey), bool>, String> {
        let n = self.u32()? as usize;
        let mut map = HashMap::with_capacity(n.min(256));
        for _ in 0..n {
            let menu = self.str()?;
            let key = match self.u8()? {
                0 => MenuItemKey::Index(self.i64()?),
                1 => MenuItemKey::Name(self.str()?),
                tag => return Err(format!("bad MenuItemKey tag {tag}")),
            };
            let val = self.bool()?;
            map.insert((menu, key), val);
        }
        Ok(map)
    }
}

impl Vm {
    pub(crate) fn encode_snapshot(&self) -> Vec<u8> {
        let mut w = Writer::new();

        // 1. Call stack
        w.u32(self.frames.len() as u32);
        for (idx, f) in self.frames.iter().enumerate() {
            w.str(&f.script.name);
            let pc = if idx + 1 == self.frames.len() {
                f.pc.saturating_add(1)
            } else {
                f.pc
            };
            w.u32(pc as u32);
            w.val_map(&f.locals);
            w.str(&f.result_var);
            w.u32(f.params.len() as u32);
            for p in &f.params {
                w.value(p);
            }
            match &f.saved_state {
                Some(s) => {
                    w.u8(1);
                    w.state(s);
                }
                None => w.u8(0),
            }
            w.opt_str(f.sender.as_deref());
            match f.event_prop {
                Some(p) => {
                    w.u8(1);
                    w.u8(p);
                }
                None => w.u8(0),
            }
            w.bool(f.auto_scrap_sender);
        }

        // 2. VM state & modal menus
        w.state(&self.state);
        w.u32(self.modal_menus.len() as u32);
        for m in &self.modal_menus {
            w.state(m);
        }

        // 3. Variables, read state, history
        w.val_map(&self.globals);
        w.u32(self.global_scopes.len() as u32);
        for (k, &sc) in &self.global_scopes {
            w.str(k);
            w.u32(sc);
        }
        w.value(&self.selected_string);
        w.str(&self.active_component);
        w.opt_str(self.last_text_target.as_deref());
        w.i64(self.history_max);
        w.u32(self.history.len() as u32);
        for h in &self.history {
            w.str(&h.page);
            w.u32(h.text.len() as u32);
            for it in &h.text {
                w.text_item(it);
            }
        }
        w.u32(self.history_formats.len() as u32);
        for (k, v) in &self.history_formats {
            w.str(k);
            w.str(v);
        }
        w.u32(self.read_texts.len() as u32);
        for (script, pc) in &self.read_texts {
            w.str(script);
            w.u32(*pc as u32);
        }

        // 4. Scene & plates
        let scene_snap = self.scene.snapshot();
        w.u64(scene_snap.cohort);
        w.u64(scene_snap.seq);
        w.prop_map(&scene_snap.root_props);
        w.u32(scene_snap.live.len() as u32);
        for item in &scene_snap.live {
            w.obj(&item.obj, item.archived, item.born, item.presented);
        }
        w.u32(scene_snap.gone.len() as u32);
        for (name, kind, props) in &scene_snap.gone {
            w.str(name);
            w.kind(*kind);
            w.prop_map(props);
        }
        w.u32(self.plates.len() as u32);
        for plate in &self.plates {
            w.u32(plate.len() as u32);
            for name in plate {
                w.str(name);
            }
        }

        // 5. Cabinets
        w.u32(self.cabinets.len() as u32);
        for (name, objs) in &self.cabinets {
            w.str(name);
            w.u32(objs.len() as u32);
            for o in objs {
                let (archived, born, presented) = Scene::obj_meta(o);
                w.obj(o, archived, born, presented);
            }
        }

        // 6. PrevMenus & item flags
        w.u32(self.prevmenus.len() as u32);
        for (name, pm) in &self.prevmenus {
            w.str(name);
            w.u32(pm.buttons.len() as u32);
            for b in &pm.buttons {
                w.i64(b.x);
                w.i64(b.y);
                w.i64(b.w);
                w.i64(b.h);
                w.str(&b.src);
                w.str(&b.src_selected);
                w.str(&b.src_disabled);
                w.str(&b.name);
                w.i64(i64::from(b.group));
            }
        }
        w.flag_map(&self.enabled);
        w.flag_map(&self.visible);
        w.flag_map(&self.selected);
        w.flag_map(&self.checked);

        // 7. PushVar / PopVar stack (LNYM3+)
        w.u32(self.var_stack.len() as u32);
        for frame in &self.var_stack {
            w.u32(frame.len() as u32);
            for (name, val) in frame {
                w.str(name);
                match val {
                    Some(v) => {
                        w.u8(1);
                        w.value(v);
                    }
                    None => w.u8(0),
                }
            }
        }

        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        let _ = enc.write_all(&w.0);
        enc.finish().unwrap_or(w.0)
    }

    pub(crate) fn restore_snapshot(&mut self, compressed: &[u8]) -> Result<(), String> {
        let mut dec = ZlibDecoder::new(compressed);
        let mut raw = Vec::new();
        dec.read_to_end(&mut raw)
            .map_err(|e| format!("snapshot decompress: {e}"))?;
        let mut r = Reader::new(&raw)?;

        // 1. Call stack
        let fn_count = r.u32()? as usize;
        let mut frames = Vec::with_capacity(fn_count.min(256));
        for _ in 0..fn_count {
            let script_name = r.str()?;
            let pc = r.u32()? as usize;
            let locals = r.val_map()?;
            let result_var = r.str()?;
            let pn = r.u32()? as usize;
            let mut params = Vec::with_capacity(pn.min(64));
            for _ in 0..pn {
                params.push(r.value()?);
            }
            let saved_state = if r.u8()? != 0 {
                Some(r.state()?)
            } else {
                None
            };
            let sender = r.opt_str()?;
            let event_prop = if r.u8()? != 0 { Some(r.u8()?) } else { None };
            let auto_scrap_sender = r.bool()?;
            let script = self
                .assets
                .script(&script_name)
                .ok_or_else(|| format!("restore script {script_name}: not found"))?;
            frames.push(Frame {
                script,
                pc,
                locals,
                result_var,
                params,
                saved_state,
                sender,
                event_prop,
                auto_scrap_sender,
                stale_pause_notify: false,
            });
        }

        // 2. State & modal menus
        let state = r.state()?;
        let mn = r.u32()? as usize;
        let mut modal_menus = Vec::with_capacity(mn.min(32));
        for _ in 0..mn {
            modal_menus.push(r.state()?);
        }

        // 3. Globals, history, read_texts
        let mut globals = r.val_map()?;
        let sn = r.u32()? as usize;
        let mut global_scopes = HashMap::with_capacity(sn.min(1024));
        for _ in 0..sn {
            let k = r.str()?;
            let sc = r.u32()?;
            global_scopes.insert(k, sc);
        }
        // Preserve live scope-3 (ステータス) globals across GameLoad.
        for (k, &sc) in &self.global_scopes {
            if sc == 3
                && let Some(live_val) = self.globals.get(k)
            {
                globals.insert(k.clone(), live_val.clone());
                global_scopes.insert(k.clone(), 3);
            }
        }
        let selected_string = r.value()?;
        let active_component = r.str()?;
        let last_text_target = r.opt_str()?;
        let history_max = r.i64()?;
        let hn = r.u32()? as usize;
        let mut history = VecDeque::with_capacity(hn.min(1024));
        for _ in 0..hn {
            let page = r.str()?;
            let tn = r.u32()? as usize;
            let mut text = Vec::with_capacity(tn.min(1024));
            for _ in 0..tn {
                text.push(r.text_item()?);
            }
            history.push_back(HistoryEntry { page, text });
        }
        let hfn = r.u32()? as usize;
        let mut history_formats = HashMap::with_capacity(hfn.min(64));
        for _ in 0..hfn {
            let k = r.str()?;
            let v = r.str()?;
            history_formats.insert(k, v);
        }
        let rn = r.u32()? as usize;
        let mut read_texts = HashSet::with_capacity(rn.min(4096));
        for _ in 0..rn {
            let script = r.str()?;
            let pc = r.u32()? as usize;
            read_texts.insert((script, pc));
        }

        // 4. Scene & plates
        let cohort = r.u64()?;
        let seq = r.u64()?;
        let root_props = r.prop_map()?;
        let ln = r.u32()? as usize;
        let mut live = Vec::with_capacity(ln.min(512));
        for _ in 0..ln {
            live.push(r.obj()?);
        }
        let gn = r.u32()? as usize;
        let mut gone = Vec::with_capacity(gn.min(512));
        for _ in 0..gn {
            let name = r.str()?;
            let kind = r.kind()?;
            let props = r.prop_map()?;
            gone.push((name, kind, props));
        }
        let pln = r.u32()? as usize;
        let mut plates = Vec::with_capacity(pln.min(64));
        for _ in 0..pln {
            let n = r.u32()? as usize;
            let mut set = HashSet::with_capacity(n.min(256));
            for _ in 0..n {
                set.insert(r.str()?);
            }
            plates.push(set);
        }

        // 5. Cabinets
        let cabn = r.u32()? as usize;
        let mut cabinets = HashMap::with_capacity(cabn.min(64));
        for _ in 0..cabn {
            let name = r.str()?;
            let on = r.u32()? as usize;
            let mut objs = Vec::with_capacity(on.min(256));
            for _ in 0..on {
                let snap = r.obj()?;
                objs.push(Scene::obj_with_meta(
                    snap.obj,
                    snap.archived,
                    snap.born,
                    snap.presented,
                ));
            }
            cabinets.insert(name, objs);
        }

        // 6. PrevMenus & flags
        let pmn = r.u32()? as usize;
        let mut prevmenus = HashMap::with_capacity(pmn.min(64));
        for _ in 0..pmn {
            let name = r.str()?;
            let bn = r.u32()? as usize;
            let mut buttons = Vec::with_capacity(bn.min(128));
            for _ in 0..bn {
                buttons.push(PmButton {
                    x: r.i64()?,
                    y: r.i64()?,
                    w: r.i64()?,
                    h: r.i64()?,
                    src: r.str()?,
                    src_selected: r.str()?,
                    src_disabled: r.str()?,
                    name: r.str()?,
                    group: r.i64()? as i32,
                });
            }
            prevmenus.insert(
                name,
                PrevMenu {
                    buttons,
                    hover: None,
                },
            );
        }
        let enabled = r.flag_map()?;
        let visible = r.flag_map()?;
        let selected = r.flag_map()?;
        let checked = r.flag_map()?;
        let mut var_stack = Vec::new();
        if r.version >= 3 {
            let stack_len = r.u32()? as usize;
            var_stack.reserve(stack_len.min(256));
            for _ in 0..stack_len {
                let frame_len = r.u32()? as usize;
                let mut frame = Vec::with_capacity(frame_len.min(256));
                for _ in 0..frame_len {
                    let name = r.str()?;
                    let val = if r.u8()? != 0 {
                        Some(r.value()?)
                    } else {
                        None
                    };
                    frame.push((name, val));
                }
                var_stack.push(frame);
            }
        }

        // Stop currently playing sounds before swapping scene.
        let old_sounds: Vec<String> = self
            .scene
            .live()
            .filter(|o| o.kind == Kind::Other(CmdType::Sound as u8))
            .map(|o| o.name.clone())
            .collect();
        for ch in old_sounds {
            self.events.push(Event::StopSound { channel: ch });
        }

        self.frames = frames;
        self.state = match state {
            State::WaitUntil { .. } => State::Running,
            other => other,
        };
        self.modal_menus = modal_menus;
        self.globals = globals;
        self.global_scopes = global_scopes;
        self.selected_string = selected_string;
        self.active_component = active_component;
        self.last_text_target = last_text_target;
        self.history_max = history_max;
        self.history = history;
        self.history_formats = history_formats;
        self.read_texts.extend(read_texts);
        self.scene.restore(SceneSnapshot {
            live,
            gone,
            root_props,
            cohort,
            seq,
        });
        self.plates = plates;
        self.cabinets = cabinets;
        self.prevmenus = prevmenus;
        if r.version < 2 {
            let pm_names: Vec<String> = self.prevmenus.keys().cloned().collect();
            for pm_name in pm_names {
                if let Some(o) = self.scene.get_mut(&pm_name) {
                    o.layer_type = crate::scene::LayerType::PrevMenu as u8;
                }
            }
        }
        self.enabled = enabled;
        self.visible = visible;
        self.selected = selected;
        self.checked = checked;
        self.queue.clear();
        self.timers.clear();
        self.clocks.clear();
        self.video_commands.push(crate::video::VideoCommand::StopAll);
        self.flip_plan = None;
        self.wipe_fade = None;
        self.wipe_flash = None;
        self.quake = None;
        self.slider_drag = None;
        self.hovered_object = None;
        self.temp_var = None;
        self.var_stack = var_stack;
        self.image_maps.clear();
        self.image_map_hover.clear();
        let data_for_maps = self.assets.data().clone();
        let map_entries: Vec<(String, String)> = self
            .scene
            .live()
            .filter_map(|o| {
                let ms = o.str(Prop::MAPSOURCE);
                (!ms.is_empty()).then(|| (o.name.clone(), ms))
            })
            .collect();
        for (obj_name, map_src) in map_entries {
            if let Some(resolved) = data_for_maps.resolve(&map_src, &[".imp"])
                && let Ok(bytes) = data_for_maps.read(&resolved)
                && let Ok(map) = crate::imp::ImageMap::parse(&bytes)
            {
                self.image_maps.insert(obj_name, map);
            }
        }

        // Re-request visual assets & restart repeating BGM / playing Movie channels from restored scene.
        let data = self.assets.data().clone();
        let mut restart_sounds = Vec::new();
        let mut restored_sound_clocks = Vec::new();
        let mut restart_movies = Vec::new();
        for o in self.scene.live() {
            let src = o.str(Prop::SOURCE);
            if !src.is_empty()
                && let Some(resolved) = data.resolve(&src, IMAGE_EXTS)
            {
                self.assets.request(&resolved);
            }
            if o.kind == Kind::Other(CmdType::Sound as u8) {
                let repeat = o.get(Prop::REPEAT).is_some_and(Value::truthy);
                let paused = o.get(Prop::PAUSED).is_some_and(Value::truthy);
                let vol = (o.int(Prop::VOLUME, 1000).clamp(0, 1000) as f32) / 1000.0;
                if repeat
                    && !paused
                    && let Some(file) = data.resolve(&src, SOUND_EXTS)
                {
                    restart_sounds.push(Event::PlaySound {
                        channel: o.name.clone(),
                        file: file.clone(),
                        volume: vol,
                        repeat: true,
                    });
                    restored_sound_clocks.push((o.name.clone(), Some(file), vol, true, false));
                } else if !repeat && o.get(Prop::AUTOSCRAP).is_some_and(Value::truthy) {
                    // One-shot SEs are not restarted across GameLoad; finish on next tick so
                    // Wait(Exists(se) == 1) cannot stall on a stale snapshot sound.
                    restored_sound_clocks.push((o.name.clone(), None, vol, false, false));
                }
            }
            if o.kind == Kind::Movie
                && o.get(Prop::PLAYING).is_some_and(Value::truthy)
                && self.resolve_derived_video(&src).is_some()
            {
                restart_movies.push(o.name.clone());
            }
        }
        self.events.extend(restart_sounds);
        for (name, file, vol, repeat, paused) in restored_sound_clocks {
            self.start_sound_clock(&name, file, vol, repeat, paused);
        }
        for name in restart_movies {
            let _ = self.restart_video(&name);
        }
        Ok(())
    }
}
