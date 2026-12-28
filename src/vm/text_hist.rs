use super::{HistoryEntry, Pending, State, Vm};
use crate::assets::IMAGE_EXTS;
use crate::lsb::tpword::{Glyph, brk};
use crate::scene::{Kind, TextItem, TextStyle};
use std::collections::HashMap;

/// Nombre del evento de sistema LiveNovel en un `Notify` (`\x01NAME\r\n...`).
fn system_text_event_name(event: &str) -> Option<&str> {
    let body = event.strip_prefix('\x01').unwrap_or(event);
    let name = body.split("\r\n").next().unwrap_or("").trim();
    (!name.is_empty()).then_some(name)
}

/// El plan ya exige un clic de lectura justo antes de este punto (p. ej. `<PS>` o
/// `{PAUSE}`), ignorando limpiezas intermedias (`Clear` / `{TEXTCLEAR}`). Así un
/// `<PG>` posterior no pide un segundo clic. **fuente primaria:** `script.html`
/// (`<PS>` clic; `<PG>` clic+改ページ); la fusión evita duplicar esperas en el
/// mismo `TextIns` sin anular un `<PG>` solo.
fn plan_has_trailing_click_wait(plan: &[Pending]) -> bool {
    for pending in plan.iter().rev() {
        match pending {
            Pending::Clear | Pending::History { .. } => continue,
            Pending::Notify(event) if system_text_event_name(event) == Some("TEXTCLEAR") => {
                continue;
            }
            Pending::Click | Pending::Pause => return true,
            Pending::Notify(event) if system_text_event_name(event) == Some("PAUSE") => {
                return true;
            }
            _ => return false,
        }
    }
    false
}

impl Vm {
    pub(crate) fn append_history(&mut self, page: String, text: Vec<TextItem>) {
        if text.is_empty() {
            return;
        }
        self.history.push_back(HistoryEntry { page, text });
        if self.history_max > 0 {
            while self.history.len() > self.history_max as usize {
                self.history.pop_front();
            }
        }
    }

    pub(crate) fn record_history_chunk(
        &mut self,
        page: String,
        items: Vec<TextItem>,
        new_entry: bool,
    ) {
        if items.is_empty() {
            return;
        }
        if !new_entry
            && let Some(last) = self.history.back_mut()
            && last.page == page
        {
            last.text.extend(items);
            return;
        }
        self.append_history(page, items);
    }

