use super::{State, Vm};
use crate::lsb::Command;
use crate::lsb::expr::{Value, eval};
use crate::lsb::names::Prop;
use crate::scene::TextItem;

fn flip_specified(scene: &crate::scene::Scene, name: &str, targets: &[String]) -> bool {
    let mut current = name.to_string();
    for _ in 0..64 {
        if targets.iter().any(|target| target == &current) {
            return true;
        }
        let Some(parent) = scene
            .get(&current)
            .map(|object| object.str(Prop::PARENT))
            .filter(|parent| !parent.is_empty())
        else {
            return false;
        };
        current = parent;
    }
    false
}

fn redact(s: &str, show: bool) -> String {
    if show {
        format!("{s:?}")
    } else {
        format!("<{} chars>", s.chars().count())
    }
}

impl Vm {
    /// TextIns: traduce, avanza el pc y reproduce. `step` retorna de inmediato.
    pub(crate) fn step_text_ins(&mut self, pc: usize, c: &Command, next: usize, show: bool) {
        let target = self.eval(c.expr("Target")).as_str();
        let mut tw = c.text().cloned().unwrap_or_default();
        let frame = self
            .frames
            .last()
            .expect("TextIns has an active script frame");
        let script_name = frame.script.name.clone();
        let translation_key = format!("{script_name}:line={}:command={pc}:field=Text", c.line_no);
        let mut translated_by_catalog = false;
        if let Some(translated) = self.translations.get(&translation_key) {
            if tw.replace_translation_text(translated) {
                translated_by_catalog = true;
            } else {
                log::debug!(
                    "skipping translation with missing or invalid runtime placeholders: {translation_key}"
                );
            }
        }
        if !translated_by_catalog
            && let Some(hook) = self.text_hook.as_deref()
        {
            tw.apply_text_hook(hook, &script_name, c.line_no, pc);
        }
        let mut detail = format!("target={target:?} chars={}", tw.char_count());
        if show {
            detail += &format!(" text={}", redact(&tw.plain_text(), true));
        }
        self.trace(c, detail);
        if let Some(f) = self.frames.last_mut() {
            f.pc = next;
        }
        let wait = self.eval_bool(c.expr("Wait"), true);
        let keep_history = self.eval_bool(c.expr("Hist"), false);
        let read_script = self
            .frames
            .last()
            .map(|frame| frame.script.name.clone())
            .unwrap_or_default();
        let already_read = self.note_text_read(&read_script, pc);
        self.cancel_pending_pause_notify(&target);
        self.run_text(&target, &tw, wait, keep_history, already_read);
    }

    /// TextClr: vacía el texto mostrado del objeto y suelta espera de página si aplica.
    pub(crate) fn step_text_clr(&mut self, c: &Command) {
        let t = self.eval(c.expr("Target")).as_str();
        let mut cleared_wait = false;
        if let Some(o) = self.scene.get_mut(&t) {
            o.text.clear();
            o.shown = 0;
            o.scroll_y = 0;
            o.text_rev += 1;
            o.props.insert(Prop::TEXT, Value::Str(String::new()));
            if let Some(play) = o.play.as_mut()
                && play.waiting_click
            {
                play.waiting_click = false;
                cleared_wait = true;
                o.props.insert(Prop::TEXTPAUSED, Value::Bool(false));
            }
        }
        if cleared_wait {
            self.cancel_pending_pause_notify(&t);
        }
    }

