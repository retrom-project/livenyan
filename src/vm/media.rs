use super::{
    CinemaPlayback, Clock, Pending, State, TimerState, VIDEO_EXTS, VideoFrame, VideoFramePair,
    VideoPlayback, Vm, video_pair_progress,
};
use crate::assets::{Asset, IMAGE_EXTS};
use crate::lsb::expr::Value;
use crate::lsb::names::Prop;
use crate::scene::{Anim, Kind, TextItem};
use std::collections::{HashMap, VecDeque};

/// GetProp(..., TEXT) lo usan 終了.lsb / PAUSE; debe reflejar el buffer de reproducción.
/// CARETX/CARETY/CARETHEIGHT los lee el ImgNew del メッセージカーソル en ONNOTIFY(PAUSE).
fn parent_chain_visible(scene: &crate::scene::Scene, parent: &str) -> bool {
    let mut parent = parent.to_string();
    let mut guard = 0;
    while !parent.is_empty() && guard < 32 {
        let next = match scene.get(&parent) {
            Some(object) if !object.visible() => return false,
            Some(object) => object.str(Prop::PARENT),
            None => break,
        };
        parent = next;
        guard += 1;
    }
    true
}

fn message_text_string(items: &[TextItem]) -> String {
    let mut s = String::new();
    for item in items {
        match item {
            TextItem::Char(ch) => s.push_str(ch),
            TextItem::Ruby { base, .. } => s.push_str(base),
            TextItem::Newline => s.push_str("\r\n"),
            TextItem::Image { .. } | TextItem::Style(_) => {}
        }
    }
    s
}

fn estimate_message_pen(text: &str, draw_h: f64, line_step: f64, max_w: f64) -> (f64, f64) {
    let mut line_w = 0.0f64;
    let mut caret_y = 0.0f64;
    for ch in text.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            caret_y += line_step;
            line_w = 0.0;
            continue;
        }
        let cw = draw_h * super::caption_char_width(ch);
        if max_w > 0.0 && line_w + cw > max_w && line_w > 0.0 {
            caret_y += line_step;
            line_w = 0.0;
        }
        line_w += cw;
    }
    (line_w, caret_y)
}

impl Vm {
    pub(super) fn finish_visual_playback(&mut self, name: &str) {
        let auto_scrap = self.scene.get(name).is_some_and(|object| {
            object.get(Prop::AUTOSCRAP).is_some_and(Value::truthy)
                && !object.get(Prop::REPEAT).is_some_and(Value::truthy)
        });
        if !self.fire(name, Prop::ONPLAYEND, vec![]) && auto_scrap {
            self.scrap_component(name);
        }
    }

    pub(super) fn expand_system_event_arg(&mut self, raw: &str) -> String {
        if let Some(expr) = raw.strip_prefix('?')
            && !expr.is_empty()
        {
            let var_name = unescape_cp932_hashes(expr);
            if let Some(val) = self.lookup(&var_name) {
                return val.as_str();
            }
            if let Some(val) = self.system_var(&var_name) {
                return val.as_str();
            }
            if let Some(val) = crate::lsb::expr::eval_calc_expression(&var_name, self) {
                return val.as_str();
            }
            return var_name;
        }
        if raw.contains('#') {
            return unescape_cp932_hashes(raw);
        }
        raw.to_string()
    }

    /// La flecha del mensaje usa CARETX/CARETY. Tiene que coincidir con la pluma
    /// del raster, incluido el corte de línea; si no, queda fuera del cuadro.
    pub(crate) fn sync_message_text_prop(&mut self, name: &str) {
        let Some(object) = self.scene.get(name) else {
            return;
        };
        let items = object.text.clone();
        let text = message_text_string(&items);
        let family = object.str(Prop::FONTNAME);
        let font_h = object.int(Prop::FONTHEIGHT, 22).max(1) as f64;
        let font_style = object.int(Prop::FONTSTYLE, 0) as u8;
        let linespace = object.int(Prop::LINESPACE, 0) as f64;
        let obj_w = object.int(Prop::WIDTH, 0);
        let (abs_x, _) = self.scene.abs_pos(object);
        let max_w = if obj_w > 0 {
            obj_w as f32
        } else {
            (self.opts.screen.0 as f64 - abs_x).max(1.0) as f32
        };
        let mut images = HashMap::new();
        for item in &items {
            if let TextItem::Image { source, .. } = item
                && let Some(Asset::Image(image)) = self.assets.try_get(source)
            {
                images.insert(source.clone(), image);
            }
        }
        let pen = self
            .message_font(&family, font_h as f32, font_style)
            .map(|renderer| {
                let px = renderer.size_for_cell_height(font_h as f32);
                renderer.pen_after_styled(
                    &items,
                    max_w,
                    px,
                    linespace.max(0.0) as f32,
                    font_style,
                    &images,
                )
            })
            .map(|(x, y)| (f64::from(x), f64::from(y)))
            .unwrap_or_else(|| {
                let draw_h =
                    font_h * f64::from(crate::text::outline_size_scale_for_fallback(&family));
                let prepared = crate::text::prepare_display_text(&text);
                estimate_message_pen(&prepared, draw_h, font_h + linespace, f64::from(max_w))
            });
        let Some(object) = self.scene.get_mut(name) else {
            return;
        };
        object.props.insert(Prop::TEXT, Value::Str(text));
        object
            .props
            .insert(Prop::CARETX, Value::Int(pen.0.round() as i64));
        object
            .props
            .insert(Prop::CARETY, Value::Int(pen.1.round() as i64));
        object
            .props
            .insert(Prop::CARETHEIGHT, Value::Int(font_h.round() as i64));
    }

    pub(super) fn message_font(
        &mut self,
        family: &str,
        font_height: f32,
        font_style: u8,
    ) -> Option<&mut crate::text::TextRenderer> {
        let key = crate::text::FontCacheKey::for_request(
            family,
            font_height,
            font_style,
            &self.pixel_fonts,
        );
        if !self.menu_fonts.contains_key(&key) {
            let loaded = crate::text::TextRenderer::load_family_for_size(
                family,
                font_height,
                font_style,
                &self.pixel_fonts,
                self.menu_font_override.clone(),
            );
            self.menu_fonts.insert(key.clone(), loaded);
        }
        self.menu_fonts.get_mut(&key)?.as_mut()
    }

    pub fn video_frame(&self, name: &str) -> Option<(u64, u64, &[u8], u32, u32)> {
        let playback = self.video_of(name)?;
        let frame = playback.frames.back()?;
        Some((
            playback.generation,
            playback.frame_seq,
            frame.pixels.as_ref(),
            playback.width,
            playback.height,
        ))
    }