    pub(crate) fn run_text(
        &mut self,
        target: &str,
        tw: &crate::lsb::TpWord,
        wait: bool,
        keep_history: bool,
        already_read: bool,
    ) {
        self.last_text_target = Some(target.to_string());
        if self.scene.get(target).is_none() {
            let msgs: Vec<String> = self
                .scene
                .draw_order()
                .into_iter()
                .filter(|o| o.kind == Kind::Message)
                .map(|o| format!("{:?}", o.name))
                .collect();
            log::debug!(
                "TextIns target {target:?} (bytes {:02x?}) missing; existing message objects before stand-in: {msgs:?}",
                target.as_bytes()
            );
            match self.scene.retained(target) {
                Some((kind, props)) => {
                    let evs: Vec<&str> = props
                        .keys()
                        .map(|p| crate::lsb::prop_name(*p))
                        .filter(|n| n.starts_with("ON"))
                        .collect();
                    self.warn(&format!("mes:{target}"), &format!("TextIns into deleted message object {target:?}; re-creating it with its last properties"));
                    log::debug!(
                        "stand-in {target:?} inherits {} props of the deleted object (events {evs:?})",
                        props.len()
                    );
                    self.scene.create(target, kind, props);
                }
                None => {
                    self.warn(&format!("mes:{target}"), &format!("TextIns into never-created message object {target:?}; creating an empty stand-in (no event handlers)"));
                    self.scene.create(target, Kind::Message, HashMap::new());
                    // Texto retenido hasta que llegue el MesNew real
                    if let Some(object) = self.scene.get_mut(target) {
                        object.placeholder = true;
                    }
                }
            }
        }
        if let Some(object) = self.scene.get_mut(target) {
            object.ended_unnotified = false;
        }
        let condition_str = |cond: i32| -> &str {
            if cond < 0 {
                ""
            } else {
                tw.conditions
                    .get(cond as usize)
                    .map(String::as_str)
                    .unwrap_or("")
            }
        };
        let matches_live = |cond: i32| -> bool {
            let s = condition_str(cond);
            s.is_empty() || s == target
        };
        let matches_history = |cond: i32| -> bool {
            let s = condition_str(cond);
            s.is_empty() || s == target || s.contains("履歴")
        };
        let mut plan: Vec<Pending> = vec![];
        let mut cur: Vec<TextItem> = vec![];
        let mut hist_buf: Vec<TextItem> = vec![];
        let mut hist_new_entry = true;
        let mut last_live_style = TextStyle::default();
        let mut last_hist_style = TextStyle::default();
        let page = self
            .frames
            .last()
            .map(|frame| frame.script.name.clone())
            .unwrap_or_default();
        let decorator_style = |decor_idx: i32| -> TextStyle {
            let Some(d) = (decor_idx >= 0)
                .then(|| tw.decorators.get(decor_idx as usize))
                .flatten()
            else {
                return TextStyle::default();
            };
            let color = (d.raw[0] < 0x0100_0000).then_some(d.raw[0]);
            let font_style = (d.raw[2] > 0 && d.raw[2] < 16).then_some(d.raw[2] as u8);
            TextStyle { color, font_style }
        };
        let decorator_ruby = |decor_idx: i32| -> Option<&str> {
            (decor_idx >= 0)
                .then(|| tw.decorators.get(decor_idx as usize))
                .flatten()
                .map(|d| d.ruby.as_str())
                .filter(|r| !r.is_empty())
        };
        let flush = |plan: &mut Vec<Pending>,
                     cur: &mut Vec<TextItem>,
                     hist_buf: &mut Vec<TextItem>,
                     hist_new_entry: &mut bool| {
            if keep_history && !hist_buf.is_empty() {
                let has_content = hist_buf
                    .iter()
                    .any(|it| !matches!(it, TextItem::Style(_)));
                if has_content {
                    plan.push(Pending::History {
                        page: page.clone(),
                        items: std::mem::take(hist_buf),
                        new_entry: *hist_new_entry,
                    });
                    *hist_new_entry = false;
                } else {
                    hist_buf.clear();
                }
            }
            if !cur.is_empty() {
                plan.push(Pending::Text {
                    items: std::mem::take(cur),
                    already_read,
                });
            }
        };
        let has_chars = tw.body.iter().any(|g| {
            matches!(
                g,
                Glyph::Char { condition, .. } if matches_live(*condition)
            )
        });
        let mut body_idx = 0usize;
        while body_idx < tw.body.len() {
            let g = &tw.body[body_idx];
            body_idx += 1;
            match g {
                Glyph::Char {
                    ch,
                    decorator,
                    condition,
                    ..
                } => {
                    let style = decorator_style(*decorator);
                    if let Some(ruby) = decorator_ruby(*decorator) {
                        let mut base = ch.clone();
                        while let Some(Glyph::Char {
                            ch: next_ch,
                            decorator: next_dec,
                            condition: next_cond,
                            ..
                        }) = tw.body.get(body_idx)
                        {
                            if *next_dec == *decorator && *next_cond == *condition {
                                base.push_str(next_ch);
                                body_idx += 1;
                            } else {
                                break;
                            }
                        }
                        let item = TextItem::Ruby {
                            base,
                            ruby: ruby.to_string(),
                        };
                        if matches_live(*condition) {
                            if style != last_live_style {
                                cur.push(TextItem::Style(style));
                                last_live_style = style;
                            }
                            cur.push(item.clone());
                        }
                        if keep_history && matches_history(*condition) {
                            if style != last_hist_style {
                                hist_buf.push(TextItem::Style(style));
                                last_hist_style = style;
                            }
                            hist_buf.push(item);
                        }
                    } else {
                        if matches_live(*condition) {
                            if style != last_live_style {
                                cur.push(TextItem::Style(style));
                                last_live_style = style;
                            }
                            cur.push(TextItem::Char(ch.clone()));
                        }
                        if keep_history && matches_history(*condition) {
                            if style != last_hist_style {
                                hist_buf.push(TextItem::Style(style));
                                last_hist_style = style;
                            }
                            hist_buf.push(TextItem::Char(ch.clone()));
                        }
                    }
                }
                Glyph::Var { name, .. } => {
                    let v = self.lookup(name).cloned().unwrap_or_default().as_str();
                    let displayed: std::borrow::Cow<'_, str> = if let Some(t) = self
                        .translations
                        .get(&crate::text_export::menu_item_id(&v))
                    {
                        std::borrow::Cow::Borrowed(t.as_str())
                    } else if let Some(t) =
                        self.text_hook.as_deref().and_then(|h| h.resolve_text(&v))
                    {
                        std::borrow::Cow::Owned(t)
                    } else {
                        std::borrow::Cow::Borrowed(v.as_str())
                    };
                    for c in displayed.chars() {
                        if c == '\r' {
                            continue;
                        }
                        let item = if c == '\n' {
                            TextItem::Newline
                        } else {
                            TextItem::Char(c.to_string())
                        };
                        cur.push(item.clone());
                        if keep_history {
                            hist_buf.push(item);
                        }
                    }
                }
                Glyph::Return { kind } => match *kind {
                    brk::LINE => {
                        cur.push(TextItem::Newline);
                        if keep_history {
                            hist_buf.push(TextItem::Newline);
                        }
                    }
                    // <PS> sin letras (solo tags CG/audio): no es pausa de lectura.
                    brk::PAUSE if !has_chars => {
                        flush(&mut plan, &mut cur, &mut hist_buf, &mut hist_new_entry);
                    }
                    brk::PAUSE => {
                        flush(&mut plan, &mut cur, &mut hist_buf, &mut hist_new_entry);
                        plan.push(Pending::Pause);
                    }
                    // <PG> con diálogo: clic + 改ページ (script.html). Si ya hubo
                    // `<PS>`/`{PAUSE}` en el mismo TextIns, solo Clear (coalesce).
                    //
                    // <PG> **sin** Glyph::Char (logo/título: CREATECG→WAITPLAY→CHANGECG→<PG>→MESEND):
                    // solo Clear. **experimento** (COMPATIBILITY H10):
                    // el clic de lectura sobra (WAITPLAY CLICK o el botón ya cubren input);
                    // forzar clic deja negro muerto tras el logo / tras Iniciar.
                    //
                    // Tras `{PAUSE}`+`TEXTCLEAR` el `cur` ya se flusheó en el Event: un
                    // `<PG>` con `cur` vacío no debe pedir otro clic (**experimento** H10:
                    // el último `<PG>` tras STOPSND dejaba el cuadro
                    // vacío esperando un clic fantasma).
                    brk::PAGE if !has_chars => {
                        flush(&mut plan, &mut cur, &mut hist_buf, &mut hist_new_entry);
                        plan.push(Pending::Clear);
                        last_live_style = TextStyle::default();
                    }
                    brk::PAGE => {
                        let had_visible = cur
                            .iter()
                            .any(|it| !matches!(it, TextItem::Style(_)));
                        flush(&mut plan, &mut cur, &mut hist_buf, &mut hist_new_entry);
                        if had_visible && !plan_has_trailing_click_wait(&plan) {
                            plan.push(Pending::Click);
                        }
                        plan.push(Pending::Clear);
                        last_live_style = TextStyle::default();
                        last_hist_style = TextStyle::default();
                        hist_new_entry = true;
                    }
                    // <CLR> / other breaks: clear without an implied click-wait.
                    _ => {
                        flush(&mut plan, &mut cur, &mut hist_buf, &mut hist_new_entry);
                        plan.push(Pending::Clear);
                        last_live_style = TextStyle::default();
                    }
                },
                Glyph::Event { event } => {
                    flush(&mut plan, &mut cur, &mut hist_buf, &mut hist_new_entry);
                    if system_text_event_name(event) == Some("TEXTCLEAR") {
                        last_live_style = TextStyle::default();
                    }
                    plan.push(Pending::Notify(event.clone()));
                }
                Glyph::Img {
                    src,
                    align,
                    condition,
                } => {
                    let live = matches_live(*condition);
                    let hist = keep_history && matches_history(*condition);
                    if !live && !hist {
                        continue;
                    }
                    if let Some(source) = self.assets.data().resolve(src, IMAGE_EXTS) {
                        self.assets.request(&source);
                        let item = TextItem::Image {
                            source,
                            align: *align,
                        };
                        if live {
                            cur.push(item.clone());
                        }
                        if hist {
                            hist_buf.push(item);
                        }
                    } else {
                        self.warn(
                            &format!("inline-image:{src}"),
                            &format!("TextIns inline image not found: {src}"),
                        );
                    }
                }
                _ => {}
            }
        }
        flush(&mut plan, &mut cur, &mut hist_buf, &mut hist_new_entry);
        if log::log_enabled!(log::Level::Debug) {
            let tags: Vec<String> = tw
                .body
                .iter()
                .filter_map(|g| match g {
                    Glyph::Return { kind } => Some(format!("Return({kind})")),
                    Glyph::Event { event } => Some(format!(
                        "Event({})",
                        event
                            .trim_start_matches('\x01')
                            .split("\r\n")
                            .next()
                            .unwrap_or("")
                    )),
                    Glyph::Img { .. } => Some("Img".into()),
                    _ => None,
                })
                .collect();
            log::debug!("TextIns {target}: {} glyphs, tags {tags:?}", tw.body.len());
        }
        self.start_play(target, plan);
        if wait
            && !self
                .scene
                .get(target)
                .is_some_and(|object| object.placeholder)
        {
            self.state = State::WaitText {
                target: target.to_string(),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Event, Options, Playback, PmButton, PrevMenu, Vm};
    use crate::archive::GameData;
    use crate::assets::Assets;
    use crate::lsb::expr::{Env, Value};
    use crate::lsb::names::{Func, Prop};
    use crate::lsb::tpword::Glyph;
    use crate::scene::{Kind, TextItem};
    use std::collections::HashMap;
    use std::sync::Arc;

    #[test]
    fn textspd_and_txspf_set_speed_override() {
        // script.html TEXTSPD / TXSPF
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
                text_cps: 60.0,
                lookahead: 0,
                trace: false,
                show_text: false,
            },
        )
        .unwrap();
        vm.system_text_event("msg", "TEXTSPD", &["50".into(), "ON".into()]);
        let over = vm.text_char_ms.get("msg").copied().expect("TEXTSPD");
        assert!((over.ms - 50.0).abs() < f64::EPSILON);
        assert!(over.absolute);
        vm.system_text_event("msg", "TXSPF", &[]);
        assert_eq!(vm.text_char_ms["msg"].ms, 0.0);
        vm.system_text_event("msg", "TXSPN", &[]);
        assert!(!vm.text_char_ms.contains_key("msg"));
    }