    /// Flip. Una sola pasada de dibujo: no hay framebuffer de atrás.
    ///
    /// Con targets, fundido (y `Delete`) solo de esos nombres. El manual habla
    /// de capas (`graphic.html`); eso, aplicado a todo el árbol, apaga el cuadro
    /// de mensaje y la pantalla recién creada.
    ///
    /// **interpretación livenyan** con targets vacíos y `FL_STAY`: lo creado en
    /// este frame se queda; lo anterior se archiva y deja de dibujarse. Si no
    /// se creó nada y hay una placa archivada, esa vuelve y `Delete` tira lo
    /// que estaba a la vista. La primera placa (el título) se conserva. Los
    /// cuadros de mensaje y sus padres no entran en la placa.
    ///
    /// Wipe (`WP_*`): **fuente primaria** `graphic.html`.
    /// - `0` NONE, `1` FADE; `12`–`14` WHITE/BLACK/FLASH → overlay (I7).
    /// - Resto → fundido ALPHA de lo que se va (**interpretación I6**).
    pub(crate) fn step_flip(&mut self, c: &Command) -> String {
        let wipe = self.eval(c.expr("Wipe")).as_int();
        let t = self.eval(c.expr("Time")).as_f64().max(0.0);
        let reverse = self.eval_bool(c.expr("Reverse"), false);
        let act = self.eval(c.expr("Act")).as_int();
        let del = self.eval_bool(c.expr("Delete"), false);
        let _params: Vec<Value> = c.exprs("Param").iter().map(|e| eval(e, self)).collect();
        let _source = self.eval(c.expr("Source")).as_str();
        let _stop_event = self.eval_bool(c.expr("StopEvent"), false);
        let _difference_only = self.eval_bool(c.expr("DifferenceOnly"), false);
        let targets: Vec<String> = c
            .exprs("Targets")
            .iter()
            .flat_map(|e| {
                eval(e, self)
                    .as_str()
                    .split(['\r', '\n'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .collect();
        let stay = act == 1;
        let plan = self.plan_flip(stay, del, &targets);
        let label = super::wipe::wipe_label(wipe);
        log::info!(
            "Flip {label}: cohort={} stay={stay} targets={} delete={del} park={} restore={} scrap={} fade={} incoming={}",
            self.scene.cohort(),
            targets.len(),
            plan.park.len(),
            plan.restore.len(),
            plan.scrap.len(),
            plan.fade.len(),
            plan.fade_in.len()
        );
        if wipe != 0 {
            match wipe {
                super::wipe::WP_WHITE => {
                    self.wipe_flash = Some(super::wipe::WipeFlash::white_black(self.now, t, true));
                }
                super::wipe::WP_BLACK => {
                    self.wipe_flash = Some(super::wipe::WipeFlash::white_black(self.now, t, false));
                }
                super::wipe::WP_FLASH => {
                    self.wipe_flash = Some(super::wipe::WipeFlash::flash(self.now, t));
                }
                1 => {}
                _ => log::debug!("Flip wipe {label}: using fade interpretation (I6)"),
            }
        }
        // El fundido es de las dos superficies. El Time es el del comando.
        // WHITE/BLACK/FLASH siguen en su overlay.
        let color_overlay = matches!(
            wipe,
            super::wipe::WP_WHITE | super::wipe::WP_BLACK | super::wipe::WP_FLASH
        );
        let effective_skip = self.effective_skip();
        if t > 0.0 && !effective_skip && wipe != 0 && !color_overlay {
            self.wipe_fade = Some(super::wipe::WipeFade {
                started_at: self.now,
                dur_ms: t,
                out: plan.fade.iter().cloned().collect(),
                inn: plan.fade_in.iter().cloned().collect(),
            });
        } else {
            self.wipe_fade = None;
        }
        let defer = t > 0.0 && !effective_skip;
        if defer {
            self.flip_plan = Some(plan);
            self.state = State::WaitUntil {
                until: self.now + t,
                skippable: true,
            };
        } else {
            self.flip_plan = None;
            self.apply_flip_plan(plan);
            self.advance_screen_cohort();
        }
        format!(
            "wipe={label} {t}ms act={act} reverse={reverse} targets={} delete={del}",
            targets.len()
        )
    }

    fn plan_flip(&mut self, stay: bool, delete: bool, targets: &[String]) -> super::FlipPlan {
        let frame = self.scene.cohort();
        let is_visual = |kind: crate::scene::Kind| {
            matches!(
                kind,
                crate::scene::Kind::Image
                    | crate::scene::Kind::Message
                    | crate::scene::Kind::Box
                    | crate::scene::Kind::Tile
                    | crate::scene::Kind::Button
                    | crate::scene::Kind::Slider
                    | crate::scene::Kind::Edit
                    | crate::scene::Kind::Caption
                    | crate::scene::Kind::Menu
                    | crate::scene::Kind::Movie
            )
        };
        let keep = self.scene.message_ui_names();
        let mut fresh: Vec<String> = if targets.is_empty() {
            self.scene
                .live()
                .filter(|object| {
                    is_visual(object.kind)
                        && self.scene.born(&object.name) == frame
                        && !self.scene.was_presented(&object.name)
                        && !keep.contains(&object.name)
                })
                .map(|object| object.name.clone())
                .collect()
        } else {
            self.scene
                .live()
                .filter(|object| {
                    is_visual(object.kind)
                        && self.scene.born(&object.name) == frame
                        && !self.scene.was_presented(&object.name)
                        && !keep.contains(&object.name)
                        && (stay || !flip_specified(&self.scene, &object.name, targets))
                })
                .map(|object| object.name.clone())
                .collect()
        };
        // Same-cohort ancestors of freshly created objects (e.g. a menu background
        // created before a While-loop builds its child Menu) belong to the incoming surface.
        let mut fresh_set: std::collections::HashSet<String> = fresh.iter().cloned().collect();
        let mut idx = 0;
        while idx < fresh.len() {
            let parent = self
                .scene
                .get(&fresh[idx])
                .map(|o| o.str(Prop::PARENT))
                .unwrap_or_default();
            if !parent.is_empty()
                && self.scene.contains(&parent)
                && self.scene.born(&parent) == frame
                && fresh_set.insert(parent.clone())
            {
                fresh.push(parent);
            }
            idx += 1;
        }
        let mut restore: Vec<String> = if fresh.is_empty() {
            let mut popped = Vec::new();
            while let Some(plate) = self.plates.pop() {
                let live_back: Vec<String> = plate
                    .into_iter()
                    .filter(|name| self.scene.on_back(name))
                    .collect();
                if !live_back.is_empty() {
                    popped = live_back;
                    break;
                }
            }
            popped
        } else {
            Vec::new()
        };
        // An empty-target FL_STAY + Delete Flip with neither fresh components nor
        // a parked plate to restore (e.g. `ノベルシステム\■リセット.lsb`) is a
        // full-scene wipe and must also clear message-box subtrees such as custom
        // menus containing a tooltip `MesNew`.
        let full_clear =
            targets.is_empty() && stay && delete && fresh.is_empty() && restore.is_empty();
        let message_ui = if full_clear {
            std::collections::HashSet::new()
        } else {
            self.scene.message_ui_names()
        };
        let shown = if targets.is_empty() && !full_clear {
            self.plate_names()
        } else {
            self.scene.names()
        };
        restore.extend(
            message_ui
                .iter()
                .filter(|name| {
                    self.scene.on_back(name) && !flip_specified(&self.scene, name, targets)
                })
                .cloned(),
        );
        let park: Vec<String> = shown
            .into_iter()
            .filter(|name| {
                full_clear
                    || (!fresh_set.contains(name)
                        && (self.scene.born(name) != frame
                            || self.scene.was_presented(name)
                            || (!stay
                                && !targets.is_empty()
                                && flip_specified(&self.scene, name, targets))))
            })
            .filter(|name| {
                let selected = flip_specified(&self.scene, name, targets);
                let keep_message_ui = message_ui.contains(name) && !selected;
                !keep_message_ui && if stay { !selected } else { selected }
            })
            .collect();
        let scrap: Vec<String> = if delete {
            self.visual_names()
                .into_iter()
                .filter(|name| {
                    let keep_message_ui =
                        message_ui.contains(name) && !flip_specified(&self.scene, name, targets);
                    !flip_specified(&self.scene, name, &restore)
                        && !flip_specified(&self.scene, name, &fresh)
                        && !keep_message_ui
                        && (flip_specified(&self.scene, name, &park) || self.scene.on_back(name))
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut fade = park.clone();
        fade.extend(scrap.iter().cloned());
        let fade_in = if fresh.is_empty() {
            restore.clone()
        } else {
            fresh
        };
        super::FlipPlan {
            park,
            restore,
            scrap,
            fade,
            fade_in,
        }
    }

    fn visual_names(&self) -> Vec<String> {
        self.scene
            .live()
            .map(|object| object.name.clone())
            .collect()
    }

    fn plate_names(&self) -> Vec<String> {
        let keep = self.scene.message_ui_names();
        self.scene
            .names()
            .into_iter()
            .filter(|name| !keep.contains(name))
            .collect()
    }

    fn apply_flip_plan(&mut self, plan: super::FlipPlan) {
        if !plan.park.is_empty() {
            self.plates.push(plan.park.iter().cloned().collect());
            for name in &plan.park {
                self.scene.mark_back(name);
            }
        }
        for name in &plan.restore {
            self.scene.unmark_back(name);
        }
        let scrap: std::collections::HashSet<String> = plan
            .scrap
            .iter()
            .filter(|name| self.scene.contains(name))
            .cloned()
            .collect();
        let detach: Vec<(String, f64, f64)> = self
            .scene
            .live()
            .filter(|object| {
                !scrap.contains(&object.name) && scrap.contains(&object.str(Prop::PARENT))
            })
            .map(|object| {
                let (x, y) = self.scene.abs_pos(object);
                (object.name.clone(), x, y)
            })
            .collect();
        for (name, x, y) in detach {
            self.scene
                .set(&name, Prop::PARENT, Value::Str(String::new()));
            self.scene
                .set(&name, Prop::LEFT, Value::Int(x.round() as i64));
            self.scene
                .set(&name, Prop::TOP, Value::Int(y.round() as i64));
        }
        let removed = self.scene.delete_names_exact(&plan.scrap);
        self.retire_objects(removed);
        self.scene.reset_presented();
        self.reapply_modal_menu();
        let live_names: std::collections::HashSet<String> = self
            .scene
            .live()
            .map(|object| object.name.clone())
            .collect();
        for plate in &mut self.plates {
            plate.retain(|name| live_names.contains(name));
        }
        self.plates.retain(|plate| !plate.is_empty());
    }

    fn advance_screen_cohort(&mut self) {
        let next = self.scene.cohort().saturating_add(1);
        self.scene.set_cohort(next);
    }

    /// Tras WaitUntil de un Flip: aplica el cambio de pantalla.
    pub(crate) fn finish_flip_wait(&mut self) {
        self.wipe_fade = None;
        if let Some(plan) = self.flip_plan.take() {
            self.apply_flip_plan(plan);
            self.advance_screen_cohort();
        }
    }

    /// DoEvent: despacha la cola y cede el turno.
    pub(crate) fn step_do_event(&mut self) {
        self.dispatch_events_from_do_event();
        self.yielded = true;
    }

    /// ClrHist: vacía el historial de texto.
    pub(crate) fn step_clr_hist(&mut self) {
        self.history.clear();
    }

    /// FormatHist: registra el nombre de formato y su objeto de mensaje.
    pub(crate) fn step_format_hist(&mut self, c: &Command) {
        let name = self.eval(c.expr("Name")).as_str();
        let target = c
            .expr("Target")
            .map(|expr| eval(expr, self).as_str())
            .filter(|target| !target.is_empty())
            .or_else(|| self.last_text_target.clone())
            .unwrap_or_default();
        self.history_formats.insert(name, target);
    }

    /// CallHist: vuelca entradas del historial en el objeto de mensaje con desplazamiento vertical.
    pub(crate) fn step_call_hist(&mut self, c: &Command) {
        let target = self.eval(c.expr("Target")).as_str();
        let index = self.eval(c.expr("Index")).as_int().max(0);
        let _count = self.eval(c.expr("Count")).as_int();
        let cut_break = self.eval_bool(c.expr("CutBreak"), false);
        let format_name = c
            .expr("FormatName")
            .map(|expr| eval(expr, self).as_str())
            .unwrap_or_default();
        let text = self.build_history_items(cut_break);
        if self.scene.get(&target).is_some() {
            if let Some(obj) = self.scene.get_mut(&target) {
                obj.text = text;
                obj.shown = obj.text.len();
                obj.scroll_y = index as i32;
                obj.text_rev += 1;
            }
        } else {
            self.warn(
                &format!("hist-target:{target}"),
                &format!("CallHist target message object {target:?} does not exist"),
            );
        }
        if !format_name.is_empty() && !self.history_formats.contains_key(&format_name) {
            self.warn(
                &format!("hist-format:{format_name}"),
                &format!("CallHist history format {format_name:?} is not registered"),
            );
        }
    }

    pub(crate) fn build_history_items(&self, cut_break: bool) -> Vec<TextItem> {
        let mut text = Vec::new();
        let mut previous_page: Option<&str> = None;
        for (entry_index, entry) in self.history.iter().enumerate() {
            if entry_index > 0 {
                if !matches!(text.last(), Some(TextItem::Newline)) {
                    text.push(TextItem::Newline);
                }
                if !cut_break
                    && previous_page.is_some_and(|page| page != entry.page.as_str())
                {
                    text.push(TextItem::Newline);
                }
            }
            text.extend(entry.text.iter().cloned());
            previous_page = Some(entry.page.as_str());
        }
        text
    }

    /// Computes total rendered pixel height of the formatted history buffer (for `@HistoryCount`
    /// and `GetHistoryCount(format_name)`).
    pub(crate) fn history_pixel_height(&mut self, format_name: Option<&str>) -> i64 {
        if self.history.is_empty() {
            return 0;
        }
        let items = self.build_history_items(false);
        let target_name = format_name
            .and_then(|fmt| self.history_formats.get(fmt).cloned())
            .or_else(|| {
                self.scene
                    .get("履歴用メッセージボックス")
                    .map(|_| "履歴用メッセージボックス".to_string())
            });
        let (width, font_h, line_space, font_style, family) = if let Some(ref name) = target_name
            && let Some(obj) = self.scene.get(name)
        {
            (
                obj.int(Prop::WIDTH, 600).max(1) as f32,
                obj.int(Prop::FONTHEIGHT, 24).max(1) as f32,
                obj.int(Prop::LINESPACE, 0).max(0) as f32,
                obj.int(Prop::FONTSTYLE, 0) as u8,
                obj.str(Prop::FONTNAME),
            )
        } else {
            let box_w = self
                .lookup("履歴用ボックス幅")
                .map(Value::as_int)
                .filter(|&v| v > 16)
                .map(|v| (v - 16) as f32)
                .or_else(|| {
                    self.scene
                        .get("メッセージボックス")
                        .map(|o| o.int(Prop::WIDTH, 580).max(1) as f32)
                })
                .unwrap_or(580.0);
            let fh = self
                .lookup("履歴用フォントサイズ")
                .map(Value::as_int)
                .filter(|&v| v > 0)
                .map(|v| v as f32)
                .or_else(|| {
                    self.scene
                        .get("メッセージボックス")
                        .map(|o| o.int(Prop::FONTHEIGHT, 24).max(1) as f32)
                })
                .unwrap_or(24.0);
            let ls = self
                .lookup("履歴用行間")
                .map(Value::as_int)
                .filter(|&v| v >= 0)
                .map(|v| v as f32)
                .or_else(|| {
                    self.scene
                        .get("メッセージボックス")
                        .map(|o| o.int(Prop::LINESPACE, 0).max(0) as f32)
                })
                .unwrap_or(0.0);
            let fam = self
                .scene
                .get("メッセージボックス")
                .map(|o| o.str(Prop::FONTNAME))
                .unwrap_or_default();
            (box_w, fh, ls, 0u8, fam)
        };
        let mut images = std::collections::HashMap::new();
        for item in &items {
            if let TextItem::Image { source, .. } = item
                && let Some(crate::assets::Asset::Image(image)) = self.assets.try_get(source)
            {
                images.insert(source.clone(), image);
            }
        }
        if let Some(renderer) = self.message_font(&family, font_h, font_style) {
            let px = renderer.size_for_cell_height(font_h);
            return i64::from(renderer.measure_total_height(
                &items,
                width,
                px,
                line_space,
                font_style,
                &images,
            ));
        }
        // Fallback line count estimation when no font renderer is loaded
        let mut lines = 1i64;
        let mut ruby_extra = 0.0f64;
        let mut line_has_ruby = false;
        let mut cur_w = 0.0f64;
        let step = f64::from(font_h + line_space).max(1.0);
        let ruby_headroom = (f64::from(font_h) * 0.45).round().max(8.0);
        for item in &items {
            match item {
                TextItem::Newline => {
                    lines += 1;
                    cur_w = 0.0;
                    line_has_ruby = false;
                }
                TextItem::Char(s) => {
                    let prepared = crate::text::prepare_display_text(s);
                    for c in prepared.chars() {
                        if c == '\r' {
                            continue;
                        }
                        if c == '\n' {
                            lines += 1;
                            cur_w = 0.0;
                            line_has_ruby = false;
                            continue;
                        }
                        let cw = f64::from(font_h) * super::caption_char_width(c);
                        if cur_w + cw > f64::from(width) && cur_w > 0.0 {
                            lines += 1;
                            cur_w = 0.0;
                            line_has_ruby = false;
                        }
                        cur_w += cw;
                    }
                }
                TextItem::Ruby { base, ruby } => {
                    let prepared_base = crate::text::prepare_display_text(base);
                    let base_w: f64 = prepared_base
                        .chars()
                        .filter(|&c| c != '\r' && c != '\n')
                        .map(|c| f64::from(font_h) * super::caption_char_width(c))
                        .sum();
                    let ruby_px = (f64::from(font_h) * 0.43).round().max(8.0);
                    let ruby_w: f64 = ruby
                        .chars()
                        .filter(|&c| c != '\r' && c != '\n')
                        .map(|c| ruby_px * super::caption_char_width(c))
                        .sum();
                    let span_w = base_w.max(ruby_w);
                    if cur_w + span_w > f64::from(width) && cur_w > 0.0 {
                        lines += 1;
                        cur_w = 0.0;
                        line_has_ruby = false;
                    }
                    cur_w += span_w;
                    if !ruby.is_empty() && !line_has_ruby {
                        ruby_extra += ruby_headroom;
                        line_has_ruby = true;
                    }
                }
                _ => {}
            }
        }
        (lines as f64 * step + ruby_extra).ceil() as i64
    }
}
