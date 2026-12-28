use super::{ROOT, TimerState, Vm, translate_component_text};
use crate::assets::IMAGE_EXTS;
use crate::lsb::expr::Value;
use crate::lsb::names::Prop;
use crate::lsb::{CmdType, Command};
use crate::scene::Kind;

impl Vm {
    /// ImgNew / MesNew / BoxNew / … / WaveNew: crea el objeto en escena.
    pub(crate) fn step_obj_new(&mut self, kind: CmdType, c: &Command) -> String {
        let mut props = self.props_of(c);
        if let Some(source) = props.get(&Prop::TEXT).map(Value::as_str)
            && let Some(translated) = translate_component_text(kind, &source, &self.translations)
        {
            props.insert(Prop::TEXT, Value::Str(translated));
        }
        let name = props
            .get(&Prop::NAME)
            .map(|v| v.as_str())
            .unwrap_or_default();
        let src = props
            .get(&Prop::SOURCE)
            .map(|v| v.as_str())
            .unwrap_or_default();
        let src_lower = src.to_ascii_lowercase();
        let is_motion_src = src_lower.ends_with(".lcm") || src_lower.ends_with(".lmt");
        let movie = if (kind == CmdType::Cinema && !src.is_empty()) || is_motion_src {
            match self.load_lcm_movie(&src) {
                Ok(Some(movie)) => Some(movie),
                Ok(None) => {
                    if kind == CmdType::Cinema {
                        log::warn!(
                            "Cinema {name:?}: no LiveCinema/LiveMotion for source {src:?}"
                        );
                    }
                    None
                }
                Err(e) => {
                    log::warn!("{} {name:?}: cannot load movie {src:?}: {e}", c.name());
                    None
                }
            }
        } else {
            None
        };
        if kind != CmdType::Cinema {
            let mut sources = vec![src.clone()];
            match kind {
                CmdType::SliderNew | CmdType::ScrollbarNew | CmdType::GaugeNew => {
                    sources.extend([
                        props
                            .get(&Prop::THUMBSOURCE)
                            .map(Value::as_str)
                            .unwrap_or_default(),
                        props
                            .get(&Prop::BUTTONSOURCE)
                            .map(Value::as_str)
                            .unwrap_or_default(),
                    ]);
                }
                CmdType::Button | CmdType::ImgNew | CmdType::MapImgNew => {
                    sources.extend([
                        props
                            .get(&Prop::HOVERSOURCE)
                            .map(Value::as_str)
                            .unwrap_or_default(),
                        props
                            .get(&Prop::PRESSEDSOURCE)
                            .map(Value::as_str)
                            .unwrap_or_default(),
                    ]);
                }
                _ => {}
            }
            for source in sources.into_iter().filter(|source| !source.is_empty()) {
                if let Some(n) = self.assets.data().resolve(&source, IMAGE_EXTS) {
                    self.assets.request(&n);
                }
            }
        }
        let detail = format!(
            "name={name:?}{}",
            if src.is_empty() {
                String::new()
            } else {
                format!(" src={src:?}")
            }
        );
        if log::log_enabled!(log::Level::Debug) {
            let resolved = if let Some(movie) = &movie {
                format!(
                    "LiveCinema {}x{} / {} frames",
                    movie.width, movie.height, movie.duration_frames
                )
            } else if src.is_empty() {
                "-".to_string()
            } else {
                self.assets
                    .data()
                    .resolve(&src, IMAGE_EXTS)
                    .unwrap_or_else(|| "NOT FOUND".into())
            };
            let g = |p: u8| {
                props
                    .get(&p)
                    .map(|v| v.as_int().to_string())
                    .unwrap_or_else(|| "-".into())
            };
            log::debug!(
                "{} {name:?} parent={:?} (exists: {}) src={src:?} -> {resolved} pos=({},{}) size={}x{} prio={} alpha={} visible={}",
                c.name(),
                props
                    .get(&Prop::PARENT)
                    .map(|v| v.as_str())
                    .unwrap_or_default(),
                props
                    .get(&Prop::PARENT)
                    .map(|v| v.as_str())
                    .filter(|p| !p.is_empty())
                    .map(|p| p == ROOT || self.scene.get(&p).is_some())
                    .unwrap_or(true),
                g(Prop::LEFT),
                g(Prop::TOP),
                g(Prop::WIDTH),
                g(Prop::HEIGHT),
                g(Prop::PRIORITY),
                g(Prop::ALPHA),
                g(Prop::VISIBLE)
            );
            if resolved == "NOT FOUND" && movie.is_none() {
                log::warn!("asset not found: {src:?} for {name}");
            }
        }
        self.clear_clock(&name);
        if kind == CmdType::Cinema && movie.is_none() && !src.is_empty() {
            // Sin pista de imagen LiveCinema compatible, queda el placeholder temporizado.
            let d = props
                .get(&Prop::DURATION)
                .map(|v| v.as_f64())
                .filter(|d| *d > 0.0)
                .unwrap_or(self.opts.cinema_ms);
            self.set_cinema_deadline(
                &name,
                self.now + if self.effective_skip() { 0.0 } else { d },
            );
            self.warn(
                "unimpl:cmd Cinema (timed placeholder, no video decode)",
                "Cinema: video not decoded; timed placeholder",
            );
        }
        if kind == CmdType::Timer {
            let d = props
                .get(&Prop::DELAY)
                .map(|v| v.as_f64())
                .unwrap_or(0.0)
                .max(1.0);
            let paused = props.get(&Prop::PAUSED).is_some_and(Value::truthy);
            self.timers.insert(
                name.clone(),
                TimerState {
                    due_at: self.now + d,
                    paused_at: paused.then_some(self.now),
                },
            );
        } else {
            self.timers.remove(&name);
        }
        if matches!(
            kind,
            CmdType::ParticleNew | CmdType::FireNew | CmdType::WaveNew
        ) {
            self.warn(
                &format!("unimpl:cmd {} (placeholder)", c.name()),
                &format!("{} only creates a placeholder object", c.name()),
            );
        }
        if log::log_enabled!(log::Level::Debug) {
            for (p, v) in &props {
                if crate::lsb::prop_name(*p).starts_with("ON") {
                    log::debug!(
                        "event prop: {} {name}.{} (id {}) = {:?}",
                        c.name(),
                        crate::lsb::prop_name(*p),
                        p,
                        v.as_str()
                    );
                }
            }
        }
        let is_slider = matches!(
            kind,
            CmdType::SliderNew | CmdType::ScrollbarNew | CmdType::GaugeNew
        );
        if is_slider {
            let horizontal = props
                .get(&Prop::ORIENTATION)
                .map(Value::as_int)
                .unwrap_or(0)
                == 0;
            let (bar, thumb, buttons) = crate::slider::SliderPart::parts(
                self.slider_asset_size(&src),
                self.slider_asset_size(
                    props
                        .get(&Prop::THUMBSOURCE)
                        .map(Value::as_str)
                        .unwrap_or_default()
                        .as_str(),
                ),
                self.slider_asset_size(
                    props
                        .get(&Prop::BUTTONSOURCE)
                        .map(Value::as_str)
                        .unwrap_or_default()
                        .as_str(),
                ),
                horizontal,
            );
            let bar_size = props
                .get(&Prop::BARSIZE)
                .map(Value::as_int)
                .unwrap_or(0);
            let req_w = props.get(&Prop::WIDTH).map(Value::as_int).unwrap_or(0);
            let req_h = props.get(&Prop::HEIGHT).map(Value::as_int).unwrap_or(0);
            let btn_along = buttons
                .map(|b| if horizontal { b.cell_size.0 } else { b.cell_size.1 } as i64)
                .unwrap_or(0);
            let (eff_w, eff_h) = if bar_size > 0 {
                if horizontal {
                    (if req_w > 0 { req_w } else { bar_size + btn_along * 2 }, req_h)
                } else {
                    (req_w, if req_h > 0 { req_h } else { bar_size + btn_along * 2 })
                }
            } else {
                (req_w, req_h)
            };
            let size = crate::slider::slider_size(eff_w, eff_h, horizontal, bar, thumb, buttons);
            if size.width > 0 {
                props
                    .entry(Prop::ORIGWIDTH)
                    .or_insert(Value::Int(size.width as i64));
                props.insert(Prop::WIDTH, Value::Int(size.width as i64));
            }
            if size.height > 0 {
                props
                    .entry(Prop::ORIGHEIGHT)
                    .or_insert(Value::Int(size.height as i64));
                props.insert(Prop::HEIGHT, Value::Int(size.height as i64));
            }
        } else if let Some(movie) = &movie {
            props
                .entry(Prop::ORIGWIDTH)
                .or_insert(Value::Int(movie.width as i64));
            props
                .entry(Prop::ORIGHEIGHT)
                .or_insert(Value::Int(movie.height as i64));
            props
                .entry(Prop::WIDTH)
                .or_insert(Value::Int(movie.width as i64));
            props
                .entry(Prop::HEIGHT)
                .or_insert(Value::Int(movie.height as i64));
        } else if !src.is_empty()
            && kind != CmdType::CGCaption
            && let Some((w, h)) = self.slider_asset_size(&src)
        {
            props.entry(Prop::ORIGWIDTH).or_insert(Value::Int(w as i64));
            props
                .entry(Prop::ORIGHEIGHT)
                .or_insert(Value::Int(h as i64));
            props.entry(Prop::WIDTH).or_insert(Value::Int(w as i64));
            props.entry(Prop::HEIGHT).or_insert(Value::Int(h as i64));
        }
        if kind == CmdType::Cinema {
            // LiveMaker Cinema components do not expose PR_ALPHA; ignore any ALPHA prop.
            props.remove(&Prop::ALPHA);
        }
        self.scene.create(&name, Kind::from_cmd(c.kind), props);
        if let Some(obj) = self.scene.get_mut(&name) {
            obj.layer_type = crate::scene::LayerType::from_cmd(c.kind);
            if kind == CmdType::Cinema {
                obj.is_cinema_component = true;
            }
        }
        if matches!(kind, CmdType::Caption | CmdType::CGCaption) {
            self.sync_caption_metrics(&name);
        }
        // Después de create: ObjDel deja el slot en Gone y watch_anim no
        // encuentra objeto. Si corre antes, el GAL nuevo nace sin anim y
        // se queda en el frame 0 (las preview de PrevMenu no pasan por aquí).
        if matches!(kind, CmdType::ImgNew | CmdType::Button | CmdType::MapImgNew) && !src.is_empty()
        {
            self.watch_anim(&name, &src);
        }
        if kind == CmdType::PrevMenuNew {
            self.load_prevmenu(&name, &src);
        }
        let map_src = self
            .scene
            .get(&name)
            .map(|o| o.str(Prop::MAPSOURCE))
            .unwrap_or_default();
        if !map_src.is_empty() {
            if let Some(resolved) = self.assets.data().resolve(&map_src, &[".imp"])
                && let Ok(bytes) = self.assets.data().read(&resolved)
            {
                match crate::imp::ImageMap::parse(&bytes) {
                    Ok(map) => {
                        self.image_maps.insert(name.clone(), map);
                        self.image_map_hover.remove(&name);
                    }
                    Err(e) => log::warn!("MapImg {name:?}: failed to parse {resolved:?}: {e}"),
                }
            }
        } else {
            self.image_maps.remove(&name);
            self.image_map_hover.remove(&name);
        }
        if let Some(movie) = movie {
            self.start_lcm_movie(&name, movie);
        }
        self.object_defined(&name);
        detail
    }
}