    #[test]
    fn history_count_and_group_index_are_available() {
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

        vm.append_history("page".into(), vec![TextItem::Char("A".into())]);
        vm.append_history("page".into(), vec![TextItem::Char("B".into())]);
        assert_eq!(
            vm.call_engine(Func::GETHISTORYCOUNT, &[], &[]),
            Some(Value::Int(2))
        );
        assert!(!vm.unimpl.contains_key("func GetHistoryCount"));

        vm.scene.create(
            "grouped",
            Kind::Button,
            HashMap::from([(Prop::GROUPINDEX, Value::Int(7))]),
        );
        assert_eq!(
            vm.call_engine(Func::GETGROUPINDEX, &[Value::Str("grouped".into())], &[]),
            Some(Value::Int(7))
        );
        vm.prevmenus.insert(
            "menu".into(),
            PrevMenu {
                buttons: vec![PmButton {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                    src: String::new(),
                    src_selected: String::new(),
                    src_disabled: String::new(),
                    name: "grouped".into(),
                    group: 0,
                }],
                hover: None,
            },
        );
        assert_eq!(
            vm.call_engine(
                Func::GETGROUPINDEX,
                &[Value::Str("menu".into()), Value::Int(0)],
                &[],
            ),
            Some(Value::Int(7))
        );
    }

    #[test]
    fn text_audio_events_start_and_stop_named_channels() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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

