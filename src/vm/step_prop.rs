use super::{Event, ROOT, Vm};
use crate::assets::IMAGE_EXTS;
use crate::lsb::expr::Value;
use crate::lsb::names::Prop;
use crate::lsb::{CmdType, Command, Lsb};
use crate::scene::{Kind, Motion, prop_of};

impl Vm {
    /// Shared property setter for both `CmdType::SetProp` and `Func::SETPROP`.
    pub(crate) fn apply_set_prop(&mut self, obj: &str, p: u8, v: Value) -> bool {
        if obj == ROOT {
            log::debug!(
                "SetProp on root layer: {} = {v:?}",
                crate::lsb::prop_name(p)
            );
            return self.scene.set(ROOT, p, v);
        }
        let Some(existing) = self.scene.get(obj) else {
            if p == Prop::PAUSED && self.scene.set_motion_paused(obj, v.truthy(), self.now) {
                return true;
            }
            return false;
        };
        // LiveMaker Cinema components do not expose PR_ALPHA; ignore SetProp(ALPHA) on them.
        if p == Prop::ALPHA && existing.is_cinema_component {
            return true;
        }
        let is_cinema = existing.is_cinema_component;
        let kind = existing.kind;
        // Stale in-flight `ONNOTIFY("PAUSE")` frame must not re-pause a message box after click/resume.
        if kind == Kind::Message
            && p == Prop::TEXTPAUSED
            && v.truthy()
            && self.in_stale_pause_notify(obj)
        {
            return true;
        }
        if p == Prop::SOURCE {
            let src = v.as_str();
            let src_lower = src.to_ascii_lowercase();
            if src_lower.ends_with(".lcm")
                || src_lower.ends_with(".lmt")
                || (is_cinema && !src.is_empty())
            {
                match self.load_lcm_movie(&src) {
                    Ok(Some(movie)) => {
                        let (mw, mh) = (movie.width as i64, movie.height as i64);
                        self.scene.set(obj, Prop::SOURCE, Value::Str(src));
                        self.scene.set(obj, Prop::ORIGWIDTH, Value::Int(mw));
                        self.scene.set(obj, Prop::ORIGHEIGHT, Value::Int(mh));
                        self.scene.set(obj, Prop::WIDTH, Value::Int(mw));
                        self.scene.set(obj, Prop::HEIGHT, Value::Int(mh));
                        self.start_lcm_movie(obj, movie);
                        return true;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        log::warn!("SetProp {obj:?}.SOURCE: cannot load movie {src:?}: {e}");
                    }
                }
            }
            if !src.is_empty() {
                if let Some(n) = self.assets.data().resolve(&src, IMAGE_EXTS) {
                    self.assets.request(&n);
                }
                if matches!(kind, Kind::Image | Kind::Button)
                    && let Some((w, h)) = self.slider_asset_size(&src)
                {
                    self.scene.set(obj, Prop::ORIGWIDTH, Value::Int(w as i64));
                    self.scene.set(obj, Prop::ORIGHEIGHT, Value::Int(h as i64));
                    self.scene.set(obj, Prop::WIDTH, Value::Int(w as i64));
                    self.scene.set(obj, Prop::HEIGHT, Value::Int(h as i64));
                }
            }
            self.clear_clock(obj);
            self.watch_anim(obj, &src);
        }
        let v = if kind == Kind::Slider && p == Prop::VALUE {
            if let Some(existing) = self.scene.get(obj) {
                let min = existing.int(Prop::MIN, 0);
                let max = existing.int(Prop::MAX, 100);
                Value::Int(v.as_int().clamp(min.min(max), min.max(max)))
            } else {
                v
            }
        } else {
            v
        };
        let clear_text_pause = p == Prop::TEXTPAUSED && !v.truthy();
        let advance_message_page = p == Prop::INDEX && kind == Kind::Message;
        let set_media_index = p == Prop::INDEX && kind != Kind::Message;
        let show = p == Prop::VISIBLE && v.truthy();
        let explicit_size_pos = v.as_int() > 0;
        let index_val = v.as_int();
        let angle_sync = match p {
            Prop::ANGLE => Some((
                Prop::FLOATANGLE,
                Value::Float(v.as_f64() * std::f64::consts::TAU / 256.0),
            )),
            Prop::FLOATANGLE => Some((
                Prop::ANGLE,
                Value::Int((v.as_f64() * 256.0 / std::f64::consts::TAU).round() as i64),
            )),
            _ => None,
        };
        let ok = self.scene.set(obj, p, v);
        if ok
            && kind == Kind::Message
            && p == Prop::TEXT
            && let Some(hook) = self.text_hook.as_deref()
            && let Some(o) = self.scene.get_mut(obj)
        {
            let raw = o.str(Prop::TEXT);
            if let Some(translated) = hook.resolve_text(&raw) {
                o.text = translated
                    .chars()
                    .filter(|&c| c != '\r')
                    .map(|c| {
                        if c == '\n' {
                            crate::scene::TextItem::Newline
                        } else {
                            crate::scene::TextItem::Char(c.to_string())
                        }
                    })
                    .collect();
                o.shown = o.text.len();
                o.text_rev += 1;
            }
        }
        if ok && let Some((other_p, other_v)) = angle_sync {
            let _ = self.scene.set(obj, other_p, other_v);
        }
        if ok && set_media_index {
            let now = self.now;
            if is_cinema {
                if let Some(super::Clock::Cinema {
                    movie: Some(pb),
                    until,
                }) = self.clocks.get_mut(obj)
                {
                    let total = pb.movie.duration_frames;
                    let clamped = (index_val.max(0) as u32).min(total.saturating_sub(1));
                    let eff_now = pb.paused_at.unwrap_or(now);
                    pb.started_at = eff_now - f64::from(clamped) * (1000.0 / 60.0);
                    *until = (!pb.repeat).then_some(pb.started_at + pb.duration_ms);
                    if let Some(o) = self.scene.get_mut(obj) {
                        o.props.insert(Prop::INDEX, Value::Int(clamped as i64));
                    }
                }
            } else if kind == Kind::Other(CmdType::Sound as u8) {
                if let Some(super::Clock::Sound(sound)) = self.clocks.get_mut(obj) {
                    let eff_now = sound.paused_at_ms.unwrap_or(now);
                    let pos_ms = index_val.max(0) as f64;
                    let clamped = sound.duration_ms.map_or(pos_ms, |dur| pos_ms.min(dur));
                    sound.started_at_ms = Some(eff_now - clamped);
                    if let Some(o) = self.scene.get_mut(obj) {
                        o.props.insert(Prop::INDEX, Value::Int(clamped.round() as i64));
                    }
                }
            } else if matches!(kind, Kind::Image | Kind::Button) {
                let target_idx = index_val.max(0) as usize;
                let anim_file = self
                    .scene
                    .get(obj)
                    .and_then(|o| o.anim.as_ref().map(|a| a.source.clone()));
                let (clamped_idx, offset_ms) = if let Some(file) = anim_file
                    && let Some(crate::assets::Asset::Image(img)) = self.assets.try_get(&file)
                {
                    let max_idx = img.delays.len().saturating_sub(1);
                    let idx = target_idx.min(max_idx);
                    let off: f64 = img.delays.iter().take(idx).map(|d| *d as f64).sum();
                    (idx, Some(off))
                } else {
                    let count = self
                        .scene
                        .get(obj)
                        .map(|o| o.int(Prop::COUNT, 0))
                        .unwrap_or(0);
                    let idx = if count > 0 {
                        target_idx.min((count - 1) as usize)
                    } else {
                        target_idx
                    };
                    (idx, None)
                };
                if let Some(o) = self.scene.get_mut(obj) {
                    o.frame = clamped_idx;
                    o.props.insert(Prop::INDEX, Value::Int(clamped_idx as i64));
                    if let (Some(off), Some(anim)) = (offset_ms, o.anim.as_mut()) {
                        anim.started = Some(now - off);
                    }
                }
            }
        }
        if ok && kind == Kind::Menu && !self.prevmenus.contains_key(obj) {
            if p == Prop::WIDTH
                && let Some(o) = self.scene.get_mut(obj)
            {
                o.menu_auto_width = !explicit_size_pos;
            } else if p == Prop::HEIGHT
                && let Some(o) = self.scene.get_mut(obj)
            {
                o.menu_auto_height = !explicit_size_pos;
            }
            if matches!(
                p,
                Prop::TEXT
                    | Prop::FONTHEIGHT
                    | Prop::FONTNAME
                    | Prop::FONTSTYLE
                    | Prop::FONTBORDER
                    | Prop::LINESPACE
                    | Prop::MARGINX
                    | Prop::MARGINY
                    | Prop::ROWCOUNT
                    | Prop::SCROLLSOURCE
                    | Prop::CHECKSOURCE
                    | Prop::BORDERSOURCETL
                    | Prop::BORDERSOURCETC
                    | Prop::BORDERSOURCETR
                    | Prop::BORDERSOURCECL
                    | Prop::BORDERSOURCECR
                    | Prop::BORDERSOURCEBL
                    | Prop::BORDERSOURCEBC
                    | Prop::BORDERSOURCEBR
            ) {
                self.sync_menu_from_props(obj);
            }
        }
        if ok
            && kind == Kind::Caption
            && matches!(
                p,
                Prop::TEXT
                    | Prop::FONTHEIGHT
                    | Prop::FONTSTYLE
                    | Prop::FONTNAME
                    | Prop::LINESPACE
                    | Prop::GLYPHWIDTH
                    | Prop::GLYPHHEIGHT
                    | Prop::MAPTEXT
                    | Prop::SOURCE
            )
        {
            self.sync_caption_metrics(obj);
        }
        if ok && p == Prop::ONPLAYEND {
            self.object_defined(obj);
        }
        if ok && show {
            self.scene.unmark_back(obj);
        }
        if ok && p == Prop::VISIBLE && !self.modal_menus.is_empty() {
            self.reapply_modal_menu();
        }
        if ok && kind == Kind::Message && clear_text_pause {
            self.cancel_pending_pause_notify(obj);
        }
        if ok
            && (clear_text_pause || advance_message_page)
            && let Some(play) = self.play_mut(obj)
            && play.waiting_click
        {
            play.waiting_click = false;
            self.cancel_pending_pause_notify(obj);
            if let Some(o) = self.scene.get_mut(obj) {
                o.props.insert(Prop::TEXTPAUSED, Value::Bool(false));
                o.props.insert(Prop::PLAYING, Value::Bool(true));
            }
        }
        ok
    }