    pub fn video_frame_pair(&self, name: &str, now_ms: f64) -> Option<VideoFramePair<'_>> {
        let playback = self.video_of(name)?;
        let first = playback.frames.front()?;
        let playback_now_ms = playback.paused_at_ms.unwrap_or(now_ms);
        let playhead = playback
            .first_pts_seconds
            .map_or(first.pts_seconds, |first_pts| {
                first_pts + ((playback_now_ms - playback.started_at_ms).max(0.0) / 1000.0)
            });
        let (previous, current) = playback
            .frames
            .iter()
            .zip(playback.frames.iter().skip(1))
            .find(|(_, next)| playhead < next.pts_seconds)
            .map_or_else(
                || {
                    let current = playback.frames.back().expect("front was present");
                    let previous = playback.frames.iter().rev().nth(1);
                    (previous, current)
                },
                |(previous, current)| (Some(previous), current),
            );
        let previous = previous.map(|frame| {
            (
                frame.pixels.as_ref(),
                frame.pts_seconds,
                frame.duplicate,
                frame.sequence,
            )
        });
        let progress = previous.map_or(1.0, |(_, previous_pts, _, _)| {
            playback.first_pts_seconds.map_or(1.0, |first_pts| {
                video_pair_progress(
                    playback_now_ms,
                    playback.started_at_ms,
                    first_pts,
                    previous_pts,
                    current.pts_seconds,
                )
            })
        });
        Some(VideoFramePair {
            generation: playback.generation,
            sequence: current.sequence,
            previous,
            current: current.pixels.as_ref(),
            current_pts_seconds: current.pts_seconds,
            current_duplicate: current.duplicate,
            progress,
            width: playback.width,
            height: playback.height,
        })
    }
    pub(crate) fn start_play(&mut self, target: &str, plan: Vec<Pending>) {
        let now = self.now;
        self.cancel_pending_pause_notify(target);
        // LiveMaker `TextIns` replaces the target message box's previous text and
        // pending playback (an empty `TpWord` clears the box).
        if let Some(o) = self.scene.get_mut(target) {
            o.text.clear();
            o.shown = 0;
            o.scroll_y = 0;
            o.text_rev += 1;
            o.props.insert(Prop::TEXT, Value::Str(String::new()));
            o.play = None;
        }
        if plan.is_empty() {
            if let Some(o) = self.scene.get_mut(target) {
                o.props.insert(Prop::PLAYING, Value::Bool(false));
                o.props.insert(Prop::TEXTPAUSED, Value::Bool(false));
                o.props.insert(Prop::INDEX, Value::Int(0));
                o.props.insert(Prop::COUNT, Value::Int(0));
            }
            return;
        }
        let page_breaks = plan
            .iter()
            .filter(|item| matches!(item, Pending::Click))
            .count();
        let trailing_text = plan
            .iter()
            .rev()
            .take_while(|item| !matches!(item, Pending::Click))
            .any(|item| matches!(item, Pending::Text { .. }));
        let added_pages = (page_breaks + usize::from(trailing_text)).max(1) as i64;
        let mut plan = plan;
        // If no preceding events/waits gate the first text chunk (simple single-chunk TextIns),
        // record its leading history immediately so scripts querying history right after TextIns
        // see it, while keeping multi-page chunks after PAUSE/PAGE/MESON incremental.
        let mut idx = 0;
        while idx < plan.len() {
            if matches!(plan[idx], Pending::History { .. }) {
                idx += 1;
            } else {
                break;
            }
        }
        let immediate_history: Vec<Pending> = if idx > 0 {
            plan.drain(0..idx).collect()
        } else {
            Vec::new()
        };
        for pending in immediate_history {
            if let Pending::History {
                page,
                items,
                new_entry,
            } = pending
            {
                self.record_history_chunk(page, items, new_entry);
            }
        }
        let Some(p) = self.ensure_play(target) else {
            return;
        };
        p.plan.extend(plan);
        if p.next < now {
            p.next = now;
        }
        if let Some(o) = self.scene.get_mut(target) {
            o.props.insert(Prop::PLAYING, Value::Bool(true));
            o.props.insert(Prop::TEXTPAUSED, Value::Bool(false));
            o.props.insert(Prop::INDEX, Value::Int(0));
            o.props.insert(Prop::COUNT, Value::Int(added_pages));
        }
    }

    pub(crate) fn restart_video(&mut self, name: &str) -> Result<(), String> {
        let obj = self
            .scene
            .get(name)
            .filter(|obj| obj.kind == Kind::Movie)
            .cloned()
            .ok_or_else(|| format!("movie object {name:?} does not exist"))?;
        let source = obj.str(Prop::SOURCE);
        self.clear_clock(name);
        if let Some(entry) = self.resolve_derived_video(&source) {
            let repeat = obj.get(Prop::REPEAT).is_some_and(Value::truthy);
            let paused = obj.get(Prop::PAUSED).is_some_and(Value::truthy);
            let volume = obj
                .get(Prop::VOLUME)
                .map(|v| super::volume_gain(v.as_f64()))
                .unwrap_or(1.0);
            let id = self.alloc_external_video_id();
            self.clocks.insert(
                name.to_string(),
                Clock::ExternalVideo(super::ExternalVideoPlayback {
                    id,
                    width: entry.width,
                    height: entry.height,
                    playing: true,
                    paused,
                    volume,
                    repeat,
                }),
            );
            if let Some(obj) = self.scene.get_mut(name) {
                obj.props
                    .insert(Prop::ORIGWIDTH, Value::Int(entry.width as i64));
                obj.props
                    .insert(Prop::ORIGHEIGHT, Value::Int(entry.height as i64));
                obj.props.insert(Prop::WIDTH, Value::Int(entry.width as i64));
                obj.props
                    .insert(Prop::HEIGHT, Value::Int(entry.height as i64));
                obj.props.insert(Prop::PLAYING, Value::Bool(true));
            }
            self.video_commands.push(crate::video::VideoCommand::Play {
                id,
                output: entry.output,
                repeat,
                volume,
                paused,
            });
            return Ok(());
        }
        let file = self
            .assets
            .data()
            .resolve(&source, VIDEO_EXTS)
            .ok_or_else(|| format!("video asset not found: {source:?}"))?;
        let started = crate::clock::Instant::now();
        let data = self
            .assets
            .data()
            .read(&file)
            .map_err(|error| format!("{file}: {error}"))?;
        let repeat = obj.get(Prop::REPEAT).is_some_and(Value::truthy);
        // Si prepare/Movie ya dejó ORIG*, no reprobar ni reescalar.
        let size = match (obj.int(Prop::ORIGWIDTH, 0), obj.int(Prop::ORIGHEIGHT, 0)) {
            (w, h) if w > 0 && h > 0 => crate::video::OutputSize::KnownNative(w as u32, h as u32),
            _ => crate::video::OutputSize::Source,
        };
        let (decoder, native_w, native_h) = crate::video::Decoder::start(&data, size, repeat)?;
        log::info!(
            "load video {file}: {native_w}x{native_h} in {:.1} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
        self.video_generation = self.video_generation.wrapping_add(1);
        self.clocks.insert(
            name.to_string(),
            Clock::Video(VideoPlayback {
                decoder: Some(decoder),
                frames: VecDeque::with_capacity(2),
                frame_seq: 0,
                generation: self.video_generation,
                width: native_w,
                height: native_h,
                started_at_ms: self.now,
                first_pts_seconds: None,
                paused_at_ms: None,
            }),
        );
        if let Some(obj) = self.scene.get_mut(name) {
            if native_w > 0 && native_h > 0 {
                obj.props
                    .insert(Prop::ORIGWIDTH, Value::Int(native_w as i64));
                obj.props
                    .insert(Prop::ORIGHEIGHT, Value::Int(native_h as i64));
                obj.props.insert(Prop::WIDTH, Value::Int(native_w as i64));
                obj.props.insert(Prop::HEIGHT, Value::Int(native_h as i64));
            }
            obj.props.insert(Prop::PLAYING, Value::Bool(true));
        }
        Ok(())
    }

    pub(crate) fn stop_video(&mut self, name: &str) {
        if let Some(playback) = self.video_mut(name) {
            playback.decoder = None;
        }
        if let Some(ext) = self.external_video_mut(name) {
            let id = ext.id;
            let was_playing = ext.playing;
            ext.playing = false;
            if was_playing {
                self.video_commands
                    .push(crate::video::VideoCommand::Stop { id });
            }
        }
        if let Some(obj) = self.scene.get_mut(name) {
            obj.props.insert(Prop::PLAYING, Value::Bool(false));
        }
        self.finish_visual_playback(name);
    }
    /// Animación, fundido o vídeo de una sola pasada todavía en curso.
    /// Misma condición que la espera de `CREATECG WAIT` / `WAITPLAY`.
    pub(super) fn effect_busy(&self, name: &str) -> bool {
        let Some(object) = self.scene.get(name) else {
            return false;
        };
        let repeat = object.get(Prop::REPEAT).is_some_and(|value| value.truthy());
        (!repeat && object.anim.is_some())
            || self.scene.motions.iter().any(|motion| motion.obj == name)
            || self
                .cinema(name)
                .is_some_and(|movie| self.now < movie.started_at + movie.duration_ms)
            || matches!(
                self.clocks.get(name),
                Some(Clock::Sound(sound)) if !sound.repeat && sound.playing
            )
            || (!repeat
                && (self
                    .video_of(name)
                    .is_some_and(|video| video.decoder.is_some())
                    || self
                        .external_video_of(name)
                        .is_some_and(|video| video.playing)))
    }

    /// Avanza la reproducción de texto de todos los objetos de mensaje.
    pub(crate) fn update_plays(&mut self) {
        let cps_of = |vm: &Self, name: &str| -> f64 {
            if vm.effective_skip() {
                return f64::INFINITY;
            }
            // script.html `<TEXTSPD TIME>`: ms/carácter (ABSOLUTE ignora la opción).
            if let Some(over) = vm.text_char_ms.get(name) {
                if over.ms <= 0.0 {
                    return f64::INFINITY;
                }
                let base = 1000.0 / over.ms;
                return if over.absolute {
                    base
                } else if vm.opts.text_cps <= 0.0 {
                    f64::INFINITY
                } else {
                    // relativo: TIME a velocidad baseline; la opción escala.
                    // **interpretación:** baseline = TEXT_SPEED_BASELINE_CPS (60).
                    base * (vm.opts.text_cps as f64 / super::TEXT_SPEED_BASELINE_CPS)
                };
            }
            if vm.opts.text_cps <= 0.0 {
                return f64::INFINITY;
            }
            // docs/livenovel/text.html PR_TEXTDELAY: 256 equis, 0 y -1 sin espera.
            match vm
                .scene
                .get(name)
                .and_then(|object| object.get(Prop::TEXTDELAY))
            {
                Some(delay) if delay.as_int() <= 0 => f64::INFINITY,
                Some(delay) => vm.opts.text_cps as f64 * (256.0 / delay.as_int() as f64),
                None => vm.opts.text_cps as f64,
            }
        };
        let names = self.play_names();
        for n in names {
            if self.scene.get(&n).is_some_and(|object| object.placeholder) {
                continue; // aún no existe el objeto real
            }
            let mut finished = false;
            let mut page_break = false;
            let mut pause_break = false;
            let mut released_pause = false;
            let mut notifies = vec![];
            // Efecto WAIT pendiente: animación o fundido del objeto aún en curso
            let waiting_obj = self.play_of(&n).and_then(|p| p.wait_for.clone());
            if let Some((o, deadline)) = waiting_obj {
                let busy = self.effect_busy(&o);
                if busy && self.now < deadline && !self.effective_skip() {
                    self.play_debug(&n, &format!("waiting-for-effect on {o:?}"));
                    continue;
                }
                log::debug!(
                    "text on {n}: WAIT on {o:?} done{}",
                    if busy { " (deadline/skip)" } else { "" }
                );
                if let Some(p) = self.play_mut(&n) {
                    p.wait_for = None;
                    p.click_skips_wait = false;
                }
            }
            if let Some(p) = self.play_of(&n) {
                let st = if p.waiting_click {
                    "waiting-for-click".to_string()
                } else if p.next > self.now + 1.0 {
                    format!("timed wait {:.0} ms left", p.next - self.now)
                } else if p.pos < p.cur.len() {
                    format!(
                        "playing ({}/{} items of chunk, {} queued)",
                        p.pos,
                        p.cur.len(),
                        p.plan.len()
                    )
                } else {
                    format!(
                        "between chunks ({} queued, last tag {:?})",
                        p.plan.len(),
                        p.last_tag
                    )
                };
                self.play_debug(&n, &st);
            }
            let event_busy = self.frames.iter().any(|f| {
                f.sender.as_deref() == Some(n.as_str())
                    && matches!(f.event_prop, Some(Prop::ONNOTIFY | Prop::ONPLAYEND))
            }) || self.queue.iter().any(|ev| {
                ev.obj == n
                    && (ev.prop == Prop::ONPLAYEND
                        || (ev.prop == Prop::ONNOTIFY
                            && ev.params.first().map(Value::as_str).as_deref() != Some("PAUSE")))
            });
            let Some(mut playback) = self.scene.get_mut(&n).and_then(|object| object.play.take())
            else {
                continue;
            };
            loop {
                let (shown, instant, text_paused, parent) = match self.scene.get(&n) {
                    Some(object) => (
                        object.visible(),
                        object
                            .get(Prop::TEXTDELAY)
                            .is_some_and(|delay| delay.as_int() < 0),
                        object.get(Prop::TEXTPAUSED).is_some_and(Value::truthy),
                        object.str(Prop::PARENT),
                    ),
                    None => (false, false, false, String::new()),
                };
                // Caja oculta (ella o un padre, p.ej. 土台): no saltar el clic.
                let shown = shown && parent_chain_visible(&self.scene, &parent);
                let cps = cps_of(self, &n);
                let p = &mut playback;
                if event_busy {
                    break;
                }
                if p.next > self.now + 1.0 && p.pos >= p.cur.len() {
                    break; // espera temporizada (WAIT de efecto con tiempo)
                }
                let skipping = self.effective_skip();
                if p.waiting_click {
                    if shown && (skipping || instant) {
                        p.waiting_click = false;
                        released_pause = true;
                        if text_paused
                            && let Some(o) = self.scene.get_mut(&n)
                        {
                            o.props.insert(Prop::TEXTPAUSED, Value::Bool(false));
                        }
                    } else {
                        break;
                    }
                } else if text_paused {
                    if shown && skipping {
                        if let Some(o) = self.scene.get_mut(&n) {
                            o.props.insert(Prop::TEXTPAUSED, Value::Bool(false));
                        }
                    } else {
                        // Hold text playback while ONNOTIFY handlers (MESON/MESOFF/TEXTPAUSE)
                        // have explicitly paused this message box via Prop::TEXTPAUSED = 1.
                        break;
                    }
                }
                if p.pos < p.cur.len() {
                    let start = p.pos;
                    if cps.is_infinite() {
                        p.pos = p.cur.len();
                    } else {
                        while p.pos < p.cur.len() && p.next <= self.now {
                            let is_style = matches!(p.cur[p.pos], TextItem::Style(_));
                            p.pos += 1;
                            if !is_style {
                                p.next += 1000.0 / cps;
                            }
                        }
                    }
                    let add: Vec<TextItem> = p.cur[start..p.pos].to_vec();
                    let more = p.pos < p.cur.len();
                    if !add.is_empty() {
                        if let Some(o) = self.scene.get_mut(&n) {
                            o.text.extend(add);
                            o.shown = o.text.len();
                            o.text_rev += 1;
                        }
                        self.sync_message_text_prop(&n);
                        // Por lote de glifos: SE de carácter + mostrar 土台 (再生中.lsb).
                        // Deduplicate queued ONPLAYING (like ONIDLE) so multi-frame bursts
                        // do not backlog ONPLAYSTART/ONNOTIFY("PAUSE") behind stale typing hooks.
                        if !self
                            .queue
                            .iter()
                            .any(|ev| ev.obj == n && ev.prop == Prop::ONPLAYING)
                        {
                            self.fire(&n, Prop::ONPLAYING, vec![]);
                        }
                    }
                    if more {
                        break;
                    }
                    continue;
                }
                let mut started_read = false;
                match p.plan.pop_front() {
                    Some(Pending::Text {
                        items,
                        already_read,
                    }) => {
                        p.cur = items;
                        p.pos = 0;
                        p.already_read = already_read;
                        if p.next < self.now {
                            p.next = self.now;
                        }
                        started_read = true;
                    }
                    Some(Pending::Click) => {
                        p.last_tag = "click-wait".into();
                        p.waiting_click = true;
                        page_break = true;
                        break;
                    }
                    Some(Pending::Pause) => {
                        p.last_tag = "pause".into();
                        if !skipping {
                            p.waiting_click = true;
                        }
                        pause_break = true;
                        break;
                    }
                    Some(Pending::Notify(e)) => {
                        p.last_tag = e
                            .trim_start_matches('\x01')
                            .split("\r\n")
                            .next()
                            .unwrap_or("")
                            .to_string();
                        notifies.push(e);
                        // Un evento por vez: puede fijar una espera (WAIT) antes de seguir
                        break;
                    }
                    Some(Pending::Clear) => {
                        if let Some(o) = self.scene.get_mut(&n) {
                            o.text.clear();
                            o.shown = 0;
                            o.scroll_y = 0;
                            o.text_rev += 1;
                        }
                        self.sync_message_text_prop(&n);
                    }
                    Some(Pending::History {
                        page,
                        items,
                        new_entry,
                    }) => {
                        self.record_history_chunk(page, items, new_entry);
                    }
                    None => {
                        finished = true;
                        break;
                    }
                }
                if started_read {
                    // docs/livenovel/text.html: 再生開始, al empezar a mostrar texto.
                    // 既読なら @ParamStr[0] = 1. 再生開始.lsb usa eso para TEXTDELAY.
                    let read = p.already_read;
                    self.fire(&n, Prop::ONPLAYSTART, vec![Value::Int(i64::from(read))]);
                }
            }
            if let Some(object) = self.scene.get_mut(&n) {
                object.play = Some(playback);
            }
            if released_pause {
                self.cancel_pending_pause_notify(&n);
            }
            if page_break {
                self.sync_message_text_prop(&n);
                if let Some(o) = self.scene.get_mut(&n) {
                    o.props.insert(Prop::PLAYING, Value::Bool(false));
                    o.props.insert(Prop::TEXTPAUSED, Value::Bool(false));
                }
                self.fire(&n, Prop::ONPLAYEND, vec![]);
            } else if pause_break {
                self.sync_message_text_prop(&n);
                if !self.effective_skip()
                    && let Some(o) = self.scene.get_mut(&n)
                {
                    o.props.insert(Prop::TEXTPAUSED, Value::Bool(true));
                }
                self.fire(&n, Prop::ONNOTIFY, vec![Value::Str("PAUSE".into())]);
            }
            for raw in notifies {
                // <EVENT VALUE="a\nb"> -> ONNOTIFY de la caja con @ParamStr = [a, b] (manual de
                // LiveMaker: "メッセージ中の<EVENT>タグで呼び出される（引数あり）").
                // Los eventos de sistema (\x01: PLAYSND, WAITPLAY, CHANGECG...) son del motor.
                if let Some(sys) = raw.strip_prefix('\x01') {
                    let mut it = sys.split("\r\n");
                    let name = it.next().unwrap_or("").to_string();
                    let delegates = super::sysevent::system_event_delegates_to_onnotify(&name);
                    let mut args = Vec::new();
                    for x in it {
                        if delegates {
                            args.push(x.to_string());
                        } else {
                            args.push(self.expand_system_event_arg(x));
                        }
                    }
                    self.system_text_event(&n, &name, &args);
                    continue;
                }
                let parts: Vec<Value> = raw
                    .split("\r\n")
                    .map(|x| Value::Str(x.to_string()))
                    .collect();
                log::debug!(
                    "text event on {n}: {:?} ({} params) -> ONNOTIFY",
                    parts.first().map(|v| v.as_str()),
                    parts.len()
                );
                if !self.fire(&n, Prop::ONNOTIFY, parts) {
                    self.warn(
                        "notify-nohandler",
                        "text <EVENT> but the message box has no ONNOTIFY handler",
                    );
                }
            }
            if finished {
                self.clear_play(&n);
                log::debug!("playback end on {n}");
                if let Some(o) = self.scene.get_mut(&n) {
                    o.props.insert(Prop::PLAYING, Value::Bool(false));
                    o.props.insert(Prop::TEXTPAUSED, Value::Bool(false));
                }
                if !self.fire(&n, Prop::ONPLAYEND, vec![])
                    && let Some(object) = self.scene.get_mut(&n)
                {
                    object.ended_unnotified = true;
                }
                if matches!(&self.state, State::WaitText { target } if *target == n) {
                    self.state = State::Running;
                    self.reapply_modal_menu();
                }
            }
        }
        if let State::WaitText { target } = &self.state
            && self.play_of(target).is_none()
        {
            self.state = State::Running;
            self.reapply_modal_menu();
        }
    }

    /// Timer: al vencer PR_DELAY (una vez salvo PR_REPEAT) dispara el callback.
    ///
    /// LiveMaker clásico / fixtures usan `ONPLAYEND`; algunos scripts LiveNovel
    /// cuelgan el tick en `ONNOTIFY` (que lanza un TextIns). Si ambos existen se
    /// prefiere `ONPLAYEND`.
    pub(crate) fn update_timers(&mut self) {
        let names: Vec<String> = self.timers.keys().cloned().collect();
        let mut due = Vec::new();
        for name in names {
            let Some(obj) = self.scene.get(&name) else {
                self.timers.remove(&name);
                continue;
            };
            let paused = obj.get(Prop::PAUSED).is_some_and(|v| v.truthy());
            let Some(timer) = self.timers.get_mut(&name) else {
                continue;
            };
            if paused {
                timer.paused_at.get_or_insert(self.now);
                continue;
            }
            if let Some(paused_at) = timer.paused_at.take() {
                timer.due_at += (self.now - paused_at).max(0.0);
            }
            if timer.due_at <= self.now {
                due.push(name);
            }
        }
        for n in due {
            let Some(o) = self.scene.get(&n) else {
                continue;
            };
            let raw_delay = o.get(Prop::DELAY).map(|v| v.as_f64()).unwrap_or(0.0);
            let delay = raw_delay.max(1.0);
            // LiveMaker Timer repeats unless explicitly one-shot (`REPEAT=0` or `AUTOSCRAP=1`).
            // Preserve one-shot default when neither `REPEAT` nor `AUTOSCRAP` is specified.
            let repeat = match o.get(Prop::REPEAT) {
                Some(v) => v.truthy(),
                None => o.get(Prop::AUTOSCRAP).is_some_and(|v| !v.truthy()),
            };
            let event_prop = if !o.str(Prop::ONPLAYEND).trim().is_empty() {
                Prop::ONPLAYEND
            } else {
                Prop::ONNOTIFY
            };
            // Zero-delay repeating timers are per-frame pollers (like ONIDLE); avoid
            // piling up duplicate events while a WaitUntil or handler blocks dispatch.
            let skip_dup = repeat
                && raw_delay <= 0.0
                && self
                    .queue
                    .iter()
                    .any(|ev| ev.obj == n && ev.prop == event_prop);
            if !skip_dup {
                let _ = self.fire(&n, event_prop, vec![]);
            }
            if repeat {
                self.timers.insert(
                    n,
                    TimerState {
                        due_at: self.now + delay,
                        paused_at: None,
                    },
                );
            } else {
                self.timers.remove(&n);
            }
        }
    }

    /// Registra un objeto de imagen para animar si su GAL tiene varios frames.
    pub(crate) fn watch_anim(&mut self, obj: &str, src: &str) {
        let anim = self
            .assets
            .data()
            .resolve(src, IMAGE_EXTS)
            .map(|source| Anim {
                source,
                started: None,
            });
        if let Some(object) = self.scene.get_mut(obj) {
            object.anim = anim;
        }
    }

    /// Avanza animaciones GAL: frame por tiempo (duraciones del archivo), bucle con
    /// PR_REPEAT, pausa con PR_PAUSED. Mientras anima PR_PLAYING = true; al terminar
    /// (sin repetición) queda en el último frame, PLAYING = false y se dispara ONPLAYEND.
    pub(crate) fn update_anims(&mut self) {
        let dt = (self.now - self.anim_clock).max(0.0);
        self.anim_clock = self.now;
        let names = self.anim_names();
        for n in names {
            let Some(o) = self.scene.get(&n) else {
                continue;
            };
            let paused = o.get(Prop::PAUSED).is_some_and(|v| v.truthy())
                || o.get(Prop::ANIPAUSED).is_some_and(|v| v.truthy());
            let repeat = o.get(Prop::REPEAT).is_some_and(|v| v.truthy());
            let Some(anim) = o.anim.clone() else {
                continue;
            };
            let (file, start) = (anim.source, anim.started);
            let delays = match self.assets.try_get(&file) {
                Some(crate::assets::Asset::Image(img)) => img.delays.clone(),
                Some(_) => vec![],
                None => continue, // aún cargando
            };
            if delays.len() < 2 {
                let frame_count = delays.len().max(1) as i64;
                if let Some(object) = self.scene.get_mut(&n) {
                    object.props.insert(Prop::COUNT, Value::Int(frame_count));
                    object
                        .props
                        .entry(Prop::INDEX)
                        .or_insert(Value::Int(object.frame as i64));
                    object.anim = None;
                }
                continue;
            }
            let total: f64 = delays.iter().map(|d| *d as f64).sum::<f64>().max(1.0);
            let start = match start {
                Some(s) => s,
                None => {
                    log::debug!("GAL animation {n}: {} frames, {total} ms", delays.len());
                    let init_idx = o.int(Prop::INDEX, 0).max(0) as usize;
                    let init_off: f64 = delays
                        .iter()
                        .take(init_idx.min(delays.len().saturating_sub(1)))
                        .map(|d| *d as f64)
                        .sum();
                    self.now - init_off
                }
            };
            let mut start = start;
            if paused {
                // congelar: el inicio avanza con el reloj
                start += dt;
            }
            let mut el = self.now - start;
            if self.effective_skip() && !repeat {
                el = total;
            }
            let done = !repeat && el >= total;
            let t = if repeat {
                el.rem_euclid(total)
            } else {
                el.min(total - 0.001)
            };
            let mut acc = 0.0;
            let mut idx = delays.len() - 1;
            for (i, d) in delays.iter().enumerate() {
                acc += *d as f64;
                if t < acc {
                    idx = i;
                    break;
                }
            }
            let frame_count = delays.len() as i64;
            if let Some(o) = self.scene.get_mut(&n) {
                o.frame = idx;
                o.props.insert(Prop::INDEX, Value::Int(idx as i64));
                o.props.insert(Prop::COUNT, Value::Int(frame_count));
                o.props.insert(Prop::PLAYING, Value::Bool(!done && !paused));
                if done {
                    o.anim = None;
                } else if let Some(anim) = o.anim.as_mut() {
                    anim.source = file;
                    anim.started = Some(start);
                }
            }
            if done {
                self.finish_visual_playback(&n);
            }
        }
    }

    pub(crate) fn update_cinemas(&mut self) {
        let now = self.now;
        let all_cinemas: Vec<String> = self
            .clocks
            .iter()
            .filter_map(|(name, clock)| matches!(clock, Clock::Cinema { .. }).then(|| name.clone()))
            .collect();
        let mut done = Vec::new();
        for name in all_cinemas {
            let (paused, repeat) = self.scene.get(&name).map_or((false, false), |o| {
                (
                    o.get(Prop::PAUSED).is_some_and(Value::truthy)
                        || o.get(Prop::ANIPAUSED).is_some_and(Value::truthy),
                    o.get(Prop::REPEAT).is_some_and(Value::truthy),
                )
            });
            let mut frame_props = None;
            let mut finished_now = false;
            let effective_skip = self.effective_skip();
            if let Some(Clock::Cinema { movie, until }) = self.clocks.get_mut(&name) {
                if let Some(pb) = movie.as_mut() {
                    pb.repeat = repeat;
                    if paused {
                        pb.paused_at.get_or_insert(now);
                    } else if let Some(paused_at) = pb.paused_at.take() {
                        let delta = (now - paused_at).max(0.0);
                        pb.started_at += delta;
                        if let Some(u) = until.as_mut() {
                            *u += delta;
                        }
                    }
                    let total_frames = pb.movie.duration_frames;
                    let playhead_ms = pb.playhead_ms(now);
                    let cur_frame = if total_frames == 0 {
                        0
                    } else {
                        ((playhead_ms * 60.0 / 1000.0).floor() as u32)
                            .min(total_frames.saturating_sub(1))
                    };
                    if let Some(u) = *until
                        && !paused
                        && (u <= now || effective_skip)
                    {
                        finished_now = true;
                        frame_props = Some((total_frames.saturating_sub(1), total_frames, false));
                    } else {
                        let playing = !paused && (repeat || until.is_some());
                        frame_props = Some((cur_frame, total_frames, playing));
                    }
                } else if let Some(u) = *until
                    && !paused
                    && (u <= now || effective_skip)
                {
                    finished_now = true;
                }
            }
            if let Some((idx, count, playing)) = frame_props
                && let Some(o) = self.scene.get_mut(&name)
            {
                o.props.insert(Prop::INDEX, Value::Int(idx as i64));
                o.props.insert(Prop::COUNT, Value::Int(count as i64));
                o.props.insert(Prop::PLAYING, Value::Bool(playing));
            }
            if finished_now {
                done.push(name);
            }
        }
        for n in done {
            let drop_clock = match self.clocks.get_mut(&n) {
                Some(Clock::Cinema { movie, until }) => {
                    *until = None;
                    movie.is_none()
                }
                _ => false,
            };
            if drop_clock {
                self.clocks.remove(&n);
            }
            if let Some(o) = self.scene.get_mut(&n) {
                o.props.insert(Prop::PLAYING, Value::Bool(false));
            }
            self.finish_visual_playback(&n);
        }
    }

    pub(crate) fn update_videos(&mut self) {
        let names = self.video_names();
        for name in names {
            let (paused, volume, repeat) = self.scene.get(&name).map_or(
                (false, 1.0, false),
                |o| {
                    (
                        o.get(Prop::PAUSED).is_some_and(Value::truthy),
                        o.get(Prop::VOLUME)
                            .map(|v| super::volume_gain(v.as_f64()))
                            .unwrap_or(1.0),
                        o.get(Prop::REPEAT).is_some_and(Value::truthy),
                    )
                },
            );
            if let Some(Clock::ExternalVideo(ext)) = self.clocks.get_mut(&name) {
                let id = ext.id;
                let playing = ext.playing;
                if playing && ext.paused != paused {
                    ext.paused = paused;
                    self.video_commands
                        .push(crate::video::VideoCommand::SetPaused { id, paused });
                }
                if playing && (ext.volume - volume).abs() > 1e-4 {
                    ext.volume = volume;
                    self.video_commands
                        .push(crate::video::VideoCommand::SetVolume { id, volume });
                }
                if playing && ext.repeat != repeat {
                    ext.repeat = repeat;
                    self.video_commands
                        .push(crate::video::VideoCommand::SetRepeat { id, repeat });
                }
                continue;
            }
            let now = self.now;
            let Some(Clock::Video(playback)) = self.clocks.get_mut(&name) else {
                continue;
            };
            if paused {
                playback.paused_at_ms.get_or_insert(now);
                continue;
            }
            if let Some(paused_at_ms) = playback.paused_at_ms.take() {
                playback.started_at_ms += (now - paused_at_ms).max(0.0);
            }
            let started_at_ms = playback.started_at_ms;
            let mut finished = None;
            if let Some(decoder) = playback.decoder.as_mut() {
                loop {
                    if playback.frames.len() >= 4 {
                        break;
                    }
                    match decoder.try_recv() {
                        Ok(crate::video::Message::Frame(frame)) => {
                            if playback.first_pts_seconds.is_none() {
                                playback.first_pts_seconds = Some(frame.pts_seconds);
                            }
                            playback.frame_seq = playback.frame_seq.saturating_add(1);
                            playback.frames.push_back(VideoFrame {
                                pixels: frame.pixels,
                                pts_seconds: frame.pts_seconds,
                                duplicate: frame.duplicate,
                                sequence: playback.frame_seq,
                            });
                        }
                        Ok(crate::video::Message::Finished(result)) => {
                            finished = Some(result);
                            break;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            finished = Some(Err("video decoder stopped unexpectedly".into()));
                            break;
                        }
                    }
                }
            }
            if let Some(Clock::Video(playback)) = self.clocks.get_mut(&name)
                && let Some(first_pts) = playback.first_pts_seconds
            {
                let playhead = first_pts + ((now - started_at_ms).max(0.0) / 1000.0);
                while playback.frames.len() > 2
                    && playback
                        .frames
                        .get(1)
                        .is_some_and(|frame| frame.pts_seconds <= playhead)
                {
                    playback.frames.pop_front();
                }
            }
            if let Some(result) = finished {
                if let Err(e) = result {
                    log::error!("Movie {name:?}: {e}");
                }
                if let Some(Clock::Video(playback)) = self.clocks.get_mut(&name) {
                    playback.decoder = None;
                }
                if let Some(o) = self.scene.get_mut(&name) {
                    o.props.insert(Prop::PLAYING, Value::Bool(false));
                }
                self.finish_visual_playback(&name);
            }
        }
    }

    fn sound_names(&self) -> Vec<String> {
        self.clocks
            .iter()
            .filter_map(|(name, clock)| matches!(clock, Clock::Sound(_)).then(|| name.clone()))
            .collect()
    }

    pub(crate) fn update_sounds(&mut self) {
        let now = self.now;
        let names = self.sound_names();
        let mut stop_scrapped = Vec::new();
        let mut naturally_finished = Vec::new();
        let mut missing = Vec::new();

        for name in names {
            let Some(obj) = self.scene.get(&name) else {
                missing.push(name);
                continue;
            };
            let paused = obj.get(Prop::PAUSED).is_some_and(Value::truthy)
                || obj.get(Prop::ANIPAUSED).is_some_and(Value::truthy);
            let repeat = obj.get(Prop::REPEAT).is_some_and(Value::truthy);
            let volume = obj
                .get(Prop::VOLUME)
                .map(|v| super::volume_gain(v.as_f64()))
                .unwrap_or(1.0);
            let initial_index_ms = obj.int(Prop::INDEX, 0).max(0) as f64;

            let Some(Clock::Sound(sound)) = self.clocks.get_mut(&name) else {
                continue;
            };
            sound.repeat = repeat;

            // Resolve PCM duration even while paused so `GetProp(snd, COUNT)` is available
            // immediately (e.g. `SliderNew MAX=(GetProp("事典音声", 45) - 1)`).
            if sound.duration_ms.is_none()
                && let Some(path) = sound.file.clone()
            {
                match self.assets.try_get(&path) {
                    Some(Asset::Sound(pcm)) => {
                        let dur = super::step_media::pcm_duration_ms(&pcm);
                        sound.duration_ms = Some(dur);
                        let anchor = sound.paused_at_ms.unwrap_or(now);
                        sound
                            .started_at_ms
                            .get_or_insert(anchor - initial_index_ms.min(dur));
                    }
                    Some(Asset::Midi(midi)) => {
                        let dur = midi.duration_ms();
                        sound.duration_ms = Some(dur);
                        let anchor = sound.paused_at_ms.unwrap_or(now);
                        sound
                            .started_at_ms
                            .get_or_insert(anchor - initial_index_ms.min(dur));
                    }
                    Some(Asset::Failed(_)) | Some(_) => {
                        sound.duration_ms = Some(0.0);
                        sound.started_at_ms.get_or_insert(now);
                    }
                    None => {}
                }
            }

            if sound.playing && (sound.volume - volume).abs() > 1e-4 {
                sound.volume = volume;
                let effective = if self.sound_on { volume } else { 0.0 };
                self.events.push(super::Event::SetSoundVolume {
                    channel: name.clone(),
                    volume: effective,
                });
            }

            if let Some(deadline) = sound.stop_at_ms
                && now >= deadline
            {
                stop_scrapped.push(name);
                continue;
            }

            let mut sound_props: Option<(i64, i64, bool)> = None;

            if paused {
                sound.paused = true;
                sound.paused_at_ms.get_or_insert(now);
                sound.playing = false;
                if let Some(dur) = sound.duration_ms {
                    let pos = sound
                        .started_at_ms
                        .map(|s| ((sound.paused_at_ms.unwrap_or(now) - s).max(0.0)).min(dur))
                        .unwrap_or(initial_index_ms.min(dur));
                    sound_props = Some((pos.round() as i64, dur.round() as i64, false));
                }
            } else {
                if let Some(paused_at_ms) = sound.paused_at_ms.take() {
                    let delta = (now - paused_at_ms).max(0.0);
                    if let Some(started) = sound.started_at_ms.as_mut() {
                        *started += delta;
                    }
                }
                sound.paused = false;
                if !sound.audio_started
                    && let Some(file) = sound.file.clone()
                {
                    sound.audio_started = true;
                    sound.playing = true;
                    let effective = if self.sound_on { sound.volume } else { 0.0 };
                    self.events.push(super::Event::PlaySound {
                        channel: name.clone(),
                        file,
                        volume: effective,
                        repeat: sound.repeat,
                    });
                } else {
                    sound.playing = true;
                }

                if let (Some(start), Some(dur)) = (sound.started_at_ms, sound.duration_ms) {
                    let elapsed = (now - start).max(0.0);
                    if !sound.repeat && elapsed >= dur {
                        sound.playing = false;
                        sound_props = Some((dur.round() as i64, dur.round() as i64, false));
                        naturally_finished.push(name.clone());
                    } else {
                        let pos = if sound.repeat && dur > 0.0 {
                            elapsed.rem_euclid(dur)
                        } else {
                            elapsed.min(dur)
                        };
                        sound_props = Some((pos.round() as i64, dur.round() as i64, true));
                    }
                }
            }

            if let Some((idx, count, playing)) = sound_props
                && let Some(o) = self.scene.get_mut(&name)
            {
                o.props.insert(Prop::INDEX, Value::Int(idx));
                o.props.insert(Prop::COUNT, Value::Int(count));
                o.props.insert(Prop::PLAYING, Value::Bool(playing));
            }
        }

        for name in missing {
            self.clocks.remove(&name);
        }
        for name in stop_scrapped {
            self.clocks.remove(&name);
            self.events.push(super::Event::StopSound {
                channel: name.clone(),
            });
            self.scrap_component(&name);
        }
        for name in naturally_finished {
            self.clocks.remove(&name);
            if let Some(o) = self.scene.get_mut(&name) {
                o.props.insert(Prop::PLAYING, Value::Bool(false));
            }
            self.finish_visual_playback(&name);
        }
    }
    /// Estado de reproducción de una caja, a debug, como mucho una vez por segundo y caja.
    fn play_debug(&mut self, name: &str, st: &str) {
        if !log::log_enabled!(log::Level::Debug) {
            return;
        }
        let last = self
            .play_dbg
            .get(name)
            .copied()
            .unwrap_or(f64::NEG_INFINITY);
        if self.now - last >= 1000.0 {
            self.play_dbg.insert(name.to_string(), self.now);
            log::debug!("text playback {name}: {st}");
        }
    }

    pub(crate) fn load_lcm_movie(&self, src: &str) -> Result<Option<crate::lcm::Movie>, String> {
        let Some(name) = self
            .assets
            .data()
            .resolve(src, &[".lcm", ".lmt"])
            .filter(|name| {
                name.rsplit('.').next().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("lcm") || ext.eq_ignore_ascii_case("lmt")
                })
            })
        else {
            return Ok(None);
        };
        let started = crate::clock::Instant::now();
        let bytes = self
            .assets
            .data()
            .read(&name)
            .map_err(|e| format!("{name}: {e}"))?;
        let mut movie = crate::lcm::parse(&bytes).map_err(|e| format!("{name}: {e}"))?;
        log::info!(
            "load lcm {name}: {} bytes, {} clips in {:.1} ms",
            bytes.len(),
            movie.clips.len(),
            started.elapsed().as_secs_f64() * 1000.0
        );
        for (clip_index, clip) in movie.clips.iter_mut().enumerate() {
            if let crate::lcm::TrackContent::Text { value, .. } = &mut clip.content {
                let clip_id = format!("{name}:clip={clip_index}");
                if let Some(translated) = self.translations.get(&clip_id) {
                    *value = translated.clone();
                } else if let Some(hook) = self.text_hook.as_deref()
                    && let Some(translated) = hook
                        .resolve_by_scoped_id(&name, &clip_id)
                        .map(str::to_owned)
                        .or_else(|| hook.resolve_text(value))
                {
                    *value = translated;
                }
            }
            if let crate::lcm::TrackContent::Image(media) = &mut clip.content {
                match self
                    .assets
                    .data()
                    .resolve_relative(&name, media, IMAGE_EXTS)
                {
                    Some(resource) => {
                        self.assets.request(&resource);
                        *media = resource;
                    }
                    None => {
                        // Un clip sin asset no tumba el cinema (logo/menú suelen ser multi-pista).
                        log::warn!("{name}: LCM image not found for clip {clip_index}: {media:?}");
                        clip.content = crate::lcm::TrackContent::Opaque;
                    }
                }
            }
        }
        Ok(Some(movie))
    }

    pub(crate) fn start_lcm_movie(&mut self, object: &str, movie: crate::lcm::Movie) {
        let total_frames = movie.duration_frames;
        let duration_ms = total_frames as f64 * (1000.0 / 60.0);
        let (repeat, paused, start_frame) = self.scene.get(object).map_or((false, false, 0u32), |o| {
            (
                o.get(Prop::REPEAT).is_some_and(Value::truthy),
                o.get(Prop::PAUSED).is_some_and(Value::truthy)
                    || o.get(Prop::ANIPAUSED).is_some_and(Value::truthy),
                o.int(Prop::INDEX, 0).max(0) as u32,
            )
        });
        let clamped_frame = start_frame.min(total_frames.saturating_sub(1));
        let start_offset_ms = f64::from(clamped_frame) * (1000.0 / 60.0);
        let started_at = self.now - start_offset_ms;
        let paused_at = paused.then_some(self.now);
        // REPEAT en un GAL: bucle de frames. En un LCM de imágenes, los clips
        // anteriores se reproducen una vez y el último sigue (playhead_ms).
        // Un LCM de texto repite la línea entera. No es el reloj de los menús.
        let (mw, mh) = (movie.width, movie.height);
        self.clocks.insert(
            object.to_string(),
            Clock::Cinema {
                until: (!repeat).then_some(started_at + duration_ms),
                movie: Some(CinemaPlayback {
                    movie,
                    started_at,
                    duration_ms,
                    repeat,
                    paused_at,
                }),
            },
        );
        if let Some(o) = self.scene.get_mut(object) {
            // Cinema no tiene PR_WIDTH/HEIGHT en el manual; el tamaño es el del LCM.
            o.props
                .entry(Prop::ORIGWIDTH)
                .or_insert(Value::Int(mw as i64));
            o.props
                .entry(Prop::ORIGHEIGHT)
                .or_insert(Value::Int(mh as i64));
            o.props.entry(Prop::WIDTH).or_insert(Value::Int(mw as i64));
            o.props.entry(Prop::HEIGHT).or_insert(Value::Int(mh as i64));
            o.props.insert(Prop::INDEX, Value::Int(clamped_frame as i64));
            o.props.insert(Prop::COUNT, Value::Int(total_frames as i64));
            o.props.insert(Prop::PLAYING, Value::Bool(!paused));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{sample_animation_frames, video_pair_progress};

    #[test]
    fn video_frame_pair_progress_tracks_presentation_timestamps() {
        assert_eq!(video_pair_progress(1_100.0, 1_000.0, 2.0, 2.1, 2.2), 0.0);
        assert!((video_pair_progress(1_150.0, 1_000.0, 2.0, 2.1, 2.2) - 0.5).abs() < 1e-9);
        assert_eq!(video_pair_progress(1_300.0, 1_000.0, 2.0, 2.1, 2.2), 1.0);
        assert_eq!(video_pair_progress(900.0, 1_000.0, 2.0, 2.1, 2.2), 0.0);
        assert_eq!(video_pair_progress(1_150.0, 1_000.0, 2.0, 2.1, 2.1), 1.0);
    }

    #[test]
    fn animated_gal_blend_tracks_elapsed_time_and_looping() {
        let delays = [100, 200, 100];
        assert_eq!(
            sample_animation_frames(&delays, 50.0, 400.0, false),
            Some((0, 1, 0.5))
        );
        assert_eq!(
            sample_animation_frames(&delays, 250.0, 400.0, false),
            Some((1, 2, 0.75))
        );
        assert_eq!(sample_animation_frames(&delays, 350.0, 400.0, false), None);
        assert_eq!(
            sample_animation_frames(&delays, 350.0, 400.0, true),
            Some((2, 0, 0.5))
        );
        assert_eq!(
            sample_animation_frames(&[100, 0, 100], 50.0, 200.0, false),
            Some((0, 2, 0.5))
        );
    }

    fn digit_movie() -> crate::lcm::Movie {
        let clip = |start: u32, value: &str| crate::lcm::Track {
            name: String::new(),
            previous: None,
            start,
            duration: 4,
            order: 0,
            pivot: [0, 0],
            position_start: [16, 0],
            position_end: [16, 0],
            position_curve: [0, 0],
            scale_x: [1.0, 1.0],
            scale_y: [1.0, 1.0],
            scale_curve: [0, 0],
            opacity_start: 0,
            opacity_end: 0,
            period: 0,
            flags: [false, false, false],
            content: crate::lcm::TrackContent::Text {
                value: value.to_string(),
                font_height: 24,
                font_style: 0,
                color: 0x00ff_ffff,
            },
        };
        crate::lcm::Movie {
            width: 80,
            height: 24,
            duration_frames: 8,
            clips: vec![clip(0, "10:87"), clip(4, "10:42")],
        }
    }

    #[test]
    fn repeating_cinema_rolls_over_to_the_first_digit() {
        use super::super::{Options, Vm};
        use crate::archive::GameData;
        use crate::assets::Assets;
        use crate::lsb::expr::Value;
        use crate::lsb::names::Prop;
        use crate::scene::Kind;
        use std::collections::HashMap;
        use std::sync::Arc;

        let path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&path).unwrap();
        let assets = Arc::new(Assets::new(data, 2, 64));
        let mut vm = Vm::new(
            assets,
            "ゲームメイン.lsb",
            Options {
                pick: None,
                trace_conds: false,
                screen: (800, 600),
                cinema_ms: 0.0,
                text_cps: 0.0,
                lookahead: 50,
                trace: false,
                show_text: false,
            },
        )
        .unwrap();
        let frame = 1000.0 / 60.0;
        let duration = 8.0 * frame;
        vm.scene.create(
            "count",
            Kind::Image,
            HashMap::from([
                (Prop::REPEAT, Value::Bool(true)),
                (Prop::ONPLAYEND, Value::Str("should-not-run.lsb".into())),
            ]),
        );
        vm.now = 1_000.0;
        vm.start_lcm_movie("count", digit_movie());
        assert!(!vm.has_cinema_deadline("count"));
        assert!(
            vm.scene
                .get("count")
                .unwrap()
                .get(Prop::PLAYING)
                .unwrap()
                .truthy()
        );

        vm.now = 1_000.0 + duration * 2.0;
        vm.update_cinemas();
        assert!(vm.queue.is_empty());
        assert_eq!(
            vm.cinema("count").unwrap().texts_at(vm.now)[0].value,
            "10:87"
        );

        vm.now = 1_000.0 + duration - frame * 0.5;
        assert_eq!(
            vm.cinema("count").unwrap().texts_at(vm.now)[0].value,
            "10:42"
        );

        vm.scene.create(
            "once",
            Kind::Image,
            HashMap::from([
                (Prop::REPEAT, Value::Bool(false)),
                (Prop::ONPLAYEND, Value::Str("ended.lsb".into())),
            ]),
        );
        vm.now = 5_000.0;
        vm.start_lcm_movie("once", digit_movie());
        assert!(vm.has_cinema_deadline("once"));
        vm.now = 5_000.0 + duration + frame;
        vm.update_cinemas();
        assert!(!vm.has_cinema_deadline("once"));
        assert!(
            !vm.scene
                .get("once")
                .unwrap()
                .get(Prop::PLAYING)
                .unwrap()
                .truthy()
        );
        assert_eq!(vm.queue.len(), 1);
        assert_eq!(vm.queue[0].script, "ended.lsb");
        assert_eq!(
            vm.cinema("once").unwrap().texts_at(vm.now)[0].value,
            "10:42"
        );
    }

    #[test]
    fn repeating_image_cinema_keeps_the_last_gal() {
        use super::CinemaPlayback;
        use crate::lcm::{Movie, Track, TrackContent};

        let clip = |start: u32, dur: u32, name: &str| Track {
            name: String::new(),
            previous: None,
            start,
            duration: dur,
            order: 1,
            pivot: [0, 0],
            position_start: [0, 0],
            position_end: [0, 0],
            position_curve: [0, 0],
            scale_x: [1.0, 1.0],
            scale_y: [1.0, 1.0],
            scale_curve: [0, 0],
            opacity_start: 255,
            opacity_end: 255,
            period: dur,
            flags: [false, false, false],
            content: TrackContent::Image(name.into()),
        };
        let frame = 1000.0 / 60.0;
        let playback = CinemaPlayback {
            movie: Movie {
                width: 8,
                height: 8,
                duration_frames: 160,
                clips: vec![clip(0, 96, "a.gal"), clip(96, 64, "b.gal")],
            },
            started_at: 0.0,
            duration_ms: 160.0 * frame,
            repeat: true,
            paused_at: None,
        };
        assert_eq!(playback.sprites_at(10.0)[0].media, "a.gal");
        let late = 96.0 * frame + 64.0 * frame * 2.0 + 10.0;
        let sprite = &playback.sprites_at(late)[0];
        assert_eq!(sprite.media, "b.gal");
        assert!(sprite.shown_ms < 64.0 * frame);
    }

    #[test]
    fn unescapes_cp932_decimal_hash_bytes_without_touching_layer_tags() {
        assert_eq!(
            super::unescape_cp932_hashes("#131#141#131#083#131#123#131#067#131#088"),
            "ロゴボイス"
        );
        assert_eq!(super::unescape_cp932_hashes("#1"), "#1");
        assert_eq!(super::unescape_cp932_hashes("#12"), "#12");
        assert_eq!(super::unescape_cp932_hashes("plain.ogg"), "plain.ogg");
    }
}

/// Decodes LiveMaker `#DDD` (3-digit decimal byte escapes, 000..=255) as CP932/active encoding,
/// leaving short `#n` layer tags (e.g. `#1`, `#12`) and existing non-ASCII UTF-8 intact.
fn unescape_cp932_hashes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut pending_cp932: Vec<u8> = Vec::new();
    let mut i = 0;
    let flush = |pending: &mut Vec<u8>, out: &mut String| {
        if !pending.is_empty() {
            out.push_str(&crate::util::cp932(pending));
            pending.clear();
        }
    };
    while i < bytes.len() {
        if bytes[i] == b'#'
            && i + 3 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2].is_ascii_digit()
            && bytes[i + 3].is_ascii_digit()
            && let Ok(val) = std::str::from_utf8(&bytes[i + 1..i + 4])
                .unwrap_or("")
                .parse::<u16>()
            && val <= 255
        {
            pending_cp932.push(val as u8);
            i += 4;
            continue;
        }
        flush(&mut pending_cp932, &mut out);
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut pending_cp932, &mut out);
    out
}