        vm.system_text_event(
            "msg",
            "PLAYSND",
            &[
                "se.wav".into(),
                "VOICE".into(),
                "REPEAT".into(),
                "500".into(),
                "0".into(),
            ],
        );
        assert!(matches!(
            vm.events.last(),
            Some(Event::PlaySound {
                channel,
                file,
                volume,
                repeat: true,
            }) if channel == "VOICE" && file == "se.wav" && *volume == 0.5
        ));

        vm.system_text_event(
            "msg",
            "STOPSND",
            &["BGM".into(), "100".into(), "PASS".into()],
        );
        assert!(matches!(
            vm.events.last(),
            Some(Event::FadeSound {
                channel,
                duration_ms: 100,
            }) if channel == "BGM"
        ));
    }

    #[test]
    fn text_pause_and_mesoff_events_update_message_playback() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([(Prop::ONNOTIFY, Value::Str("ev.lsc".into()))]),
        );
        vm.ensure_play("msg");

        vm.system_text_event("msg", "PAUSE", &[]);
        assert!(vm.play_of("msg").unwrap().waiting_click);
        assert!(vm.get_prop("msg", Prop::TEXTPAUSED).truthy());

        // MESOFF encola ONNOTIFY; el script del juego oculta el 土台 (no hardcode local).
        vm.queue.clear();
        vm.system_text_event("msg", "MESOFF", &["100".into()]);
        assert!(
            vm.queue
                .iter()
                .any(|e| e.obj == "msg" && e.prop == Prop::ONNOTIFY),
            "MESOFF must notify the message box script"
        );
    }

    #[test]
    fn pause_holds_and_idle_waitplay_click_does_not() {
        use super::super::Pending;
        use std::collections::VecDeque;

        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
        );
        // {PAUSE} (Notify de sistema) espera clic; el plan sigue con Clear (como <CLR>),
        // no con un glifo <PG>, así que no hay segunda espera (H10). WAITPLAY CLICK solo
        // espera mientras el objetivo sigue ocupado.
        let mut plan = VecDeque::new();
        plan.push_back(Pending::Text {
            items: vec![TextItem::Char("あ".into())],
            already_read: false,
        });
        plan.push_back(Pending::Notify("\x01PAUSE\r\n".into()));
        plan.push_back(Pending::Notify("\x01TEXTCLEAR".into()));
        plan.push_back(Pending::Clear);
        plan.push_back(Pending::Notify("\x01MESOFF".into()));
        plan.push_back(Pending::Notify("\x01WAITPLAY\r\n背景\r\nCLICK".into()));
        plan.push_back(Pending::Notify("MESEND".into()));
        vm.scene.get_mut("msg").unwrap().play = Some(Playback {
            plan,
            ..Playback::default()
        });

        vm.update(0.0, 0);
        assert!(vm.play_of("msg").unwrap().waiting_click, "PAUSE must wait");
        assert!(vm.play_of("msg").is_some(), "must not reach MESEND yet");

        vm.click();
        vm.update(16.0, 0);
        // WAITPLAY 背景 CLICK con el objetivo ya quieto no abre otro clic
        // (イベント.lsb: la espera es solo mientras sigue reproduciéndose).
        let mut saw_wait = false;
        for step in 0..6 {
            vm.update(32.0 + step as f64 * 16.0, 0);
            if vm
                .play_of("msg")
                .is_some_and(|playback| playback.waiting_click || playback.wait_for.is_some())
            {
                saw_wait = true;
            }
        }
        assert!(
            !saw_wait,
            "idle WAITPLAY CLICK must not wait for another click"
        );
        assert!(
            !vm.play_of("msg").is_some(),
            "MESEND should finish playback without an extra click"
        );
    }

    #[test]
    fn page_break_without_chars_does_not_wait() {
        // Logo/título: solo events + <PG> + MESEND → no clic de lectura.
        use crate::lsb::tpword::{TpWord, brk};

        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
        );
        let tw = TpWord {
            version: 105,
            body: vec![
                Glyph::Event {
                    event: "\x01WAITPLAY\r\n背景\r\nCLICK".into(),
                },
                Glyph::Return { kind: brk::PAGE },
                Glyph::Event {
                    event: "MESEND".into(),
                },
            ],
            ..TpWord::default()
        };
        vm.run_text("msg", &tw, true, false, false);
        vm.update(0.0, 0);
        assert!(
            !vm.wants_click(),
            "CG-only <PG> must not demand a reading click"
        );
    }

    #[test]
    fn page_break_glyph_waits_for_click_then_clears() {
        // docs/livenovel/script.html <PG>: espera clic y luego cambia de página.
        use crate::lsb::tpword::{TpWord, brk};

        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
        );
        let tw = TpWord {
            version: 105,
            body: vec![
                Glyph::Char {
                    ch: "a".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Return { kind: brk::PAGE },
            ],
            ..TpWord::default()
        };
        vm.run_text("msg", &tw, true, false, false);
        vm.update(0.0, 0);
        assert!(
            vm.wants_click(),
            "<PG> must wait for a click after showing text"
        );
        assert!(vm.play_of("msg").is_some());
        vm.click();
        vm.update(16.0, 0);
        assert!(!vm.wants_click(), "click should release the <PG> wait");
        assert!(
            !vm.play_of("msg").is_some(),
            "page break should finish playback after the click"
        );
        let text = vm
            .scene
            .get("msg")
            .map(|obj| obj.str(Prop::TEXT))
            .unwrap_or_default();
        assert!(
            text.is_empty(),
            "page break clears the message after the click, got {text:?}"
        );
    }

    #[test]
    fn page_break_after_pause_glyph_does_not_demand_a_second_click() {
        // `<PS>` y luego `<PG>` en un TextIns: una espera de clic y luego Clear.
        use crate::lsb::tpword::{TpWord, brk};

        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
        );
        let tw = TpWord {
            version: 105,
            body: vec![
                Glyph::Char {
                    ch: "a".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Return { kind: brk::PAUSE },
                Glyph::Return { kind: brk::PAGE },
            ],
            ..TpWord::default()
        };
        vm.run_text("msg", &tw, true, false, false);
        vm.update(0.0, 0);
        assert!(vm.wants_click(), "first click-wait from <PS>/<PG> coalesce");
        vm.click();
        vm.update(16.0, 0);
        assert!(
            !vm.wants_click(),
            "coalesced <PG> must not require a second click"
        );
        assert!(!vm.play_of("msg").is_some());
    }

    #[test]
    fn page_break_after_pause_system_event_does_not_demand_a_second_click() {
        // LiveNovel pattern: {PAUSE}, optional {TEXTCLEAR}, then <PG>.
        use crate::lsb::tpword::{TpWord, brk};

        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
        );
        let tw = TpWord {
            version: 105,
            body: vec![
                Glyph::Char {
                    ch: "a".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Event {
                    event: "\x01PAUSE\r\n".into(),
                },
                Glyph::Event {
                    event: "\x01TEXTCLEAR".into(),
                },
                Glyph::Return { kind: brk::PAGE },
            ],
            ..TpWord::default()
        };
        vm.run_text("msg", &tw, true, false, false);
        vm.update(0.0, 0);
        assert!(vm.wants_click(), "{{PAUSE}} must wait");
        vm.click();
        vm.update(16.0, 0);
        assert!(
            !vm.wants_click(),
            "<PG> after {{PAUSE}}/{{TEXTCLEAR}} must not wait again"
        );
        assert!(!vm.play_of("msg").is_some());
    }

    /// Novela LiveNovel: `{PAUSE}` + `TEXTCLEAR` (ONNOTIFY, sin `\x01`) + `<PG>`, luego
    /// otro `<PG>` tras STOPSND. El segundo no debe dejar clic con el cuadro vacío.
    #[test]
    fn trailing_page_after_pause_does_not_phantom_click() {
        use crate::lsb::tpword::{TpWord, brk};

        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
        );
        let tw = TpWord {
            version: 105,
            body: vec![
                Glyph::Char {
                    ch: "a".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Event {
                    event: "\x01PAUSE\r\n".into(),
                },
                Glyph::Event {
                    event: "TEXTCLEAR".into(),
                },
                Glyph::Return { kind: brk::PAGE },
                Glyph::Event {
                    event: "\x01STOPSND\r\n".into(),
                },
                Glyph::Return { kind: brk::PAGE },
                Glyph::Event {
                    event: "MESEND".into(),
                },
            ],
            ..TpWord::default()
        };
        vm.run_text("msg", &tw, true, false, false);
        vm.update(0.0, 0);
        assert!(vm.wants_click(), "first PAUSE waits");
        vm.click();
        for step in 0..8 {
            vm.update(16.0 + step as f64, 0);
            assert!(
                !vm.wants_click(),
                "no phantom click after PAUSE/TEXTCLEAR/<PG> (step {step})"
            );
            if !vm.play_of("msg").is_some() {
                break;
            }
        }
        assert!(
            !vm.play_of("msg").is_some(),
            "MESEND should finish without a second click"
        );
    }

    #[test]
    fn message_caret_advances_with_shown_text() {
        use super::super::Pending;
        use std::collections::VecDeque;

        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([
                (Prop::FONTHEIGHT, Value::Int(22)),
                (Prop::WIDTH, Value::Int(600)),
            ]),
        );
        let mut plan = VecDeque::new();
        plan.push_back(Pending::Text {
            items: vec![TextItem::Char("あ".into()), TextItem::Char("い".into())],
            already_read: false,
        });
        plan.push_back(Pending::Click);
        vm.scene.get_mut("msg").unwrap().play = Some(Playback {
            plan,
            ..Playback::default()
        });
        vm.update(0.0, 0);
        let caret_x = vm.get_prop("msg", Prop::CARETX).as_int();
        let caret_h = vm.get_prop("msg", Prop::CARETHEIGHT).as_int();
        assert_eq!(caret_h, 22);
        assert!(
            caret_x > 20,
            "CARETX must advance past the start for メッセージカーソル (got {caret_x})"
        );
    }

    #[test]
    fn click_reveal_advances_message_caret() {
        use super::super::Pending;
        use std::collections::VecDeque;

        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
        let assets = Arc::new(Assets::new(data, 2, 64));
        let mut vm = Vm::new(
            assets,
            "ゲームメイン.lsb",
            Options {
                pick: None,
                trace_conds: false,
                screen: (800, 600),
                cinema_ms: 0.0,
                // Un glifo por tick: el clic tiene que volcar el resto y mover CARETX.
                text_cps: 1.0,
                lookahead: 50,
                trace: false,
                show_text: false,
            },
        )
        .unwrap();
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([
                (Prop::FONTHEIGHT, Value::Int(22)),
                (Prop::WIDTH, Value::Int(600)),
                (Prop::TEXTDELAY, Value::Int(1000)),
            ]),
        );
        let chars = ["あ", "い", "う", "え", "お", "か", "き", "く"];
        let mut plan = VecDeque::new();
        plan.push_back(Pending::Text {
            items: chars
                .iter()
                .map(|ch| TextItem::Char((*ch).into()))
                .collect(),
            already_read: false,
        });
        plan.push_back(Pending::Click);
        vm.scene.get_mut("msg").unwrap().play = Some(Playback {
            plan,
            ..Playback::default()
        });
        vm.now = 0.0;
        vm.update(0.0, 0);
        let mid = vm.get_prop("msg", Prop::CARETX).as_int();
        assert!(mid > 0, "typewriter should have moved the caret a bit");
        vm.click();
        let after = vm.get_prop("msg", Prop::CARETX).as_int();
        assert!(
            after > mid,
            "click reveal must sync CARETX past the mid-typewriter pen ({mid} -> {after})"
        );
    }

    #[test]
    fn playmovie_resolves_wmv_path_to_existing_movie_source() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "bg",
            Kind::Movie,
            HashMap::from([(
                Prop::SOURCE,
                Value::Str("MOVIE\\なつみ家外観（昼のみ）.wmv".into()),
            )]),
        );
        vm.scene.create("msg", Kind::Message, HashMap::new());
        vm.ensure_play("msg");

        vm.system_text_event(
            "msg",
            "PLAYMOVIE",
            &[
                "なつみ家外観（昼のみ）.wmv".into(),
                "256".into(),
                "C".into(),
                "C".into(),
                "WAIT".into(),
                "TRUE".into(),
                "0".into(),
            ],
        );

        assert!(vm.warned.contains("playmovie:bg"));
        assert!(!vm.warned.contains("playmovie:なつみ家外観（昼のみ）.wmv"));
        assert!(!vm.warned.contains("playmovie:missing-target"));
        assert!(vm.play_of("msg").unwrap().wait_for.is_none());
    }

    #[test]
    fn history_text_is_recorded_only_when_requested_and_obeys_the_limit() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create("msg", Kind::Message, HashMap::new());
        let text = crate::lsb::TpWord {
            body: vec![Glyph::Char {
                ch: "A".into(),
                decorator: -1,
                link: -1,
                speed: 0,
                condition: -1,
            }],
            ..crate::lsb::TpWord::default()
        };

        vm.run_text("msg", &text, false, false, false);
        assert_eq!(vm.history.len(), 0);
        vm.scene.clear_plays();
        vm.run_text("msg", &text, false, true, false);
        assert_eq!(vm.history.len(), 1);
        vm.append_history("page".into(), vec![TextItem::Char("B".into())]);
        vm.history_max = 1;
        vm.append_history("page".into(), vec![TextItem::Char("C".into())]);
        assert_eq!(vm.history.len(), 1);
        assert_eq!(
            vm.history.front().map(|entry| entry.text.as_slice()),
            Some([TextItem::Char("C".into())].as_slice())
        );
    }

    #[test]
    fn page_break_fires_onplayend_and_advances_via_index_or_textclr() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create(
            "msg",
            Kind::Message,
            HashMap::from([(Prop::ONPLAYEND, Value::Str("page_end.lsb".into()))]),
        );
        let text = crate::lsb::TpWord {
            body: vec![
                Glyph::Char {
                    ch: "A".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Return {
                    kind: crate::lsb::tpword::brk::PAGE,
                },
                Glyph::Char {
                    ch: "B".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Return {
                    kind: crate::lsb::tpword::brk::PAGE,
                },
            ],
            ..crate::lsb::TpWord::default()
        };

        vm.run_text("msg", &text, false, false, false);
        assert_eq!(vm.get_prop("msg", Prop::INDEX), Value::Int(0));
        assert_eq!(vm.get_prop("msg", Prop::COUNT), Value::Int(2));

        vm.update_plays();
        assert!(vm.play_of("msg").unwrap().waiting_click);
        assert_eq!(vm.get_prop("msg", Prop::TEXT), Value::Str("A".into()));
        assert!(
            vm.queue
                .iter()
                .any(|ev| ev.obj == "msg" && ev.prop == Prop::ONPLAYEND),
            "page break must fire ONPLAYEND so novel system scripts create メッセージカーソル"
        );
        vm.queue.clear();

        // Script advances to page 1 by setting PR_INDEX = 1.
        assert_eq!(
            vm.call_engine(
                Func::SETPROP,
                &[
                    Value::Str("msg".into()),
                    Value::Int(i64::from(Prop::INDEX) - 1),
                    Value::Int(1),
                ],
                &[]
            ),
            Some(Value::Bool(true))
        );
        assert!(!vm.play_of("msg").unwrap().waiting_click);

        vm.update_plays();
        assert!(vm.play_of("msg").unwrap().waiting_click);
        assert_eq!(vm.get_prop("msg", Prop::TEXT), Value::Str("B".into()));
        assert!(
            vm.queue
                .iter()
                .any(|ev| ev.obj == "msg" && ev.prop == Prop::ONPLAYEND)
        );
    }

    #[test]
    fn cp932_hash_escapes_expand_variables_without_corrupting_layer_tags() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.assign("ロゴボイス", Value::Str("voice01.ogg".into()));
        assert_eq!(
            vm.expand_system_event_arg("?#131#141#131#083#131#123#131#067#131#088"),
            "voice01.ogg"
        );
        assert_eq!(vm.expand_system_event_arg("#1"), "#1");
        assert_eq!(vm.expand_system_event_arg("#12"), "#12");
    }

    #[test]
    fn tpword_decorators_preserve_inline_colors_in_dialogue_and_backlog() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create("msg", Kind::Message, HashMap::new());
        let text = crate::lsb::TpWord {
            decorators: vec![
                crate::lsb::tpword::Decorator {
                    raw: [0xFFFF_FFFF, 0xFFFF_FFFF, 0, 0xFFFF_FFFF],
                    ruby: String::new(),
                },
                crate::lsb::tpword::Decorator {
                    raw: [0x00FF_AAAA, 0xFFFF_FFFF, 1, 0xFFFF_FFFF],
                    ruby: String::new(),
                },
            ],
            body: vec![
                Glyph::Char {
                    ch: "春".into(),
                    decorator: 1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Return { kind: super::brk::PAGE },
                Glyph::Char {
                    ch: "花".into(),
                    decorator: 0,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
            ],
            ..crate::lsb::TpWord::default()
        };

        vm.run_text("msg", &text, false, true, false);
        vm.update_plays();
        let msg = vm.scene.get("msg").unwrap();
        assert!(
            msg.text.iter().any(|it| matches!(
                it,
                TextItem::Style(st) if st.color == Some(0x00FF_AAAA) && st.font_style == Some(1)
            )),
            "dialogue must preserve inline TpWord decorator color/style: {:?}",
            msg.text
        );
        let hist = &vm.history.back().unwrap().text;
        assert!(
            hist.iter()
                .any(|it| matches!(it, TextItem::Style(st) if st.color == Some(0x00FF_AAAA))),
            "backlog must preserve inline decorator colors: {hist:?}"
        );
        // Unread second page ("花") must NOT be dumped into backlog before the page break advances
        assert_eq!(
            vm.history.len(),
            1,
            "future unread page after brk::PAGE must not appear in backlog yet"
        );
        vm.click();
        vm.update_plays();
        assert_eq!(vm.history.len(), 2);
        let combined = vm.build_history_items(false);
        assert!(
            combined.iter().any(|it| matches!(it, TextItem::Newline)),
            "backlog must separate brk::PAGE turns with a newline: {combined:?}"
        );
    }

    #[test]
    fn textpaused_holds_playback_until_cleared() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create("msg", Kind::Message, HashMap::new());
        let text = crate::lsb::TpWord {
            body: vec![
                Glyph::Char {
                    ch: "A".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Event {
                    event: "\u{1}PAUSE\r\n".into(),
                },
                Glyph::Char {
                    ch: "B".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
            ],
            ..crate::lsb::TpWord::default()
        };
        vm.run_text("msg", &text, false, false, false);
        // Simulate MESON holding TEXTPAUSED=1 before playback starts
        vm.apply_set_prop("msg", Prop::TEXTPAUSED, Value::Bool(true));
        vm.update_plays();
        assert_eq!(
            vm.get_prop("msg", Prop::TEXT),
            Value::Str(String::new()),
            "TEXTPAUSED=1 must hold text playback until cleared"
        );
        // MESON finishes and clears TEXTPAUSED=0 -> chunk 1 plays and stops at PAUSE
        vm.apply_set_prop("msg", Prop::TEXTPAUSED, Value::Bool(false));
        vm.update_plays();
        assert_eq!(vm.get_prop("msg", Prop::TEXT), Value::Str("A".into()));
        assert!(vm.play_of("msg").unwrap().waiting_click);
    }

    #[test]
    fn wait_sysevent_pauses_and_respects_click_mode_and_quakestop() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
        vm.scene.create("msg", Kind::Message, HashMap::new());
        vm.now = 100.0;
        let text = crate::lsb::TpWord {
            body: vec![
                Glyph::Char {
                    ch: "A".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Event {
                    event: "\u{1}WAIT\r\n2000\r\nNORMAL\r\nNORMAL".into(),
                },
                Glyph::Char {
                    ch: "B".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Event {
                    event: "\u{1}WAIT\r\n2000\r\nCLICK\r\nSKIP".into(),
                },
                Glyph::Char {
                    ch: "C".into(),
                    decorator: -1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
            ],
            ..crate::lsb::TpWord::default()
        };
        vm.run_text("msg", &text, false, false, false);
        vm.update_plays();
        assert_eq!(vm.get_prop("msg", Prop::TEXT), Value::Str("A".into()));
        // NORMAL wait must NOT be skipped by click
        vm.click();
        vm.update_plays();
        assert_eq!(vm.get_prop("msg", Prop::TEXT), Value::Str("A".into()));
        // Advancing past 2000ms reaches B and enters CLICK wait
        vm.now = 2200.0;
        vm.update_plays();
        assert_eq!(vm.get_prop("msg", Prop::TEXT), Value::Str("AB".into()));
        // CLICK wait IS skipped by click
        vm.click();
        vm.update_plays();
        assert_eq!(vm.get_prop("msg", Prop::TEXT), Value::Str("ABC".into()));

        // QUAKESTOP clears active quake
        vm.system_text_event(
            "msg",
            "QUAKE",
            &["bg".into(), "Q".into(), "0".into(), "10".into(), "10".into(), "5000".into(), "50".into()],
        );
        assert!(vm.quake.is_some());
        vm.system_text_event("msg", "QUAKESTOP", &["0".into()]);
        assert!(vm.quake.is_none());
    }

    #[test]
    fn text_hook_end_to_end_translates_step_text_ins_vars_and_history() {
        let _guard = crate::text::TEST_STATE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use crate::lsb::{CmdType, Command, Field, LiveParser, OpeData, Param, TpWord, op};
        use crate::text_hook::TextHook;

        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = GameData::open(&p).unwrap();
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
                lookahead: 0,
                trace: false,
                show_text: false,
            },
        )
        .unwrap();
        vm.scene.create(
            "メッセージボックス",
            Kind::Message,
            HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
        );
        vm.assign("ヒーロー", Value::Str("勇者".into()));

        let payload = TextHook::encode(
            true,
            &[("十弥", "时弥")],
            &[],
            &[
                ("「おはよう」", "【Retrom实测】鲷鱼烧·邋遢·骤"),
                ("勇者", "勇者大人"),
            ],
        );
        vm.set_text_hook(Some(Arc::new(TextHook::parse(&payload).unwrap())));

        let mut body: Vec<Glyph> = "十弥"
            .chars()
            .map(|c| Glyph::Char {
                ch: c.to_string(),
                decorator: -1,
                link: -1,
                speed: 0,
                condition: -1,
            })
            .collect();
        body.push(Glyph::Return {
            kind: crate::lsb::tpword::brk::LINE,
        });
        body.extend("「おはよう」".chars().map(|c| Glyph::Char {
            ch: c.to_string(),
            decorator: -1,
            link: -1,
            speed: 0,
            condition: -1,
        }));
        body.push(Glyph::Return {
            kind: crate::lsb::tpword::brk::LINE,
        });
        body.push(Glyph::Var {
            name: "ヒーロー".into(),
            hist: false,
        });

        let cmd = Command {
            kind: CmdType::TextIns as u8,
            indent: 0,
            mute: false,
            not_update: false,
            line_no: 10,
            fields: vec![
                (
                    "Target",
                    Field::Expr(LiveParser {
                        entries: vec![OpeData {
                            op: op::TO,
                            name: "____0".into(),
                            func: None,
                            operands: vec![Param::Str("メッセージボックス".into())],
                        }],
                    }),
                ),
                ("Text", Field::Text(Box::new(TpWord { body, ..TpWord::default() }))),
                (
                    "Hist",
                    Field::Expr(LiveParser {
                        entries: vec![OpeData {
                            op: op::TO,
                            name: "____1".into(),
                            func: None,
                            operands: vec![Param::Flag(true)],
                        }],
                    }),
                ),
                (
                    "Wait",
                    Field::Expr(LiveParser {
                        entries: vec![OpeData {
                            op: op::TO,
                            name: "____2".into(),
                            func: None,
                            operands: vec![Param::Flag(false)],
                        }],
                    }),
                ),
            ],
        };

        vm.step_text_ins(0, &cmd, 1, false);
        vm.update_plays();

        assert_eq!(
            vm.get_prop("メッセージボックス", Prop::TEXT),
            Value::Str("时弥\r\n【Retrom实测】鲷鱼烧·邋遢·骤\r\n勇者大人".into())
        );
        let hist_items = vm.build_history_items(false);
        let hist_text: String = hist_items
            .iter()
            .map(|it| match it {
                TextItem::Newline => "\n",
                TextItem::Char(s) => s.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(hist_text, "时弥\n【Retrom实测】鲷鱼烧·邋遢·骤\n勇者大人");
        vm.set_text_hook(None);
    }

    #[test]
    fn tpword_ruby_decorator_groups_contiguous_base_chars_for_live_and_history() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let data = crate::archive::GameData::open(&p).unwrap();
        let assets = std::sync::Arc::new(crate::assets::Assets::new(data, 2, 64));
        let mut vm = Vm::new(
            assets,
            "ゲームメイン.lsb",
            crate::vm::Options {
                pick: None,
                trace_conds: false,
                screen: (800, 600),
                cinema_ms: 0.0,
                text_cps: 0.0,
                lookahead: 0,
                trace: false,
                show_text: false,
            },
        )
        .unwrap();
        vm.scene
            .create("メッセージボックス", Kind::Message, HashMap::new());
        let tw = crate::lsb::TpWord {
            version: 102,
            decorators: vec![
                crate::lsb::tpword::Decorator {
                    ruby: String::new(),
                    raw: [u32::MAX, u32::MAX, 0, 0],
                },
                crate::lsb::tpword::Decorator {
                    ruby: "ぜんらとうこうスクール".into(),
                    raw: [0x00FF_AAAA, u32::MAX, 1, 0],
                },
            ],
            body: vec![
                Glyph::Char {
                    ch: "「".into(),
                    decorator: 0,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Char {
                    ch: "全".into(),
                    decorator: 1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Char {
                    ch: "裸".into(),
                    decorator: 1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Char {
                    ch: "登".into(),
                    decorator: 1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Char {
                    ch: "校".into(),
                    decorator: 1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Char {
                    ch: "学".into(),
                    decorator: 1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Char {
                    ch: "園".into(),
                    decorator: 1,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
                Glyph::Char {
                    ch: "」".into(),
                    decorator: 0,
                    link: -1,
                    speed: 0,
                    condition: -1,
                },
            ],
            ..Default::default()
        };

        vm.run_text("メッセージボックス", &tw, false, true, false);
        vm.update_plays();

        let obj = vm.scene.get("メッセージボックス").unwrap();
        assert!(obj.text.iter().any(|it| matches!(
            it,
            TextItem::Ruby { base, ruby }
            if base == "全裸登校学園" && ruby == "ぜんらとうこうスクール"
        )));
        assert_eq!(
            vm.get_prop("メッセージボックス", Prop::TEXT),
            Value::Str("「全裸登校学園」".into())
        );
        let hist = vm.build_history_items(false);
        assert!(hist.iter().any(|it| matches!(
            it,
            TextItem::Ruby { base, ruby }
            if base == "全裸登校学園" && ruby == "ぜんらとうこうスクール"
        )));
    }
}