    /// SetProp: asigna una propiedad de objeto (o de la capa raíz).
    ///
    /// Semántica LiveMaker: si el objeto no existe, no-op (sin error). No crear
    /// stubs: scripts como la barra de historial o botones opcionales SetProp
    /// aunque el juego nunca haya hecho GaugeNew/Button.
    pub(crate) fn step_set_prop(&mut self, script: &Lsb, pc: usize, c: &Command) -> String {
        let obj = self.eval(c.expr("ObjName")).as_str();
        let pv = self.eval(c.expr("ObjProp"));
        let v = self.eval(c.expr("Value"));
        let p = prop_of(&pv);
        let detail = format!("{obj:?}.{}", p.map(crate::lsb::prop_name).unwrap_or("?"));
        match p {
            Some(p) => {
                if crate::lsb::prop_name(p).starts_with("ON") {
                    log::debug!(
                        "event prop: SetProp {obj}.{} (id {p}) = {:?}",
                        crate::lsb::prop_name(p),
                        v.as_str()
                    );
                }
                if !self.apply_set_prop(&obj, p, v) && !obj.is_empty() {
                    // LiveMaker: SetProp sobre objeto inexistente es no-op (no error).
                    log::debug!(
                        "SetProp no-op on missing {obj:?} at {}:{pc} ({})",
                        script.name,
                        if self.scene.was_deleted(&obj) {
                            "deleted earlier"
                        } else {
                            "never created"
                        }
                    );
                }
            }
            None => self.warn("setprop-bad", "SetProp with unknown property"),
        }
        detail
    }

    /// GetProp: lee una propiedad y la asigna a la variable indicada.
    pub(crate) fn step_get_prop(&mut self, c: &Command) -> String {
        let obj = self.eval(c.expr("ObjName")).as_str();
        let pv = self.eval(c.expr("ObjProp"));
        let var = c.str("VarName").unwrap_or("").to_string();
        let v = prop_of(&pv)
            .map(|p| self.get_prop(&obj, p))
            .unwrap_or(Value::Int(0));
        let detail = format!("{obj:?} -> {var}");
        self.assign(&var, v);
        detail
    }

    /// ObjDel: borra el objeto y su cascada (o una PropMotion con nombre), y limpia el estado asociado.
    pub(crate) fn step_obj_del(&mut self, script: &Lsb, pc: usize, c: &Command) -> String {
        let name = self.eval(c.expr("Name")).as_str();
        let canceled_motion = self.scene.cancel_motion(&name);
        let removed = self.scene.delete_names(&name);
        if removed.is_empty() && !canceled_motion {
            log::debug!("ObjDel {:?}: no such object", name);
        }
        let mut gone = vec![];
        for o in removed {
            let parent = o.str(Prop::PARENT);
            log::debug!(
                "ObjDel {name:?} at {}:{pc}: removed {:?} ({:?}){}",
                script.name,
                o.name,
                o.kind,
                if o.name == name {
                    String::new()
                } else {
                    format!(" cascade via parent {parent:?}")
                }
            );
            if o.kind == Kind::Other(CmdType::Sound as u8) {
                self.events.push(Event::StopSound {
                    channel: o.name.clone(),
                });
            }
            self.clear_clock(&o.name);
            self.timers.remove(&o.name);
            self.prevmenus.remove(&o.name);
            self.image_maps.remove(&o.name);
            self.image_map_hover.remove(&o.name);
            self.forget_deleted_component(&o.name);
            gone.push(o.name.clone());
            self.scene.retain_deleted(o);
        }
        format!("{name:?} ({} objs: {})", gone.len(), gone.join(", "))
    }

    /// PropMotion: anima una propiedad numérica desde su valor actual hasta el destino.
    pub(crate) fn step_prop_motion(&mut self, c: &Command) -> String {
        let motion_name = self.eval(c.expr("Name")).as_str();
        let obj = self.eval(c.expr("ObjName")).as_str();
        let pv = self.eval(c.expr("ObjProp"));
        let to = self.eval(c.expr("Value")).as_f64();
        let dur = self.eval(c.expr("Time")).as_f64();
        let move_type = self.eval(c.expr("MoveType")).as_int().clamp(0, 2) as u8;
        let paused = self.eval(c.expr("Paused")).truthy();
        if let Some(p) = prop_of(&pv) {
            if p == Prop::ALPHA && self.scene.get(&obj).is_some_and(|o| o.is_cinema_component) {
                return format!("{obj:?}.ALPHA (ignored on Cinema)");
            }
            let default_from = if matches!(p, Prop::FLOATZOOMX | Prop::FLOATZOOMY) {
                1.0
            } else {
                0.0
            };
            let from = self
                .scene
                .get(&obj)
                .and_then(|o| o.get(p).map(Value::as_f64))
                .unwrap_or(default_from);
            let detail = format!(
                "{obj:?}.{} {from}->{to} in {dur}ms{}",
                crate::lsb::prop_name(p),
                if paused { " (paused)" } else { "" }
            );
            self.scene.add_motion(Motion {
                name: (!motion_name.is_empty()).then_some(motion_name),
                obj,
                prop: p,
                from,
                to,
                start: self.now,
                dur,
                soft: false,
                move_type,
                is_prop_motion: true,
                paused,
                paused_at: paused.then_some(self.now),
            });
            detail
        } else {
            String::new()
        }
    }
}
