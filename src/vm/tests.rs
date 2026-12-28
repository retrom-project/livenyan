use super::*;
use crate::archive::GameData;
use crate::lsb::tpword::Glyph;

#[test]
fn caption_width_estimate_treats_latin_accents_as_half_width() {
    assert_eq!(caption_char_width('ó'), 0.55);
    assert_eq!(caption_char_width('¿'), 0.55);
    assert_eq!(caption_char_width('姉'), 1.0);
}

#[test]
fn get_prop_visible_defaults_true_for_missing_objects() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
    let data = GameData::open(&path).unwrap();
    let assets = Arc::new(Assets::new(data, 2, 64));
    let mut vm = Vm::new(
        assets,
        "ゲームメイン.lsb",
        Options {
            screen: (800, 600),
            cinema_ms: 0.0,
            text_cps: 0.0,
            lookahead: 0,
            trace: false,
            trace_conds: false,
            pick: None,
            show_text: false,
        },
    )
    .unwrap();
    // Tras ObjDel, GetProp(VISIBLE) es false → __vis oculta el objeto hasta ONPLAYING.
    assert_eq!(
        vm.get_prop("deleted-object", Prop::VISIBLE),
        Value::Bool(false)
    );
    assert_eq!(
        vm.get_prop("no-such-object", Prop::VISIBLE),
        Value::Bool(false)
    );
    assert_eq!(
        vm.call_engine(Func::EXISTS, &[Value::Str("no-such-object".into())], &[]),
        Some(Value::Bool(false))
    );
}

#[test]
fn set_check_and_get_check_track_menu_item_state() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
    let data = GameData::open(&path).unwrap();
    let assets = Arc::new(Assets::new(data, 2, 64));
    let mut vm = Vm::new(
        assets,
        "ゲームメイン.lsb",
        Options {
            screen: (800, 600),
            cinema_ms: 0.0,
            text_cps: 0.0,
            lookahead: 0,
            trace: false,
            trace_conds: false,
            pick: None,
            show_text: false,
        },
    )
    .unwrap();
    assert_eq!(
        vm.call_engine(
            Func::GETCHECK,
            &[Value::Str("ロードメニュー".into()), Value::Int(3)],
            &[]
        ),
        Some(Value::Bool(false))
    );
    assert_eq!(
        vm.call_engine(
            Func::SETCHECK,
            &[
                Value::Str("ロードメニュー".into()),
                Value::Int(3),
                Value::Bool(true),
            ],
            &[]
        ),
        Some(Value::Bool(true))
    );
    assert_eq!(
        vm.call_engine(
            Func::GETCHECK,
            &[Value::Str("ロードメニュー".into()), Value::Int(3)],
            &[]
        ),
        Some(Value::Bool(true))
    );
    // Sin captura aún → TRUE diferido (pedido encolado para el próximo render).
    assert_eq!(
        vm.call_engine(
            Func::SAVESCREEN,
            &[Value::Str("mem:__workscr.gal".into())],
            &[]
        ),
        Some(Value::Bool(true)),
        "SaveScreen queues capture when no CPU frame yet"
    );
    assert!(!vm.pending_savescreen.is_empty());
    let _ = vm.take_pending_savescreen();
    let tmp = std::env::temp_dir().join("livenyan_copyfile_vfs");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    vm.save_dir = tmp.clone();
    assert_eq!(
        vm.call_engine(
            Func::SAVESCREEN,
            &[Value::Str("mem:__savescr.gal".into())],
            &[]
        ),
        Some(Value::Bool(true))
    );
    let reqs = vm.take_pending_savescreen();
    assert_eq!(reqs.len(), 1);
    assert!(vm.complete_savescreen(
        &reqs[0],
        2,
        2,
        vec![
            255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
        ],
    ));
    assert!(vm.mem_files.contains_key("__savescr.gal"));
    assert_eq!(
        vm.call_engine(
            Func::COPYFILE,
            &[
                Value::Str("mem:__savescr.gal".into()),
                Value::Str("save:__savescr3.gal".into()),
            ],
            &[]
        ),
        Some(Value::Bool(true))
    );
    assert!(crate::save::read_save_blob(&tmp, "__savescr3.gal").is_some());
    let _ = std::fs::remove_dir_all(&tmp);
    assert_eq!(
        vm.call_engine(Func::SETWALLPAPER, &[Value::Str("x.gal".into())], &[]),
        Some(Value::Bool(false))
    );
    assert!(
        !vm.warned
            .iter()
            .any(|w| w.contains("unimpl:func") || w.contains("SetCheck")),
        "must not emit unimpl:func for documented unsupported APIs: {:?}",
        vm.warned
    );
}

#[test]
fn index_of_menu_returns_the_matching_item_or_minus_one() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
    let data = GameData::open(&path).unwrap();
    let assets = Arc::new(Assets::new(data, 2, 64));
    let mut vm = Vm::new(
        assets,
        "ゲームメイン.lsb",
        Options {
            screen: (800, 600),
            cinema_ms: 0.0,
            text_cps: 0.0,
            lookahead: 0,
            trace: false,
            trace_conds: false,
            pick: None,
            show_text: false,
        },
    )
    .unwrap();
    vm.scene.create(
        "menu",
        Kind::Menu,
        std::collections::HashMap::from([(Prop::TEXT, Value::Str("one\r\ntwo".into()))]),
    );
    assert_eq!(
        vm.call_engine(
            Func::INDEXOFMENU,
            &[Value::Str("menu".into()), Value::Str("two".into())],
            &[]
        ),
        Some(Value::Int(1))
    );
    assert_eq!(
        vm.call_engine(
            Func::INDEXOFMENU,
            &[Value::Str("menu".into()), Value::Str("missing".into())],
            &[]
        ),
        Some(Value::Int(-1))
    );
    vm.state = State::Menu {
        name: "menu".into(),
        choices: vec!["only".into()],
        values: vec!["only".into()],
        var: String::new(),
    };
    assert_eq!(
        vm.call_engine(
            Func::INDEXOFMENU,
            &[Value::Str("menu".into()), Value::Str("only".into())],
            &[]
        ),
        Some(Value::Int(0))
    );
}

#[test]
fn wipe_flash_peaks_mid_for_white_black() {
    let f = wipe::WipeFlash::white_black(0.0, 1000.0, true);
    assert_eq!(f.rgba(0.0).map(|c| c.3), Some(0));
    assert_eq!(f.rgba(500.0).map(|c| c.3), Some(255));
    assert_eq!(f.rgba(1000.0), None);
    let flash = wipe::WipeFlash::flash(0.0, 1000.0);
    assert_eq!(flash.rgba(0.0).map(|c| c.3), Some(255));
    assert!(flash.rgba(500.0).map(|c| c.3).unwrap() < 255);
}

fn literal(value: Param) -> LiveParser {
    LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::TO,
            name: String::new(),
            func: None,
            operands: vec![value],
        }],
    }
}

fn flip_command(act: i32, time: i32, delete: bool, wipe: i32, targets: &[&str]) -> Command {
    Command {
        kind: CmdType::Flip as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 0,
        fields: vec![
            ("Act", crate::lsb::Field::Expr(literal(Param::Int(act)))),
            ("Time", crate::lsb::Field::Expr(literal(Param::Int(time)))),
            (
                "Delete",
                crate::lsb::Field::Expr(literal(Param::Int(i32::from(delete)))),
            ),
            ("Wipe", crate::lsb::Field::Expr(literal(Param::Int(wipe)))),
            (
                "Targets",
                crate::lsb::Field::Exprs(
                    targets
                        .iter()
                        .map(|name| literal(Param::Str((*name).into())))
                        .collect(),
                ),
            ),
        ],
    }
}

#[test]
fn click_uses_the_image_file_when_width_and_height_are_unset() {
    let mut vm = fixture_vm();
    let mut props = HashMap::new();
    props.insert(Prop::SOURCE, Value::Str("bg.gal".into()));
    props.insert(Prop::LEFT, Value::Int(0));
    props.insert(Prop::TOP, Value::Int(0));
    props.insert(Prop::ONLBTNDOWN, Value::Str("pick".into()));
    vm.scene.create("thumb", Kind::Image, props);
    vm.click_at(1.0, 1.0, false);
    assert!(vm.queue.iter().any(|event| event.obj == "thumb"));

    vm.scene.set("thumb", Prop::IGNOREMOUSE, Value::Int(1));
    let queued = vm.queue.len();
    vm.click_at(1.0, 1.0, false);
    assert_eq!(vm.queue.len(), queued);
}

#[test]
fn empty_stay_parks_the_old_plate_and_keeps_this_frame() {
    let mut vm = fixture_vm();
    vm.scene.set_cohort(1);
    vm.scene.create("title", Kind::Image, HashMap::new());
    vm.scene.create("box", Kind::Message, HashMap::new());
    vm.scene.set_cohort(2);
    vm.scene.create("gallery", Kind::Image, HashMap::new());
    vm.step_flip(&flip_command(1, 0, false, 0, &[]));
    assert!(vm.scene.get("title").is_some());
    assert!(!vm.scene.names().iter().any(|name| name == "title"));
    assert!(vm.scene.names().iter().any(|name| name == "gallery"));
    assert!(vm.scene.names().iter().any(|name| name == "box"));

    vm.scene.create("thumb", Kind::Image, HashMap::new());
    vm.scene.mark_presented(&["gallery".into(), "thumb".into()]);
    vm.step_flip(&flip_command(1, 0, true, 0, &[]));
    assert!(vm.scene.names().iter().any(|name| name == "title"));
    assert!(vm.scene.get("gallery").is_none());
    assert!(vm.scene.get("thumb").is_none());
    assert!(vm.scene.get("box").is_some());

    vm.scene.create("gallery", Kind::Image, HashMap::new());
    vm.step_flip(&flip_command(1, 0, false, 0, &[]));
    assert!(vm.scene.get("thumb").is_none());
    assert!(vm.scene.names().iter().any(|name| name == "gallery"));
    assert!(!vm.scene.names().iter().any(|name| name == "title"));
}

#[test]
fn enter_fade_lasts_the_whole_flip_time() {
    let mut vm = fixture_vm();
    vm.now = 1000.0;
    vm.scene.set_cohort(1);
    vm.scene.create("title", Kind::Image, HashMap::new());
    vm.scene.set_cohort(2);
    vm.scene.create("gallery", Kind::Image, HashMap::new());
    vm.scene.set_cohort(2);
    vm.step_flip(&flip_command(1, 500, true, 1, &[]));
    let fade = vm.wipe_fade.as_ref().unwrap();
    assert_eq!(fade.dur_ms, 500.0);
    assert!(fade.out.contains("title"));
    assert!(fade.inn.contains("gallery"));
    assert!(vm.scene.motions.is_empty());
    assert_eq!(vm.scene.get("gallery").unwrap().int(Prop::ALPHA, 255), 255);
    assert_eq!(vm.scene.get("title").unwrap().int(Prop::ALPHA, 255), 255);
}

#[test]
fn named_flip_only_fades_or_deletes_its_targets() {
    let mut vm = fixture_vm();
    vm.scene.set_cohort(1);
    vm.scene.create("actor", Kind::Image, HashMap::new());
    let mut child = HashMap::new();
    child.insert(Prop::PARENT, Value::Str("actor".into()));
    vm.scene.create("face", Kind::Image, child);
    vm.scene.create("bg", Kind::Image, HashMap::new());
    vm.scene.set_cohort(2);
    vm.step_flip(&flip_command(0, 0, true, 0, &["actor"]));
    assert!(vm.scene.get("actor").is_none());
    assert!(vm.scene.get("face").is_none());
    assert!(vm.scene.names().iter().any(|name| name == "bg"));

    vm.scene.create("actor", Kind::Image, HashMap::new());
    vm.scene.mark_presented(&["actor".into()]);
    vm.step_flip(&flip_command(0, 0, false, 0, &["actor"]));
    assert!(vm.scene.get("actor").is_some());
    assert!(!vm.scene.names().iter().any(|name| name == "actor"));
    assert_eq!(vm.scene.get("actor").unwrap().int(Prop::ALPHA, 255), 255);
}

/// MESOFF: Flip FL_OUT con targets → `back`. 再生中 solo SetProp VISIBLE=1
/// (sin Flip de entrada); debe desarchivar para que el cuadro vuelva a dibujarse.
#[test]
fn setprop_visible_true_unmarks_flip_back_surface() {
    let mut vm = fixture_vm();
    vm.scene.set_cohort(1);
    vm.scene.create("土台", Kind::Image, HashMap::new());
    vm.scene.set_cohort(2);
    vm.step_flip(&flip_command(0, 0, false, 0, &["土台"]));
    assert!(!vm.scene.names().iter().any(|name| name == "土台"));
    let cmd = Command {
        kind: CmdType::SetProp as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 0,
        fields: vec![
            (
                "ObjName",
                crate::lsb::Field::Expr(literal(Param::Str("土台".into()))),
            ),
            ("ObjProp", crate::lsb::Field::Expr(literal(Param::Int(47)))),
            ("Value", crate::lsb::Field::Expr(literal(Param::Int(1)))),
        ],
    };
    let script = Lsb {
        name: "setprop.lsb".into(),
        version: 117,
        flags: 0,
        command_params: vec![],
        commands: vec![],
    };
    vm.step_set_prop(&script, 0, &cmd);
    assert!(vm.scene.names().iter().any(|name| name == "土台"));
}

/// FACE Flip archiva 土台 y メッセージボックス; 再生中 solo VISIBLE en el 土台.
#[test]
fn setprop_visible_unmarks_back_descendants() {
    let mut vm = fixture_vm();
    vm.scene.set_cohort(1);
    vm.scene.create("土台", Kind::Box, HashMap::new());
    let mut child = HashMap::new();
    child.insert(Prop::PARENT, Value::Str("土台".into()));
    vm.scene.create("メッセージボックス", Kind::Message, child);
    vm.scene.set_cohort(2);
    vm.step_flip(&flip_command(
        0,
        0,
        false,
        0,
        &["土台", "メッセージボックス"],
    ));
    assert!(!vm.scene.names().iter().any(|name| name == "土台"));
    assert!(
        !vm.scene
            .names()
            .iter()
            .any(|name| name == "メッセージボックス")
    );
    let cmd = Command {
        kind: CmdType::SetProp as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 0,
        fields: vec![
            (
                "ObjName",
                crate::lsb::Field::Expr(literal(Param::Str("土台".into()))),
            ),
            ("ObjProp", crate::lsb::Field::Expr(literal(Param::Int(47)))),
            ("Value", crate::lsb::Field::Expr(literal(Param::Int(1)))),
        ],
    };
    let script = Lsb {
        name: "setprop.lsb".into(),
        version: 117,
        flags: 0,
        command_params: vec![],
        commands: vec![],
    };
    vm.step_set_prop(&script, 0, &cmd);
    assert!(vm.scene.names().iter().any(|name| name == "土台"));
    assert!(
        vm.scene
            .names()
            .iter()
            .any(|name| name == "メッセージボックス")
    );
}

#[test]
fn image_components_can_query_source_dimensions_while_their_props_are_evaluated() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
    let data = GameData::open(&path).unwrap();
    let assets = Arc::new(Assets::new(data, 2, 64));
    let mut vm = Vm::new(
        assets.clone(),
        "ゲームメイン.lsb",
        Options {
            screen: (800, 600),
            cinema_ms: 1000.0,
            text_cps: 30.0,
            lookahead: 0,
            trace: false,
            trace_conds: false,
            pick: None,
            show_text: false,
        },
    )
    .unwrap();
    let literal = |value: Param| LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::TO,
            name: String::new(),
            func: None,
            operands: vec![value],
        }],
    };
    let get_prop = |name: &str, property| LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::FUNC,
            name: String::new(),
            func: Some(Func::GETPROP),
            operands: vec![Param::Str(name.into()), Param::Int(property)],
        }],
    };

    let expected = match assets.get("bg.gal") {
        crate::assets::Asset::Image(image) => (image.w, image.h),
        _ => panic!("fixture bg.gal must be an image"),
    };
    for (kind, name) in [(CmdType::ImgNew, "image"), (CmdType::TileNew, "tile")] {
        let command = Command {
            kind: kind as u8,
            indent: 0,
            mute: false,
            not_update: false,
            line_no: 0,
            fields: vec![(
                "components",
                crate::lsb::Field::Props(vec![
                    (Prop::NAME, literal(Param::Str(name.into()))),
                    (Prop::SOURCE, literal(Param::Str("bg.gal".into()))),
                    (Prop::WIDTH, get_prop(name, 90)),
                    (Prop::HEIGHT, get_prop(name, 91)),
                ]),
            )],
        };
        let props = vm.props_of(&command);
        assert_eq!(props[&Prop::WIDTH].as_int(), i64::from(expected.0));
        assert_eq!(props[&Prop::HEIGHT].as_int(), i64::from(expected.1));
    }
}

#[test]
fn translates_component_captions_and_buttons_without_translating_edit_data() {
    let translations = HashMap::from([
        (
            crate::text_export::text_item_id("姉の職業は？（15文字まで）"),
            "¿Cuál es la profesión de tu hermana? (máx. 15 caracteres)".into(),
        ),
        (
            crate::text_export::text_item_id("姉の職業"),
            "Profesión de tu hermana".into(),
        ),
        (crate::text_export::text_item_id("OK"), "Aceptar".into()),
        (
            crate::text_export::text_item_id("キャンセル"),
            "Cancelar".into(),
        ),
    ]);

    assert_eq!(
        translate_component_text(
            CmdType::Caption,
            "姉の職業は？（15文字まで）",
            &translations
        ),
        Some("¿Cuál es la profesión de tu hermana? (máx. 15 caracteres)".into())
    );
    assert_eq!(
        translate_component_text(CmdType::Button, "OK", &translations),
        Some("Aceptar".into())
    );
    assert_eq!(
        translate_component_text(CmdType::Button, "キャンセル", &translations),
        Some("Cancelar".into())
    );
    assert_eq!(
        translate_component_text(CmdType::EditNew, "texto del usuario", &translations),
        None
    );
}

#[test]
fn game_level_variable_scopes_survive_script_returns() {
    assert!(variable_scope_is_persistent(0));
    assert!(variable_scope_is_persistent(3));
    assert!(!variable_scope_is_persistent(1));
    assert!(!variable_scope_is_persistent(2));
}

#[test]
fn reset_keeps_status_globals_and_clears_components() {
    // sequence.html「リセット」: componentes + vars (salvo status) + stack → Page.
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
    let data = GameData::open(&path).unwrap();
    let assets = Arc::new(Assets::new(data, 2, 64));
    let mut vm = Vm::new(
        assets,
        "ゲームメイン.lsb",
        Options {
            screen: (800, 600),
            cinema_ms: 0.0,
            text_cps: 0.0,
            lookahead: 0,
            trace: false,
            trace_conds: false,
            pick: None,
            show_text: false,
        },
    )
    .unwrap();
    vm.scene
        .create("tmp", crate::scene::Kind::Box, HashMap::new());
    vm.globals.insert("game_flag".into(), Value::Int(1));
    vm.global_scopes.insert("game_flag".into(), 0);
    vm.globals.insert("status_flag".into(), Value::Int(9));
    vm.global_scopes.insert("status_flag".into(), 3);
    let entry = vm.frames[0].script.name.clone();
    let mut detail = String::new();
    let cmd = Command {
        kind: CmdType::Reset as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 0,
        fields: vec![
            (
                "Page",
                crate::lsb::Field::Page(crate::lsb::LabelRef {
                    page: entry,
                    label: 0,
                }),
            ),
            ("AllClear", crate::lsb::Field::Byte(1)),
        ],
    };
    assert!(vm.step_reset(&cmd, &mut detail));
    assert!(vm.scene.get("tmp").is_none());
    assert!(!vm.globals.contains_key("game_flag"));
    assert_eq!(vm.globals.get("status_flag"), Some(&Value::Int(9)));
    assert_eq!(vm.frames.len(), 1);
}

#[test]
fn pc_reset_all_clear_drops_call_stack() {
    // sequence.html「PCリセット」AllClear ON: stack vacío tras el salto.
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
    let data = GameData::open(&path).unwrap();
    let assets = Arc::new(Assets::new(data, 2, 64));
    let mut vm = Vm::new(
        assets,
        "ゲームメイン.lsb",
        Options {
            screen: (800, 600),
            cinema_ms: 0.0,
            text_cps: 0.0,
            lookahead: 0,
            trace: false,
            trace_conds: false,
            pick: None,
            show_text: false,
        },
    )
    .unwrap();
    let script = vm.frames[0].script.clone();
    let entry = script.name.clone();
    vm.frames.push(Frame {
        script,
        pc: 3,
        locals: HashMap::from([("temp".into(), Value::Int(1))]),
        result_var: String::new(),
        params: vec![],
        saved_state: None,
        sender: None,
        event_prop: None,
        auto_scrap_sender: false,
        stale_pause_notify: false,
    });
    assert_eq!(vm.frames.len(), 2);
    let mut detail = String::new();
    let cmd = Command {
        kind: CmdType::PCReset as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 0,
        fields: vec![
            (
                "Page",
                crate::lsb::Field::Page(crate::lsb::LabelRef {
                    page: entry,
                    label: 0,
                }),
            ),
            ("AllClear", crate::lsb::Field::Byte(1)),
        ],
    };
    assert!(vm.step_pc_reset(&cmd, &mut detail));
    assert_eq!(vm.frames.len(), 1);
    assert!(vm.frames[0].locals.is_empty());
}

#[test]
fn game_audio_volume_uses_thousand_point_scale() {
    assert_eq!(volume_gain(0.0), 0.0);
    assert_eq!(volume_gain(500.0), 0.5);
    assert_eq!(volume_gain(1000.0), 1.0);
    assert_eq!(volume_gain(1500.0), 1.0);
}

#[test]
fn timer_uses_onplayend_and_respects_repeat_pause_and_deletion() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
    vm.scene.create(
        "timer",
        Kind::Other(CmdType::Timer as u8),
        HashMap::from([
            (Prop::DELAY, Value::Int(50)),
            (Prop::REPEAT, Value::Bool(true)),
            (Prop::PAUSED, Value::Bool(false)),
            (Prop::ONPLAYEND, Value::Str("timer-tick.lsc".into())),
            (Prop::ONNOTIFY, Value::Str("wrong-event.lsc".into())),
        ]),
    );
    vm.now = 100.0;
    vm.timers.insert(
        "timer".into(),
        TimerState {
            due_at: 100.0,
            paused_at: None,
        },
    );

    vm.update_timers();

    assert_eq!(vm.queue.len(), 1);
    assert_eq!(vm.queue[0].prop, Prop::ONPLAYEND);
    assert_eq!(vm.queue[0].script, "timer-tick.lsc");
    assert_eq!(vm.timers.get("timer").unwrap().due_at, 150.0);

    vm.scene.set("timer", Prop::PAUSED, Value::Bool(true));
    vm.now = 120.0;
    vm.update_timers();
    assert_eq!(vm.timers.get("timer").unwrap().paused_at, Some(120.0));

    vm.now = 200.0;
    vm.update_timers();
    assert_eq!(vm.queue.len(), 1);
    assert_eq!(vm.timers.get("timer").unwrap().due_at, 150.0);

    vm.scene.set("timer", Prop::PAUSED, Value::Bool(false));
    vm.now = 300.0;
    vm.update_timers();
    assert_eq!(vm.queue.len(), 1);
    assert_eq!(vm.timers.get("timer").unwrap().due_at, 330.0);

    vm.now = 329.0;
    vm.update_timers();
    assert_eq!(vm.queue.len(), 1);

    vm.now = 330.0;
    vm.update_timers();
    assert_eq!(vm.queue.len(), 2);
    assert_eq!(vm.timers.get("timer").unwrap().due_at, 380.0);

    vm.enabled
        .insert(("timer".into(), MenuItemKey::Name("choice".into())), false);
    vm.visible
        .insert(("timer".into(), MenuItemKey::Index(1)), false);
    vm.selected
        .insert(("timer".into(), MenuItemKey::Index(1)), true);
    vm.scrap_component("timer");
    assert!(vm.timers.is_empty());
    assert!(vm.enabled.is_empty());
    assert!(vm.visible.is_empty());
    assert!(vm.selected.is_empty());

    vm.now = 400.0;
    vm.update_timers();
    assert!(vm.timers.is_empty());
    assert_eq!(vm.queue.len(), 2);
}

#[test]
fn timer_falls_back_to_onnotify_when_onplayend_is_absent() {
    // LiveNovel: un Timer puede definir solo ONNOTIFY.
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
    vm.scene.create(
        "tick-timer",
        Kind::Other(CmdType::Timer as u8),
        HashMap::from([
            (Prop::DELAY, Value::Int(0)),
            (Prop::ONNOTIFY, Value::Str("00000001.lsc:00000010".into())),
        ]),
    );
    vm.now = 10.0;
    vm.timers.insert(
        "tick-timer".into(),
        TimerState {
            due_at: 10.0,
            paused_at: None,
        },
    );

    vm.update_timers();

    assert_eq!(vm.queue.len(), 1);
    assert_eq!(vm.queue[0].prop, Prop::ONNOTIFY);
    assert_eq!(vm.queue[0].script, "00000001.lsc:00000010");
    assert!(vm.timers.is_empty());
}

#[test]
fn system_se_volume_uses_game_setting_or_default() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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

    assert_eq!(vm.system_var("StatusSEVolume"), Some(Value::Int(1000)));
    vm.globals.insert("SE音量".into(), Value::Int(425));
    assert_eq!(vm.system_var("StatusSEVolume"), Some(Value::Int(425)));
}

#[test]
fn nested_calls_resolve_nearest_caller_local_variable() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
    vm.frames[0].locals.insert("SE音量".into(), Value::Int(80));
    let script = Arc::clone(&vm.frames[0].script);
    vm.frames.push(Frame {
        script,
        pc: 0,
        locals: HashMap::new(),
        result_var: String::new(),
        params: vec![],
        saved_state: None,
        sender: None,
        event_prop: None,
        auto_scrap_sender: false,
        stale_pause_notify: false,
    });

    assert_eq!(vm.lookup("SE音量"), Some(&Value::Int(80)));
    vm.assign("SE音量", Value::Int(60));
    assert_eq!(vm.frames[0].locals.get("SE音量"), Some(&Value::Int(60)));

    vm.frames[1].locals.insert("SE音量".into(), Value::Int(20));
    assert_eq!(vm.lookup("SE音量"), Some(&Value::Int(20)));
    vm.assign("SE音量", Value::Int(10));
    assert_eq!(vm.frames[1].locals.get("SE音量"), Some(&Value::Int(10)));
}

#[test]
fn prevmenu_click_updates_the_selected_string_system_variable() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
    vm.scene.create("scene-menu", Kind::Menu, HashMap::new());
    vm.prevmenus.insert(
        "scene-menu".into(),
        PrevMenu {
            buttons: vec![
                PmButton {
                    x: 0,
                    y: 0,
                    w: 40,
                    h: 40,
                    src: "save1.gal".into(),
                    src_selected: "save3.gal".into(),
                    src_disabled: String::new(),
                    name: "scene-a".into(),
                    group: 0,
                },
                PmButton {
                    x: 50,
                    y: 0,
                    w: 40,
                    h: 40,
                    src: "radio1.gal".into(),
                    src_selected: "radio3.gal".into(),
                    src_disabled: String::new(),
                    name: "radio-a".into(),
                    group: 1,
                },
                PmButton {
                    x: 100,
                    y: 0,
                    w: 40,
                    h: 40,
                    src: "radio2.gal".into(),
                    src_selected: "radio4.gal".into(),
                    src_disabled: String::new(),
                    name: "radio-b".into(),
                    group: 1,
                },
            ],
            hover: None,
        },
    );

    // Momentary button (group == 0): sets @SelStr without latching GETSELECTED.
    vm.click_at(10.0, 10.0, false);

    assert_eq!(vm.lookup("@SelStr"), Some(&Value::Str("scene-a".into())));
    assert_eq!(
        vm.call_engine(
            Func::GETSELECTED,
            &[
                Value::Str("scene-menu".into()),
                Value::Str("scene-a".into()),
            ],
            &[],
        ),
        Some(Value::Bool(false))
    );
    assert_eq!(
        vm.call_engine(
            Func::GETSELECTED,
            &[Value::Str("scene-menu".into()), Value::Str("0".into())],
            &[],
        ),
        Some(Value::Bool(false))
    );
    assert!(!vm.prevmenu_item_selected("scene-menu", 0, "scene-a"));

    // Radio button (group > 0): latches selected and clears siblings in the same group.
    vm.click_at(60.0, 10.0, false);
    assert_eq!(vm.lookup("@SelStr"), Some(&Value::Str("radio-a".into())));
    assert_eq!(
        vm.call_engine(
            Func::GETSELECTED,
            &[
                Value::Str("scene-menu".into()),
                Value::Str("radio-a".into()),
            ],
            &[],
        ),
        Some(Value::Bool(true))
    );
    assert_eq!(
        vm.call_engine(
            Func::GETSELECTED,
            &[Value::Str("scene-menu".into()), Value::Str("1".into())],
            &[],
        ),
        Some(Value::Bool(true))
    );
    vm.click_at(110.0, 10.0, false);
    assert!(!vm.prevmenu_item_selected("scene-menu", 1, "radio-a"));
    assert!(vm.prevmenu_item_selected("scene-menu", 2, "radio-b"));
}

#[test]
fn editable_component_accepts_unicode_and_keyboard_editing() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
        "edit",
        Kind::Edit,
        HashMap::from([
            (Prop::LEFT, Value::Int(10)),
            (Prop::TOP, Value::Int(10)),
            (Prop::WIDTH, Value::Int(200)),
            (Prop::HEIGHT, Value::Int(24)),
            (Prop::TEXT, Value::Str("猫".into())),
            (Prop::ONNOTIFY, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );

    vm.assign("@ActiveCompo", Value::Str("edit".into()));
    assert_eq!(
        vm.system_var("@ActiveCompo"),
        Some(Value::Str("edit".into()))
    );
    assert!(vm.focus_edit_at(12.0, 12.0));
    assert!(vm.active_edit_name().is_some());
    assert!(vm.edit_key(37));
    assert!(vm.insert_edit_text("犬"));
    assert_eq!(vm.get_prop("edit", Prop::TEXT), Value::Str("犬猫".into()));
    assert!(vm.edit_key(8));
    assert_eq!(vm.get_prop("edit", Prop::TEXT), Value::Str("猫".into()));
    assert!(
        vm.queue
            .iter()
            .any(|event| event.obj == "edit" && event.params == vec![Value::Int(37)])
    );
}

#[test]
fn explicitly_active_invisible_edit_accepts_text_and_respects_hidden_parent() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
    vm.scene.create("form", Kind::Box, HashMap::new());
    vm.scene.create(
        "edit",
        Kind::Edit,
        HashMap::from([
            (Prop::PARENT, Value::Str("form".into())),
            (Prop::VISIBLE, Value::Bool(false)),
            (Prop::TEXT, Value::Str(String::new())),
            (Prop::WIDTH, Value::Int(120)),
            (Prop::HEIGHT, Value::Int(16)),
        ]),
    );

    vm.assign("@ActiveCompo", Value::Str("edit".into()));
    assert_eq!(vm.active_edit_name(), Some("edit"));
    assert!(vm.insert_edit_text("entrada"));
    assert_eq!(
        vm.get_prop("edit", Prop::TEXT),
        Value::Str("entrada".into())
    );

    vm.scene.set("form", Prop::VISIBLE, Value::Bool(false));
    assert_eq!(vm.active_edit_name(), None);
}

#[test]
fn right_click_scraps_modal_menu_when_script_property_allows_it() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
        "menu",
        Kind::Menu,
        HashMap::from([(Prop::RCLICKSCRAP, Value::Bool(true))]),
    );
    vm.state = State::Menu {
        name: "menu".into(),
        choices: vec!["choice".into()],
        values: vec!["choice".into()],
        var: String::new(),
    };

    vm.click_at(-1.0, -1.0, true);

    assert!(matches!(vm.state, State::Running));
    assert!(vm.scene.get("menu").is_none());
}

#[test]
fn right_click_scraps_after_menu_handler_finishes() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
        "menu",
        Kind::Menu,
        HashMap::from([
            (Prop::RCLICKSCRAP, Value::Bool(true)),
            (Prop::ONRBTNUP, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.state = State::Menu {
        name: "menu".into(),
        choices: vec!["choice".into()],
        values: vec!["choice".into()],
        var: String::new(),
    };

    vm.click_at(-1.0, -1.0, true);
    assert!(vm.scene.get("menu").is_some());
    vm.dispatch_events();
    assert!(vm.frames.last().unwrap().auto_scrap_sender);
    vm.do_return(Value::Empty);

    assert!(vm.scene.get("menu").is_none());
}

#[test]
fn choosing_auto_scrap_menu_without_handler_removes_it() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
        "menu",
        Kind::Menu,
        HashMap::from([(Prop::AUTOSCRAP, Value::Bool(true))]),
    );
    vm.state = State::Menu {
        name: "menu".into(),
        choices: vec!["first".into()],
        values: vec!["first".into()],
        var: String::new(),
    };

    vm.choose(0);

    assert!(vm.scene.get("menu").is_none());
}

#[test]
fn auto_scrap_menu_is_removed_after_onselect_handler_returns() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
        "menu",
        Kind::Menu,
        HashMap::from([
            (Prop::AUTOSCRAP, Value::Bool(true)),
            (Prop::ONSELECT, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.state = State::Menu {
        name: "menu".into(),
        choices: vec!["first".into()],
        values: vec!["first".into()],
        var: String::new(),
    };

    vm.choose(0);
    assert!(vm.scene.get("menu").is_some());
    vm.dispatch_events();

    assert!(vm.frames.last().unwrap().auto_scrap_sender);

    vm.do_return(Value::Empty);

    assert!(vm.scene.get("menu").is_none());
    assert!(vm.scene.was_deleted("menu"));
    assert!(matches!(vm.state, State::Running));
}

#[test]
fn stay_open_menu_restores_modal_after_onselect() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
        "menu",
        Kind::Menu,
        HashMap::from([(Prop::ONSELECT, Value::Str("ゲームメイン.lsb".into()))]),
    );
    vm.state = State::Menu {
        name: "menu".into(),
        choices: vec!["a".into(), "b".into()],
        values: vec!["a".into(), "b".into()],
        var: "sel".into(),
    };

    vm.choose(1);
    assert!(matches!(vm.state, State::Menu { .. }));
    vm.dispatch_events();
    assert!(matches!(vm.state, State::Running));
    vm.do_return(Value::Empty);

    assert!(matches!(
        vm.state,
        State::Menu {
            name,
            ..
        } if name == "menu"
    ));
    assert!(vm.scene.get("menu").is_some());
}

#[test]
fn menu_select_runs_ahead_of_a_queued_play_end() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "menu",
        Kind::Menu,
        HashMap::from([(Prop::ONSELECT, Value::Str("ゲームメイン.lsb".into()))]),
    );
    vm.state = State::Menu {
        name: "menu".into(),
        choices: vec!["a".into()],
        values: vec!["a".into()],
        var: String::new(),
    };
    vm.queue.push_back(ObjEvent {
        obj: "other".into(),
        prop: Prop::ONPLAYEND,
        script: "ゲームメイン.lsb".into(),
        params: vec![],
        auto_scrap_sender: false,
    });
    vm.choose(0);
    vm.dispatch_events();
    assert_eq!(vm.frames.last().unwrap().event_prop, Some(Prop::ONSELECT));
}

#[test]
fn menu_does_not_freeze_the_script_that_opened_it() {
    let mut vm = fixture_vm();
    vm.assign("hold", Value::Int(1));
    let calc = wait_then_flag(int_expr(0)).pop().unwrap();
    let wait = wait_then_flag(var_expr("hold")).remove(0);
    install_script(&mut vm, vec![calc, wait]);
    vm.scene.create("menu", Kind::Menu, HashMap::new());
    vm.push_modal_menu(State::Menu {
        name: "menu".into(),
        choices: vec!["a".into()],
        values: vec!["a".into()],
        var: String::new(),
    });
    vm.update(0.0, 32);
    assert_eq!(vm.var("done"), Some(&Value::Int(1)));
    assert!(matches!(vm.state, State::Menu { .. }));
    assert_eq!(vm.frames.last().map(|frame| frame.pc), Some(1));
}

#[test]
fn flip_wait_returns_to_the_open_menu() {
    let mut vm = fixture_vm();
    vm.assign("hold", Value::Int(1));
    install_script(&mut vm, wait_then_flag(var_expr("hold")));
    vm.scene.create("menu", Kind::Menu, HashMap::new());
    vm.push_modal_menu(State::Menu {
        name: "menu".into(),
        choices: vec!["a".into()],
        values: vec!["a".into()],
        var: String::new(),
    });
    vm.state = State::WaitUntil {
        until: 0.0,
        skippable: true,
    };
    vm.update(1.0, 16);
    assert!(matches!(vm.state, State::Menu { name, .. } if name == "menu"));
}

#[test]
fn higher_priority_button_wins_over_overlapping_prevmenu() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
        "menu",
        Kind::Menu,
        HashMap::from([
            (Prop::PRIORITY, Value::Int(100)),
            (Prop::ONSELECT, Value::Str("menu.lsc".into())),
        ]),
    );
    vm.scene.create(
        "button",
        Kind::Button,
        HashMap::from([
            (Prop::LEFT, Value::Int(0)),
            (Prop::TOP, Value::Int(0)),
            (Prop::WIDTH, Value::Int(40)),
            (Prop::HEIGHT, Value::Int(40)),
            (Prop::PRIORITY, Value::Int(101)),
            (Prop::ONNOTIFY, Value::Str("button.lsc".into())),
        ]),
    );
    vm.prevmenus.insert(
        "menu".into(),
        PrevMenu {
            buttons: vec![PmButton {
                x: 0,
                y: 0,
                w: 40,
                h: 40,
                src: String::new(),
                src_selected: String::new(),
                src_disabled: String::new(),
                name: "item".into(),
                group: 0,
            }],
            hover: None,
        },
    );

    vm.click_at(10.0, 10.0, false);

    let event = vm.queue.pop_front().unwrap();
    assert_eq!(event.obj, "button");
    assert_eq!(event.script, "button.lsc");
    assert_eq!(vm.lookup("@SelStr"), Some(&Value::Str(String::new())));
}

#[test]
fn runs_fixture_to_end() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
    let mut t = 0.0;
    for _ in 0..1000 {
        vm.update(t, 1000);
        if vm.ended() {
            break;
        }
        if vm.wants_click() {
            vm.click();
        }
        t += 50.0;
    }
    assert!(vm.ended(), "state {:?}", vm.state);
    assert_eq!(vm.globals.get("count"), Some(&Value::Int(2)));
    assert_eq!(vm.globals.get("name"), Some(&Value::Str("3".into())));
    assert_eq!(vm.globals.get("ret"), Some(&Value::Int(42)));
    assert_eq!(vm.globals.get("subran"), Some(&Value::Int(1)));
    assert!(vm.scene.get("bg").is_none());
    assert!(vm.scene.get("msg").is_some());
    assert!(vm.stats.is_empty());
    assert!(
        vm.events
            .iter()
            .any(|e| matches!(e, Event::PlaySound { file, .. } if file == "se.wav"))
    );
}

#[test]
fn applies_catalog_translation_to_static_textins() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
    vm.set_translations(HashMap::from([(
        "00000001.lsb:line=13:command=12:field=Text".to_string(),
        "Hola\nmundo".to_string(),
    )]));

    let mut time = 0.0;
    let mut observed = String::new();
    for _ in 0..100 {
        vm.update(time, 1000);
        if let Some(message) = vm.scene.get("msg")
            && !message.text.is_empty()
        {
            observed = message
                .text
                .iter()
                .map(|item| match item {
                    TextItem::Char(character) => character.as_str(),
                    TextItem::Ruby { base, .. } => base.as_str(),
                    TextItem::Newline => "\n",
                    TextItem::Image { .. } | TextItem::Style(_) => "",
                })
                .collect();
            break;
        }
        time += 50.0;
    }
    assert!(observed.starts_with("Hola"), "{observed:?}");
}

#[test]
fn translates_selected_menu_values_when_inserted_into_text() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
    let source = "●断面を表示する";
    vm.set_translations(HashMap::from([(
        crate::text_export::menu_item_id(source),
        "●Mostrar cortes".to_string(),
    )]));
    vm.assign("selected", Value::Str(source.to_string()));
    vm.scene.create("msg", Kind::Message, HashMap::new());
    let text = crate::lsb::TpWord {
        body: vec![Glyph::Var {
            name: "selected".into(),
            hist: false,
        }],
        ..crate::lsb::TpWord::default()
    };

    vm.run_text("msg", &text, false, false, false);
    vm.update_plays();

    let observed = vm
        .scene
        .get("msg")
        .unwrap()
        .text
        .iter()
        .map(|item| match item {
            TextItem::Char(character) => character.as_str(),
            TextItem::Ruby { base, .. } => base.as_str(),
            TextItem::Newline => "\n",
            TextItem::Image { .. } | TextItem::Style(_) => "",
        })
        .collect::<String>();
    assert_eq!(observed, "●Mostrar cortes");
    assert_eq!(vm.lookup("selected").unwrap().as_str(), source);
}

#[test]
fn backward_jump_yields_the_rest_of_the_frame() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
    let data = GameData::open(&p).unwrap();
    let assets = Arc::new(Assets::new(data, 2, 64));
    let mut vm = Vm::new(
        assets,
        "00000001.lsb",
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

    let steps = vm.update(0.0, 1_000);

    assert_eq!(steps, 6);
    assert_eq!(vm.location(), "00000001.lsb:2");
}

#[test]
fn button_notify_fires_on_click_not_mouse_hover() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
        "hover",
        Kind::Button,
        HashMap::from([
            (Prop::LEFT, Value::Int(10)),
            (Prop::TOP, Value::Int(10)),
            (Prop::WIDTH, Value::Int(100)),
            (Prop::HEIGHT, Value::Int(100)),
            (Prop::ONNOTIFY, Value::Str("game.lsc:hover".into())),
        ]),
    );

    vm.mouse_move(20.0, 20.0);
    assert!(vm.queue.is_empty());
    vm.mouse_move(150.0, 20.0);
    assert!(vm.queue.is_empty());
    vm.click_at(20.0, 20.0, false);
    assert_eq!(vm.queue.len(), 1);
    assert_eq!(vm.queue.front().unwrap().prop, Prop::ONNOTIFY);
    vm.mouse_move(30.0, 30.0);
    assert_eq!(vm.queue.len(), 1);
    vm.click_at(150.0, 20.0, false);
    assert_eq!(vm.queue.len(), 1);
}

#[test]
fn do_event_dispatches_notifications_nested_in_an_event_handler() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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
        "button",
        Kind::Button,
        HashMap::from([(Prop::ONNOTIFY, Value::Str("ゲームメイン.lsb".into()))]),
    );
    vm.frames.last_mut().unwrap().saved_state = Some(State::Running);
    assert!(vm.fire("button", Prop::ONNOTIFY, vec![]));

    vm.dispatch_events();
    assert_eq!(vm.queue.len(), 1);
    assert_eq!(vm.frames.len(), 1);

    vm.dispatch_events_from_do_event();

    assert!(vm.queue.is_empty());
    assert_eq!(vm.frames.len(), 2);
    assert_eq!(vm.frames.last().unwrap().sender.as_deref(), Some("button"));
}

#[test]
fn wheel_and_arrow_inputs_are_exposed_to_scripts() {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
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

    vm.set_mouse_wheel(true, false);
    vm.set_key_push(38, true);
    vm.set_key_push(40, true);

    assert_eq!(vm.system_var("@WheelUp"), Some(Value::Bool(true)));
    assert_eq!(vm.system_var("@WheelDown"), Some(Value::Bool(false)));
    let Some(Value::Array(keys)) = vm.system_var("@KeyPush") else {
        panic!("@KeyPush should be an indexed array");
    };
    assert_eq!(keys[38], Value::Bool(true));
    assert_eq!(keys[40], Value::Bool(true));
}

fn fixture_vm() -> Vm {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
    let data = GameData::open(&path).unwrap();
    let assets = Arc::new(Assets::new(data, 1, 8));
    Vm::new(
        assets,
        "ゲームメイン.lsb",
        Options {
            screen: (800, 600),
            cinema_ms: 0.0,
            text_cps: 0.0,
            lookahead: 0,
            trace: false,
            trace_conds: false,
            pick: None,
            show_text: false,
        },
    )
    .unwrap()
}

#[test]
fn only_idle_handlers_return_without_yielding_the_frame() {
    let mut vm = fixture_vm();
    let script = vm.frames[0].script.clone();
    for (prop, expect_yield) in [(Prop::ONNOTIFY, true), (Prop::ONIDLE, false)] {
        vm.yielded = false;
        vm.frames.push(Frame {
            script: script.clone(),
            pc: 0,
            locals: HashMap::new(),
            result_var: String::new(),
            params: vec![],
            saved_state: Some(State::Running),
            sender: None,
            event_prop: Some(prop),
            auto_scrap_sender: false,
            stale_pause_notify: false,
        });
        vm.do_return(Value::Empty);
        assert_eq!(vm.yielded, expect_yield, "{}", crate::lsb::prop_name(prop));
    }
}

fn int_expr(value: i32) -> LiveParser {
    LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::TO,
            name: String::new(),
            func: None,
            operands: vec![Param::Int(value)],
        }],
    }
}

fn var_expr(name: &str) -> LiveParser {
    LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::TO,
            name: String::new(),
            func: None,
            operands: vec![Param::Var(name.into())],
        }],
    }
}

fn install_script(vm: &mut Vm, commands: Vec<Command>) {
    let frame = vm.frames.last_mut().unwrap();
    frame.script = Arc::new(Lsb {
        name: "wait.lsb".into(),
        version: 117,
        flags: 0,
        command_params: vec![],
        commands,
    });
    frame.pc = 0;
}

fn wait_then_flag(calc: LiveParser) -> Vec<Command> {
    vec![
        Command {
            kind: CmdType::Wait as u8,
            indent: 0,
            mute: false,
            not_update: false,
            line_no: 1,
            fields: vec![
                ("Calc", crate::lsb::Field::Expr(calc)),
                ("Time", crate::lsb::Field::Expr(int_expr(0))),
                ("StopEvent", crate::lsb::Field::Expr(int_expr(0))),
            ],
        },
        Command {
            kind: CmdType::Calc as u8,
            indent: 0,
            mute: false,
            not_update: false,
            line_no: 2,
            fields: vec![(
                "Calc",
                crate::lsb::Field::Expr(LiveParser {
                    entries: vec![crate::lsb::OpeData {
                        op: crate::lsb::op::TO,
                        name: "done".into(),
                        func: None,
                        operands: vec![Param::Int(1)],
                    }],
                }),
            )],
        },
    ]
}

#[test]
fn zero_time_wait_stays_while_its_condition_holds() {
    let mut vm = fixture_vm();
    vm.assign("hold", Value::Int(1));
    install_script(&mut vm, wait_then_flag(var_expr("hold")));
    vm.update(0.0, 32);
    vm.update(16.0, 32);
    assert_eq!(vm.frames.last().map(|frame| frame.pc), Some(0));
    assert!(vm.var("done").is_none());
    vm.assign("hold", Value::Int(0));
    vm.update(32.0, 32);
    assert_eq!(vm.var("done"), Some(&Value::Int(1)));
}

#[test]
fn zero_time_literal_wait_advances_on_the_next_frame() {
    let mut vm = fixture_vm();
    install_script(&mut vm, wait_then_flag(int_expr(1)));
    vm.update(0.0, 32);
    assert_eq!(vm.frames.last().map(|frame| frame.pc), Some(1));
    assert!(vm.var("done").is_none());
    vm.update(16.0, 32);
    assert_eq!(vm.var("done"), Some(&Value::Int(1)));
}

#[test]
fn prevmenu_group_minus_one_toggles_and_reports_its_group() {
    let mut vm = fixture_vm();
    vm.scene.create("menu", Kind::Menu, HashMap::new());
    vm.prevmenus.insert(
        "menu".into(),
        PrevMenu {
            buttons: vec![PmButton {
                x: 0,
                y: 0,
                w: 40,
                h: 40,
                src: String::new(),
                src_selected: "down.gal".into(),
                src_disabled: String::new(),
                name: "オート".into(),
                group: -1,
            }],
            hover: None,
        },
    );

    vm.set_mouse_button(false, true);
    assert_eq!(vm.system_var("@LClick"), Some(Value::Bool(true)));
    vm.click_at(10.0, 10.0, false);
    assert_eq!(
        vm.system_var("@LClick"),
        Some(Value::Bool(false)),
        "PrevMenu ONSELECT must consume @LClick"
    );
    assert_eq!(
        vm.call_engine(
            Func::GETSELECTED,
            &[Value::Str("menu".into()), Value::Str("オート".into())],
            &[],
        ),
        Some(Value::Bool(true))
    );
    assert_eq!(
        vm.call_engine(
            Func::GETSELECTED,
            &[Value::Str("menu".into()), Value::Int(0)],
            &[],
        ),
        Some(Value::Bool(true))
    );
    assert_eq!(
        vm.call_engine(
            Func::GETGROUPINDEX,
            &[Value::Str("menu".into()), Value::Int(0)],
            &[],
        ),
        Some(Value::Int(-1))
    );
    // 許可設定: SetSelected por nombre apaga también el índice (dibujo + GetSelected).
    assert_eq!(
        vm.call_engine(
            Func::SETSELECTED,
            &[
                Value::Str("menu".into()),
                Value::Str("オート".into()),
                Value::Bool(false),
            ],
            &[],
        ),
        Some(Value::Bool(true))
    );
    assert!(!vm.prevmenu_item_selected("menu", 0, "オート"));
    assert_eq!(
        vm.call_engine(
            Func::GETSELECTED,
            &[Value::Str("menu".into()), Value::Int(0)],
            &[],
        ),
        Some(Value::Bool(false))
    );
    vm.click_at(10.0, 10.0, false);
    assert_eq!(
        vm.call_engine(
            Func::GETSELECTED,
            &[Value::Str("menu".into()), Value::Str("オート".into())],
            &[],
        ),
        Some(Value::Bool(true))
    );
    vm.click_at(10.0, 10.0, false);
    assert_eq!(
        vm.call_engine(
            Func::GETSELECTED,
            &[Value::Str("menu".into()), Value::Str("オート".into())],
            &[],
        ),
        Some(Value::Bool(false))
    );
}

#[test]
fn listcompo_without_parent_lists_all_live_components() {
    let mut vm = fixture_vm();
    vm.scene.create("a", Kind::Box, HashMap::new());
    vm.scene.create(
        "b",
        Kind::Box,
        HashMap::from([(Prop::PARENT, Value::Str("a".into()))]),
    );
    vm.scene.create("c", Kind::Image, HashMap::new());
    // ListCompo(ss): docs/livenovel/calc.html — sin padre enumera todos.
    let n = vm.call_engine(Func::LISTCOMPO, &[], &[Param::Var("ss".into())]);
    assert_eq!(n, Some(Value::Int(3)));
    let Some(Value::Array(names)) = vm.lookup("ss").cloned() else {
        panic!("ss");
    };
    let mut got: Vec<_> = names.iter().map(Value::as_str).collect();
    got.sort();
    assert_eq!(got, vec!["a", "b", "c"]);
}

#[test]
fn mouse_and_key_edges_are_system_variables() {
    let mut vm = fixture_vm();
    vm.set_mouse_button(false, true);
    assert_eq!(vm.system_var("@LClick"), Some(Value::Bool(true)));
    assert_eq!(vm.system_var("@LPush"), Some(Value::Bool(true)));
    vm.set_mouse_button(false, false);
    assert_eq!(vm.system_var("@LPush"), Some(Value::Bool(false)));
    assert_eq!(vm.system_var("@LClick"), Some(Value::Bool(true)));
    vm.set_key_push(32, true);
    let Some(Value::Array(clicks)) = vm.system_var("@KeyClick") else {
        panic!("@KeyClick");
    };
    assert_eq!(clicks.len(), 512);
    assert_eq!(clicks[32], Value::Bool(true));
    assert_eq!(clicks[13], Value::Bool(false));
}

#[test]
fn already_read_text_reports_one_on_play_start() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "msg",
        Kind::Message,
        HashMap::from([(Prop::ONPLAYSTART, Value::Str("probe.lsb".into()))]),
    );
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
    assert!(!vm.note_text_read("scene.lsb", 4));
    vm.run_text("msg", &text, false, false, false);
    vm.update_plays();
    assert_eq!(vm.queue[0].params, vec![Value::Int(0)]);
    vm.queue.clear();
    assert!(vm.note_text_read("scene.lsb", 4));
    vm.run_text("msg", &text, false, false, true);
    vm.update_plays();
    assert_eq!(vm.queue[0].params, vec![Value::Int(1)]);
}

#[test]
fn load_text_file_stores_one_array_entry_per_line() {
    let dir = std::env::temp_dir().join(format!("livenyan-ltf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/evt/終了待ち.lsb"),
        dir.join("entry.lsb"),
    )
    .unwrap();
    std::fs::write(dir.join("list.txt"), "a/1\r\n\r\nb/2\r\n").unwrap();
    let data = GameData::open(&dir).unwrap();
    let assets = Arc::new(Assets::new(data, 1, 8));
    let mut vm = Vm::new(
        assets,
        "entry.lsb",
        Options {
            screen: (800, 600),
            cinema_ms: 0.0,
            text_cps: 0.0,
            lookahead: 0,
            trace: false,
            trace_conds: false,
            pick: None,
            show_text: false,
        },
    )
    .unwrap();
    let loaded = vm
        .call_engine(
            Func::LOADTEXTFILE,
            &[Value::Empty, Value::Str("list.txt".into())],
            &[Param::Var("list".into()), Param::Str("list.txt".into())],
        )
        .unwrap();
    assert_eq!(loaded, Value::Bool(true));
    assert_eq!(
        vm.var("list"),
        Some(&Value::Array(vec![
            Value::Str("a/1".into()),
            Value::Str(String::new()),
            Value::Str("b/2".into()),
        ]))
    );
    let missing = vm
        .call_engine(
            Func::LOADTEXTFILE,
            &[Value::Empty, Value::Str("missing.txt".into())],
            &[
                Param::Var("missing".into()),
                Param::Str("missing.txt".into()),
            ],
        )
        .unwrap();
    assert_eq!(missing, Value::Bool(false));
    assert!(vm.var("missing").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn options_menu_click_opens_the_speed_slider() {
    let path = std::path::PathBuf::from("/home/gemu/Desktop/test2/test2.exe");
    if !path.exists() {
        return;
    }
    let data = GameData::open(&path).unwrap();
    let assets = Arc::new(Assets::new(data, 1, 8));
    let mut vm = Vm::new(
        assets,
        "ノベルシステム\\■オプションメニュー.lsb",
        Options {
            screen: (800, 600),
            cinema_ms: 0.0,
            text_cps: 0.0,
            lookahead: 0,
            trace: false,
            trace_conds: false,
            pick: None,
            show_text: false,
        },
    )
    .unwrap();
    vm.assign(
        "システムメニュー項目名",
        Value::Array(vec![
            Value::Str("テキスト速度".into()),
            Value::Str("音量調節".into()),
        ]),
    );
    vm.assign(
        "システムメニュー項目値",
        Value::Array(vec![
            Value::Str("オプション_テキスト速度".into()),
            Value::Str("オプション_音量調節".into()),
        ]),
    );
    let mut now = 0.0;
    for _ in 0..8 {
        vm.update(now, 20_000);
        now += 1000.0;
        if vm.scene.get("システムオプションメニュー").is_some() {
            break;
        }
    }
    let menu = vm.scene.get("システムオプションメニュー");
    let onselect = menu.map(|o| o.str(Prop::ONSELECT)).unwrap_or_default();
    let scrap = menu.map(|o| o.int(Prop::RCLICKSCRAP, -1)).unwrap_or(-2);
    let top = menu.map(|o| o.int(Prop::TOP, -1)).unwrap_or(-2);
    let left = menu.map(|o| o.int(Prop::LEFT, -1)).unwrap_or(-2);
    let opened = vm.modal_menu();
    let index = opened
        .as_ref()
        .and_then(|(_, choices)| choices.iter().position(|c| c == "テキスト速度"))
        .unwrap_or(0);
    vm.choose(index);
    let queued: Vec<String> = vm
        .queue
        .iter()
        .map(|ev| format!("{}:{}", crate::lsb::prop_name(ev.prop), ev.script))
        .collect();
    vm.update(now, 20_000);
    let speed = vm.scene.get("スライダーテキスト速度").is_some();
    let bg = vm.scene.get("テキスト速度背景").is_some();
    let ignore = vm
        .scene
        .get("システムオプションメニュー")
        .map(|o| o.int(Prop::IGNOREMOUSE, -1))
        .unwrap_or(-2);
    assert!(
        speed,
        "onselect={onselect:?} scrap={scrap} left={left} top={top} opened={opened:?} queued={queued:?} bg={bg} ignore={ignore} state={:?}",
        vm.state
    );
}

#[test]
fn right_click_on_modal_menu_vfs_background_dispatches_during_modal_state() {
    let mut vm = fixture_vm();
    assert_eq!(
        vm.call_engine(
            Func::SAVESCREEN,
            &[Value::Str("mem:__workscr.gal".into())],
            &[]
        ),
        Some(Value::Bool(true))
    );
    let req = vm.take_pending_savescreen().pop().unwrap();
    assert!(vm.complete_savescreen(&req, 2, 2, vec![255u8; 16]));

    vm.scene.create(
        "メニュー背景",
        Kind::Image,
        HashMap::from([
            (Prop::SOURCE, Value::Str("mem:__workscr.gal".into())),
            (Prop::ONRBTNDOWN, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.scene.create(
        "システムオプションメニュー",
        Kind::Menu,
        HashMap::from([
            (Prop::PARENT, Value::Str("メニュー背景".into())),
            (Prop::LEFT, Value::Int(200)),
            (Prop::TOP, Value::Int(150)),
            (Prop::WIDTH, Value::Int(300)),
            (Prop::HEIGHT, Value::Int(200)),
            (Prop::RCLICKSCRAP, Value::Bool(false)),
            (Prop::ONRBTNDOWN, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.push_modal_menu(State::Menu {
        name: "システムオプションメニュー".into(),
        choices: vec!["A".into()],
        values: vec!["A".into()],
        var: "選択値".into(),
    });

    // Right-click outside the menu box (on メニュー背景 whose WIDTH/HEIGHT are 0 and size comes from SaveScreen layout).
    vm.set_mouse_button(true, true);
    vm.click_at(50.0, 50.0, true);
    assert!(
        vm.queue
            .iter()
            .any(|ev| ev.obj == "メニュー背景" && ev.prop == Prop::ONRBTNDOWN),
        "right-click on VFS SaveScreen background must queue ONRBTNDOWN"
    );
    vm.dispatch_events();
    assert_eq!(
        vm.frames.last().and_then(|f| f.sender.as_deref()),
        Some("メニュー背景"),
        "ONRBTNDOWN on modal menu parent must dispatch while State::Menu is active"
    );
}

#[test]
fn suspended_modal_menu_allows_save_memo_edit_assign_temp_and_ok_button() {
    let mut vm = fixture_vm();
    vm.assign("__セーブメモ", Value::Str("メモ初期値".into()));
    assert_eq!(
        vm.call_engine(Func::ASSIGNTEMP, &[Value::Str("__セーブメモ".into())], &[]),
        Some(Value::Bool(true))
    );
    assert_eq!(vm.system_var("@Temp"), Some(Value::Str("メモ初期値".into())));

    vm.scene.create(
        "セーブメニュー",
        Kind::Menu,
        HashMap::from([
            (Prop::LEFT, Value::Int(100)),
            (Prop::TOP, Value::Int(100)),
            (Prop::WIDTH, Value::Int(400)),
            (Prop::HEIGHT, Value::Int(300)),
            (Prop::IGNOREMOUSE, Value::Int(1)),
        ]),
    );
    vm.push_modal_menu(State::Menu {
        name: "セーブメニュー".into(),
        choices: vec!["1. --".into()],
        values: vec!["1. --".into()],
        var: "選択値".into(),
    });
    assert!(
        !vm.modal_menu_interactive(),
        "IGNOREMOUSE=1 modal menu must not steal input from child dialogs"
    );

    vm.scene.create(
        "セーブメモエディット0",
        Kind::Edit,
        HashMap::from([(Prop::TEXT, Value::Str("メモ初期値".into()))]),
    );
    vm.active_component = "セーブメモエディット0".into();
    assert_eq!(vm.active_edit_name(), Some("セーブメモエディット0"));

    vm.scene.create(
        "セーブメモOK",
        Kind::Button,
        HashMap::from([
            (Prop::LEFT, Value::Int(200)),
            (Prop::TOP, Value::Int(200)),
            (Prop::WIDTH, Value::Int(80)),
            (Prop::HEIGHT, Value::Int(30)),
            (Prop::ONLBTNUP, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.set_mouse_button(false, true);
    vm.click_at(220.0, 215.0, false);
    vm.dispatch_events();
    assert_eq!(
        vm.frames.last().and_then(|f| f.sender.as_deref()),
        Some("セーブメモOK"),
        "child dialog OK button must dispatch while parent menu is IGNOREMOUSE=1"
    );
}

#[test]
fn savescreen_snapshots_only_objects_visible_before_menu_creation() {
    let mut vm = fixture_vm();
    vm.scene.create("背景", Kind::Image, HashMap::new());
    vm.scene.create(
        "メッセージボックス土台",
        Kind::Image,
        HashMap::from([(Prop::PARENT, Value::Str(ROOT.into()))]),
    );
    assert_eq!(
        vm.call_engine(
            Func::SAVESCREEN,
            &[Value::Str("mem:__workscr.gal".into())],
            &[]
        ),
        Some(Value::Bool(true))
    );
    vm.scene.create("システムメニュー", Kind::Menu, HashMap::new());
    let req = vm.take_pending_savescreen().pop().unwrap();
    assert!(req.visible_names.contains("背景"));
    assert!(!req.visible_names.contains("メッセージボックス土台"));
    assert!(!req.visible_names.contains("システムメニュー"));
}

#[test]
fn createcg_uses_arg6_priority_for_draw_order() {
    let mut vm = fixture_vm();
    // Logo created BEFORE background, but with priority 1300 > 0 (like Diana title).
    vm.system_text_event(
        "メッセージボックス",
        "CREATECG",
        &[
            "ロゴ".into(),
            "$FFFFFF".into(),
            "NORMAL".into(),
            "#1".into(),
            "C".into(),
            "B".into(),
            "1300".into(),
            "".into(),
            "0".into(),
        ],
    );
    vm.system_text_event(
        "メッセージボックス",
        "CREATECG",
        &[
            "メインメニュー".into(),
            "$000000".into(),
            "NORMAL".into(),
            "#1".into(),
            "C".into(),
            "B".into(),
            "0".into(),
            "".into(),
            "0".into(),
        ],
    );
    let order: Vec<&str> = vm.scene.draw_order().into_iter().map(|o| o.name.as_str()).collect();
    let logo_pos = order.iter().position(|n| *n == "ロゴ").unwrap();
    let bg_pos = order.iter().position(|n| *n == "メインメニュー").unwrap();
    assert_eq!(vm.scene.get("ロゴ").unwrap().int(Prop::PRIORITY, -1), 1300);
    assert_eq!(vm.scene.get("メインメニュー").unwrap().int(Prop::PRIORITY, -1), 0);
    assert!(logo_pos > bg_pos, "higher priority CREATECG must draw on top");
}

#[test]
fn tpword_condition_filters_history_only_glyphs_from_main_box() {
    use crate::lsb::tpword::{Glyph, TpWord};
    let mut vm = fixture_vm();
    vm.history_max = 10;
    vm.scene.create("メッセージボックス", Kind::Message, HashMap::new());
    let tw = TpWord {
        version: 105,
        decorators: vec![],
        conditions: vec!["".into(), "履歴用メッセージボックス".into()],
        links: vec![],
        body: vec![
            Glyph::Char {
                ch: "▶".into(),
                decorator: 0,
                link: -1,
                speed: 0,
                condition: 1,
            },
            Glyph::Char {
                ch: "あ".into(),
                decorator: 0,
                link: -1,
                speed: 0,
                condition: 0,
            },
        ],
    };
    vm.run_text("メッセージボックス", &tw, false, true, false);
    vm.update(1000.0, 5000);
    let main_text = vm.scene.get("メッセージボックス").unwrap().str(Prop::TEXT);
    assert_eq!(main_text, "あ", "history-only glyph must not appear in main box");
    let hist_text: String = vm
        .history
        .back()
        .unwrap()
        .text
        .iter()
        .filter_map(|it| match it {
            TextItem::Char(c) => Some(c.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(hist_text, "▶あ", "history-only glyph must be preserved in backlog");
}

#[test]
fn vm_snapshot_roundtrip_restores_stack_scene_arrays_and_keeps_live_status() {
    let mut vm = fixture_vm();
    vm.globals.insert("章番号".into(), Value::Int(3));
    vm.global_scopes.insert("章番号".into(), 0);
    vm.globals.insert(
        "持ち物".into(),
        Value::Array(vec![Value::Str("鍵".into()), Value::Int(42)]),
    );
    vm.global_scopes.insert("持ち物".into(), 0);
    vm.globals.insert("ステータス最終セーブ番号".into(), Value::Int(0));
    vm.global_scopes.insert("ステータス最終セーブ番号".into(), 3);
    vm.scene.create(
        "メッセージボックス",
        Kind::Message,
        HashMap::from([(Prop::TEXT, Value::Str("セーブ時点の台詞".into()))]),
    );
    vm.scene.get_mut("メッセージボックス").unwrap().text = vec![
        TextItem::Char("セ".into()),
        TextItem::Char("ー".into()),
        TextItem::Char("ブ".into()),
    ];
    let snap = vm.encode_snapshot();

    let mut vm2 = fixture_vm();
    vm2.globals.insert("ステータス最終セーブ番号".into(), Value::Int(7));
    vm2.global_scopes.insert("ステータス最終セーブ番号".into(), 3);
    vm2.restore_snapshot(&snap).expect("restore snapshot");

    assert_eq!(vm2.globals.get("章番号"), Some(&Value::Int(3)));
    assert_eq!(
        vm2.globals.get("持ち物"),
        Some(&Value::Array(vec![Value::Str("鍵".into()), Value::Int(42)]))
    );
    assert_eq!(
        vm2.globals.get("ステータス最終セーブ番号"),
        Some(&Value::Int(7)),
        "scope-3 status globals must keep their live values across GameLoad"
    );
    let mb = vm2.scene.get("メッセージボックス").expect("restored message box");
    assert_eq!(mb.str(Prop::TEXT), "セーブ時点の台詞");
    assert_eq!(mb.text.len(), 3);
}

#[test]
fn load_cabinet_and_named_flip_restores_gameplay_and_deletes_tmpscreen() {
    let mut vm = fixture_vm();
    // Create gameplay background in cohort 1 and move it into a cabinet via SaveCabinet.
    vm.scene.set_cohort(1);
    vm.scene.create("背景", Kind::Image, HashMap::new());
    vm.scene.mark_back("背景");
    use crate::lsb::Field;
    let save_cab = Command {
        kind: CmdType::SaveCabinet as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 0,
        fields: vec![
            (
                "components".into(),
                Field::Props(vec![(
                    Prop::NAME,
                    literal(Param::Str("キャビネット".into())),
                )]),
            ),
            ("Act".into(), Field::Expr(int_expr(1))),
            ("Targets".into(), Field::Exprs(vec![])),
        ],
    };
    vm.step_cabinet(CmdType::SaveCabinet, &save_cab);
    assert!(vm.scene.get("背景").is_none());

    // Simulate GameLoad post-load callback (ロード後コール):
    // LoadCabinet unpacks 背景 to back, ImgNew creates __tmpscreen in the SAME cohort,
    // then Flip(Act=0, Targets=["__tmpscreen"], Delete=true) fades out & deletes __tmpscreen
    // while bringing 背景 back to the front surface!
    vm.scene.set_cohort(4);
    let load_cab = Command {
        kind: CmdType::LoadCabinet as u8,
        ..save_cab
    };
    vm.step_cabinet(CmdType::LoadCabinet, &load_cab);
    assert!(vm.scene.on_back("背景"));
    vm.scene.create("__tmpscreen", Kind::Image, HashMap::new());

    let flip = flip_command(0, 0, true, 1, &["__tmpscreen"]);
    vm.step_flip(&flip);

    assert!(
        vm.scene.get("__tmpscreen").is_none(),
        "__tmpscreen target must be deleted by Flip(Act=0, Delete=1)"
    );
    assert!(
        vm.scene.get("背景").is_some() && !vm.scene.on_back("背景"),
        "LoadCabinet-restored gameplay object must be visible on the front surface"
    );
}

#[test]
fn root_exit_stays_alive_when_interactive_buttons_remain() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "了承ボタン",
        Kind::Image,
        HashMap::from([
            (Prop::LEFT, Value::Int(100)),
            (Prop::TOP, Value::Int(100)),
            (Prop::WIDTH, Value::Int(120)),
            (Prop::HEIGHT, Value::Int(40)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONLBTNUP, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    // Returning from the sole root frame should NOT end the VM while an interactive button exists.
    assert_eq!(vm.frames.len(), 1);
    vm.do_return(Value::Bool(true));
    assert!(vm.frames.is_empty());
    assert!(!vm.ended(), "VM must stay in idle event loop while buttons exist");
    vm.update(100.0, 100);
    assert!(!vm.ended());
}

#[test]
fn root_exit_stays_alive_and_fires_onidle_for_non_message_objects() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "時計",
        Kind::Box,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONIDLE, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.scene.create(
        "過去へ馳せる夢",
        Kind::Box,
        HashMap::from([
            (Prop::LEFT, Value::Int(100)),
            (Prop::TOP, Value::Int(100)),
            (Prop::WIDTH, Value::Int(40)),
            (Prop::HEIGHT, Value::Int(30)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONMOUSEIN, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.do_return(Value::Bool(true));
    assert!(vm.frames.is_empty());
    assert!(
        !vm.ended(),
        "VM must stay alive when visible ONIDLE / ONMOUSEIN handlers exist"
    );
    vm.fire_idle_events();
    assert!(
        vm.queue
            .iter()
            .any(|ev| ev.obj == "時計" && ev.prop == Prop::ONIDLE),
        "non-Message visible objects must enqueue ONIDLE events"
    );
}

#[test]
fn scope3_var_new_preserves_restored_status_value() {
    let mut vm = fixture_vm();
    vm.globals
        .insert("初回起動チェック".into(), Value::Bool(true));
    vm.global_scopes.insert("初回起動チェック".into(), 3);

    // Simulating boot script VarNew("初回起動チェック", scope=3, InitVal=false)
    let cmd = crate::lsb::Command {
        kind: CmdType::VarNew as u8,
        indent: 0,
        mute: false,
        not_update: true,
        line_no: 1,
        fields: vec![
            ("Name".into(), crate::lsb::Field::Str("初回起動チェック".into())),
            ("Type".into(), crate::lsb::Field::Byte(3)),
            ("Scope".into(), crate::lsb::Field::Byte(3)),
            (
                "InitVal".into(),
                crate::lsb::Field::Expr(crate::lsb::LiveParser {
                    entries: vec![crate::lsb::OpeData {
                        op: crate::lsb::op::TO,
                        name: "____arg".into(),
                        func: None,
                        operands: vec![crate::lsb::Param::Flag(false)],
                    }],
                }),
            ),
        ],
    };
    let mut detail = String::new();
    vm.step_var_new(&cmd, &mut detail);
    assert_eq!(
        vm.globals.get("初回起動チェック"),
        Some(&Value::Bool(true)),
        "scope-3 status global loaded before boot must not be reset by VarNew"
    );
}

#[test]
fn caption_click_hitbox_hits_caption_without_clicking_through_ignored_message_box() {
    let mut vm = fixture_vm();
    // Underlying dialogue box with IGNOREMOUSE=1 waiting for click
    vm.scene.create(
        "メッセージボックス",
        Kind::Message,
        HashMap::from([
            (Prop::LEFT, Value::Int(10)),
            (Prop::TOP, Value::Int(10)),
            (Prop::WIDTH, Value::Int(580)),
            (Prop::HEIGHT, Value::Int(480)),
            (Prop::PRIORITY, Value::Int(1100)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(1)),
        ]),
    );
    let tp = crate::lsb::TpWord {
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
    vm.run_text("メッセージボックス", &tp, false, false, false);
    vm.update_plays();
    assert!(
        vm.play_of("メッセージボックス")
            .is_some_and(|p| p.waiting_click)
    );
    // Clickable System Menu Caption (WIDTH/HEIGHT omitted -> 0, computed from text metrics)
    vm.scene.create(
        "テキストログ",
        Kind::Caption,
        HashMap::from([
            (Prop::LEFT, Value::Int(50)),
            (Prop::TOP, Value::Int(60)),
            (Prop::FONTHEIGHT, Value::Int(30)),
            (Prop::TEXT, Value::Str("テキストログ".into())),
            (Prop::PRIORITY, Value::Int(2000)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(0)),
            (Prop::ONLBTNUP, Value::Str("open_backlog.lsb".into())),
        ]),
    );
    vm.sync_caption_metrics("テキストログ");
    assert!(vm.get_prop("テキストログ", Prop::WIDTH).as_int() > 80);

    vm.click_at(80.0, 72.0, false);
    assert!(
        vm.queue
            .iter()
            .any(|ev| ev.obj == "テキストログ" && ev.prop == Prop::ONLBTNUP),
        "clicking Caption must fire ONLBTNUP"
    );
    assert!(
        vm.play_of("メッセージボックス")
            .is_some_and(|p| p.waiting_click),
        "click on Caption must NOT click through to IGNOREMOUSE=1 Message box"
    );
}

#[test]
fn history_count_and_call_hist_scroll_to_bottom() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "履歴用メッセージボックス",
        Kind::Message,
        HashMap::from([
            (Prop::WIDTH, Value::Int(500)),
            (Prop::HEIGHT, Value::Int(100)),
            (Prop::FONTHEIGHT, Value::Int(25)),
            (Prop::VISIBLE, Value::Bool(true)),
        ]),
    );
    for i in 0..10 {
        vm.append_history(
            "p".into(),
            vec![TextItem::Char(format!("Line {i}"))],
        );
    }
    let total_px = vm.get_var("@HistoryCount").as_int();
    assert!(
        total_px >= 200,
        "@HistoryCount must report total history pixel height (got {total_px})"
    );
    let scroll_pos = (total_px - 100).max(0);
    let cmd = crate::lsb::Command {
        kind: CmdType::CallHist as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 1,
        fields: vec![
            (
                "Target".into(),
                crate::lsb::Field::Expr(crate::lsb::LiveParser {
                    entries: vec![crate::lsb::OpeData {
                        op: crate::lsb::op::TO,
                        name: "____arg".into(),
                        func: None,
                        operands: vec![crate::lsb::Param::Str("履歴用メッセージボックス".into())],
                    }],
                }),
            ),
            (
                "Index".into(),
                crate::lsb::Field::Expr(crate::lsb::LiveParser {
                    entries: vec![crate::lsb::OpeData {
                        op: crate::lsb::op::TO,
                        name: "____arg".into(),
                        func: None,
                        operands: vec![crate::lsb::Param::Int(scroll_pos as i32)],
                    }],
                }),
            ),
            (
                "Count".into(),
                crate::lsb::Field::Expr(crate::lsb::LiveParser {
                    entries: vec![crate::lsb::OpeData {
                        op: crate::lsb::op::TO,
                        name: "____arg".into(),
                        func: None,
                        operands: vec![crate::lsb::Param::Int(100)],
                    }],
                }),
            ),
        ],
    };
    vm.step_call_hist(&cmd);
    let hist_obj = vm.scene.get("履歴用メッセージボックス").unwrap();
    assert_eq!(hist_obj.scroll_y, scroll_pos as i32);
    assert!(!hist_obj.text.is_empty());
}

#[test]
fn while_loop_completes_data_iteration_within_single_tick() {
    let mut vm = fixture_vm();
    let script = Arc::new(crate::lsb::Lsb {
        name: "while_data.lsb".into(),
        version: 117,
        flags: 0,
        command_params: vec![],
        commands: vec![
            crate::lsb::Command {
                kind: CmdType::WhileInit as u8,
                indent: 0,
                mute: false,
                not_update: false,
                line_no: 1,
                fields: vec![(
                    "Calc".into(),
                    crate::lsb::Field::Expr(crate::lsb::LiveParser {
                        entries: vec![crate::lsb::OpeData {
                            op: crate::lsb::op::TO,
                            name: "i".into(),
                            func: None,
                            operands: vec![crate::lsb::Param::Int(0)],
                        }],
                    }),
                )],
            },
            crate::lsb::Command {
                kind: CmdType::While as u8,
                indent: 0,
                mute: false,
                not_update: false,
                line_no: 2,
                fields: vec![
                    (
                        "Calc".into(),
                        crate::lsb::Field::Expr(crate::lsb::LiveParser {
                            entries: vec![crate::lsb::OpeData {
                                op: crate::lsb::op::SMALL,
                                name: "____arg".into(),
                                func: None,
                                operands: vec![
                                    crate::lsb::Param::Var("i".into()),
                                    crate::lsb::Param::Int(400),
                                ],
                            }],
                        }),
                    ),
                    ("End".into(), crate::lsb::Field::U32(3)),
                ],
            },
            crate::lsb::Command {
                kind: CmdType::WhileLoop as u8,
                indent: 0,
                mute: false,
                not_update: false,
                line_no: 3,
                fields: vec![
                    (
                        "Calc".into(),
                        crate::lsb::Field::Expr(crate::lsb::LiveParser {
                            entries: vec![
                                crate::lsb::OpeData {
                                    op: crate::lsb::op::PLUS,
                                    name: "____0".into(),
                                    func: None,
                                    operands: vec![
                                        crate::lsb::Param::Var("i".into()),
                                        crate::lsb::Param::Int(1),
                                    ],
                                },
                                crate::lsb::OpeData {
                                    op: crate::lsb::op::TO,
                                    name: "i".into(),
                                    func: None,
                                    operands: vec![crate::lsb::Param::Var("____0".into())],
                                },
                            ],
                        }),
                    ),
                    ("Start".into(), crate::lsb::Field::U32(1)),
                ],
            },
            crate::lsb::Command {
                kind: CmdType::Calc as u8,
                indent: 0,
                mute: false,
                not_update: false,
                line_no: 4,
                fields: vec![(
                    "Calc".into(),
                    crate::lsb::Field::Expr(crate::lsb::LiveParser {
                        entries: vec![crate::lsb::OpeData {
                            op: crate::lsb::op::TO,
                            name: "done".into(),
                            func: None,
                            operands: vec![crate::lsb::Param::Flag(true)],
                        }],
                    }),
                )],
            },
        ],
    });
    vm.frames = vec![Frame {
        script,
        pc: 0,
        locals: HashMap::new(),
        result_var: String::new(),
        params: vec![],
        saved_state: None,
        sender: None,
        event_prop: None,
        auto_scrap_sender: false,
        stale_pause_notify: false,
    }];
    vm.state = State::Running;
    vm.update(16.0, 20_000);
    assert_eq!(vm.get_var("i"), Value::Int(400));
    assert_eq!(vm.get_var("done"), Value::Bool(true));
}

#[test]
fn while_loop_yields_bounded_busy_poll_without_exhausting_budget() {
    let mut vm = fixture_vm();
    let script = Arc::new(crate::lsb::Lsb {
        name: "while_poll.lsb".into(),
        version: 117,
        flags: 0,
        command_params: vec![],
        commands: vec![
            crate::lsb::Command {
                kind: CmdType::While as u8,
                indent: 0,
                mute: false,
                not_update: false,
                line_no: 1,
                fields: vec![
                    (
                        "Calc".into(),
                        crate::lsb::Field::Expr(crate::lsb::LiveParser {
                            entries: vec![crate::lsb::OpeData {
                                op: crate::lsb::op::EQUAL,
                                name: "____arg".into(),
                                func: None,
                                operands: vec![
                                    crate::lsb::Param::Var("stop".into()),
                                    crate::lsb::Param::Flag(false),
                                ],
                            }],
                        }),
                    ),
                    ("End".into(), crate::lsb::Field::U32(2)),
                ],
            },
            crate::lsb::Command {
                kind: CmdType::WhileLoop as u8,
                indent: 0,
                mute: false,
                not_update: false,
                line_no: 2,
                fields: vec![
                    ("Calc".into(), crate::lsb::Field::Expr(Default::default())),
                    ("Start".into(), crate::lsb::Field::U32(0)),
                ],
            },
        ],
    });
    vm.set_var("stop", Value::Bool(false));
    vm.frames = vec![Frame {
        script,
        pc: 0,
        locals: HashMap::new(),
        result_var: String::new(),
        params: vec![],
        saved_state: None,
        sender: None,
        event_prop: None,
        auto_scrap_sender: false,
        stale_pause_notify: false,
    }];
    vm.state = State::Running;
    let steps = vm.update(16.0, 20_000);
    assert!(steps < 20_000, "busy poll should yield before frame budget");
    assert!(vm.budget_location.is_none());
    vm.set_var("stop", Value::Bool(true));
    vm.update(32.0, 20_000);
    assert!(vm.frames.is_empty());
}

#[test]
fn status_flush_defers_during_wait_until_transition_and_flushes_when_idle() {
    let mut vm = fixture_vm();
    vm.global_scopes.insert("メタシナリオ完了".into(), 3);
    vm.globals
        .insert("メタシナリオ完了".into(), Value::Bool(true));
    vm.status_dirty = true;
    vm.state = State::WaitUntil {
        until: 1000.0,
        skippable: false,
    };
    assert!(
        !vm.is_idle_for_status_flush(),
        "timed WaitUntil transition must not trigger background status flush"
    );
    vm.state = State::WaitText {
        target: "メッセージボックス".into(),
    };
    assert!(
        vm.is_idle_for_status_flush(),
        "WaitText interactive wait is safe for background status flush"
    );
    vm.frames.clear();
    vm.state = State::Running;
    assert!(
        vm.is_idle_for_status_flush(),
        "empty call stack at root is safe for background status flush"
    );
}

#[test]
fn full_clear_flip_deletes_message_ui_subtrees_even_same_cohort_and_with_sound() {
    let mut vm = fixture_vm();
    vm.scene.set_cohort(1);
    // Simulate a custom System Menu created in the current cohort (never marked
    // presented because it contains a child MesNew) plus a click Sound created
    // right before the reset Flip, plus a stale plate whose object is no longer on_back.
    vm.scene.create("stale_bg", Kind::Image, HashMap::new());
    vm.plates.push(["stale_bg".to_string()].into_iter().collect());
    vm.scene.create("menu_bg", Kind::Movie, HashMap::new());
    vm.scene.create(
        "menu_tip",
        Kind::Message,
        HashMap::from([(Prop::PARENT, Value::Str("menu_bg".into()))]),
    );
    vm.scene.create("shield", Kind::Box, HashMap::new());
    vm.scene.mark_presented(&["stale_bg".into(), "shield".into()]);
    vm.scene
        .create("click_se", Kind::Other(CmdType::Sound as u8), HashMap::new());

    vm.step_flip(&flip_command(1, 0, true, 1, &[]));
    assert!(
        vm.scene.get("menu_bg").is_none(),
        "same-cohort menu owning a tooltip MesNew must be deleted by full-clear Flip"
    );
    assert!(vm.scene.get("menu_tip").is_none());
    assert!(vm.scene.get("shield").is_none());
    assert!(vm.scene.get("stale_bg").is_none());
}

#[test]
fn assign_temp_aliases_reads_writes_and_indexed_arrays_without_polluting_globals() {
    let mut vm = fixture_vm();
    vm.global_scopes.insert("st1".into(), 3);
    vm.globals.insert("st1".into(), Value::Int(1));
    vm.global_scopes.insert("rk189".into(), 3);
    vm.globals.insert("rk189".into(), Value::Int(0));
    vm.globals.insert(
        "arr".into(),
        Value::Array(vec![Value::Int(10), Value::Int(20)]),
    );

    // AssignTemp("st1"); @Temp = 4 writes directly to st1 without creating globals["@Temp"].
    let bind_st1 = LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::FUNC,
            name: String::new(),
            func: Some(Func::ASSIGNTEMP),
            operands: vec![Param::Str("st1".into())],
        }],
    };
    let _ = eval(&bind_st1, &mut vm);
    assert_eq!(vm.system_var("@Temp"), Some(Value::Int(1)));
    vm.status_dirty = false;
    vm.assign("@Temp", Value::Int(4));
    assert_eq!(vm.globals.get("st1"), Some(&Value::Int(4)));
    assert!(vm.status_dirty, "writing scope-3 alias via @Temp must mark status_dirty");
    assert!(
        !vm.globals.contains_key("@Temp"),
        "@Temp must never be stored as a literal global variable"
    );

    // Rebinding to rk189 reads rk189 (0), not stale 4.
    let bind_rk = LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::FUNC,
            name: String::new(),
            func: Some(Func::ASSIGNTEMP),
            operands: vec![Param::Str("rk189".into())],
        }],
    };
    let _ = eval(&bind_rk, &mut vm);
    assert_eq!(vm.system_var("@Temp"), Some(Value::Int(0)));

    // Indexed array read/write through @Temp[1] = 99 updates arr[1].
    let bind_arr = LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::FUNC,
            name: String::new(),
            func: Some(Func::ASSIGNTEMP),
            operands: vec![Param::Str("arr".into())],
        }],
    };
    let _ = eval(&bind_arr, &mut vm);
    let set_idx = LiveParser {
        entries: vec![
            crate::lsb::OpeData {
                op: crate::lsb::op::DIMTO,
                name: "____slot".into(),
                func: None,
                operands: vec![Param::Var("@Temp".into()), Param::Int(1)],
            },
            crate::lsb::OpeData {
                op: crate::lsb::op::TO,
                name: "____slot".into(),
                func: None,
                operands: vec![Param::Int(99)],
            },
        ],
    };
    let _ = eval(&set_idx, &mut vm);
    assert_eq!(
        vm.globals.get("arr"),
        Some(&Value::Array(vec![Value::Int(10), Value::Int(99)]))
    );
}

#[test]
fn text_ins_replaces_previous_text_and_empty_text_ins_clears() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "tip",
        Kind::Message,
        HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
    );
    let make_plan = |s: &str| {
        if s.is_empty() {
            vec![]
        } else {
            vec![crate::scene::Pending::Text {
                items: s
                    .chars()
                    .map(|ch| crate::scene::TextItem::Char(ch.to_string()))
                    .collect(),
                already_read: false,
            }]
        }
    };
    vm.start_play("tip", make_plan("First tooltip"));
    vm.now = 10_000.0;
    vm.update_plays();
    assert_eq!(vm.scene.get("tip").unwrap().str(Prop::TEXT), "First tooltip");

    vm.start_play("tip", make_plan("Second tooltip"));
    vm.now = 20_000.0;
    vm.update_plays();
    assert_eq!(
        vm.scene.get("tip").unwrap().str(Prop::TEXT),
        "Second tooltip",
        "TextIns without prior TextClr on same target must replace rather than append"
    );

    vm.start_play("tip", make_plan(""));
    assert_eq!(
        vm.scene.get("tip").unwrap().str(Prop::TEXT),
        "",
        "Empty TextIns must clear existing text"
    );
    assert!(
        !vm.scene
            .get("tip")
            .unwrap()
            .get(Prop::PLAYING)
            .is_some_and(Value::truthy)
    );
}

#[test]
fn mouse_wheel_sets_virtual_key_clicks_dispatches_onwheel_and_clamps_scrollbar() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "panel",
        Kind::Box,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::WIDTH, Value::Int(400)),
            (Prop::HEIGHT, Value::Int(300)),
            (Prop::IGNOREMOUSE, Value::Int(2)), // IM_CLICK: still receives wheel/hover
            (Prop::ONWHEELUP, Value::Str("wheel_up.lsc".into())),
            (Prop::ONWHEELDOWN, Value::Str("wheel_down.lsc".into())),
        ]),
    );
    vm.scene.create(
        "sb",
        Kind::Slider,
        HashMap::from([
            (Prop::MIN, Value::Int(0)),
            (Prop::MAX, Value::Int(100)),
            (Prop::VALUE, Value::Int(50)),
        ]),
    );

    vm.set_mouse_wheel(true, false);
    assert!(vm.key_clicks.contains(&257), "wheel up must set @KeyClick[257]");
    assert!(vm.key_repeats.contains(&257));
    vm.wheel_at(50.0, 50.0, true, false);
    assert_eq!(vm.queue.len(), 1);
    assert_eq!(vm.queue[0].obj, "panel");
    assert_eq!(vm.queue[0].prop, Prop::ONWHEELUP);

    vm.queue.clear();
    vm.set_mouse_wheel(false, true);
    assert!(vm.key_clicks.contains(&256), "wheel down must set @KeyClick[256]");
    vm.wheel_at(50.0, 50.0, false, true);
    assert_eq!(vm.queue.len(), 1);
    assert_eq!(vm.queue[0].prop, Prop::ONWHEELDOWN);

    vm.apply_set_prop("sb", Prop::VALUE, Value::Int(-25));
    assert_eq!(vm.scene.get("sb").unwrap().int(Prop::VALUE, -1), 0);
    vm.apply_set_prop("sb", Prop::VALUE, Value::Int(250));
    assert_eq!(vm.scene.get("sb").unwrap().int(Prop::VALUE, -1), 100);
}

#[test]
fn memo_new_creates_editable_kind_edit_without_placeholder_warning() {
    let mut vm = fixture_vm();
    assert_eq!(Kind::from_cmd(CmdType::MemoNew as u8), Kind::Edit);
    let str_expr = |s: &str| LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::TO,
            name: String::new(),
            func: None,
            operands: vec![Param::Str(s.into())],
        }],
    };
    let int_expr = |n: i32| LiveParser {
        entries: vec![crate::lsb::OpeData {
            op: crate::lsb::op::TO,
            name: String::new(),
            func: None,
            operands: vec![Param::Int(n)],
        }],
    };
    vm.scene.create(
        "shield_parent",
        Kind::Box,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::PRIORITY, Value::Int(200_000)),
            (Prop::WIDTH, Value::Int(960)),
            (Prop::HEIGHT, Value::Int(540)),
        ]),
    );
    let cmd = Command {
        kind: CmdType::MemoNew as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 1,
        fields: vec![(
            "components",
            crate::lsb::Field::Props(vec![
                (Prop::NAME, str_expr("memo1")),
                (Prop::PARENT, str_expr("shield_parent")),
                (Prop::WIDTH, int_expr(300)),
                (Prop::HEIGHT, int_expr(200)),
                (Prop::PRIORITY, int_expr(2000)),
                (Prop::VISIBLE, int_expr(1)),
                (Prop::TEXT, str_expr("hello\nworld")),
            ]),
        )],
    };
    vm.step_obj_new(CmdType::MemoNew, &cmd);
    let obj = vm.scene.get("memo1").expect("memo1 created");
    assert_eq!(obj.kind, Kind::Edit);
    assert_eq!(obj.str(Prop::TEXT), "hello\nworld");
    assert!(
        !vm.unimpl.keys().any(|k| k.contains("MemoNew")),
        "MemoNew must not log an unimplemented placeholder warning"
    );

    // Even when an underlying Message box has a higher raw local PRIORITY (5000 > 2000),
    // memo1 is drawn above it via shield_parent (PRIORITY=200000) and must consume clicks.
    vm.scene.create(
        "msg",
        Kind::Message,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::PRIORITY, Value::Int(5000)),
            (Prop::WIDTH, Value::Int(400)),
            (Prop::HEIGHT, Value::Int(400)),
            (Prop::ONNOTIFY, Value::Str("notify.lsc".into())),
        ]),
    );
    vm.scene.get_mut("msg").unwrap().play = Some(crate::scene::Playback {
        waiting_click: true,
        ..Default::default()
    });
    vm.set_mouse_button(false, true);
    vm.click_at(50.0, 50.0, false);
    assert_eq!(vm.active_edit_name(), Some("memo1"));
    assert!(
        vm.scene
            .get("msg")
            .unwrap()
            .play
            .as_ref()
            .unwrap()
            .waiting_click,
        "clicking MemoNew must not fall through to advance underlying dialogue"
    );
}

#[test]
fn timer_with_autoscrap_false_repeats_without_explicit_repeat_prop() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "watch_timer",
        Kind::Other(CmdType::Timer as u8),
        HashMap::from([
            (Prop::DELAY, Value::Int(0)),
            (Prop::PAUSED, Value::Bool(false)),
            (Prop::AUTOSCRAP, Value::Bool(false)),
            (Prop::ONNOTIFY, Value::Str("watch.lsc".into())),
        ]),
    );
    vm.now = 10.0;
    vm.timers.insert(
        "watch_timer".into(),
        TimerState {
            due_at: 10.0,
            paused_at: None,
        },
    );

    vm.update_timers();
    assert_eq!(vm.queue.len(), 1);
    assert_eq!(vm.queue[0].prop, Prop::ONNOTIFY);
    assert!(
        vm.timers.contains_key("watch_timer"),
        "Timer with AUTOSCRAP=0 must remain scheduled for subsequent ticks"
    );

    vm.queue.clear();
    vm.now = 26.0;
    vm.update_timers();
    assert_eq!(vm.queue.len(), 1);
    assert!(vm.timers.contains_key("watch_timer"));
}

#[test]
fn click_before_queued_pause_notify_cancels_stale_pause_and_avoids_deadlock() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "msg",
        Kind::Message,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONNOTIFY, Value::Str("ゲームメイン.lsb".into())),
            (Prop::ONPLAYING, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.start_play(
        "msg",
        vec![
            Pending::Text {
                items: vec![TextItem::Char("A".into())],
                already_read: false,
            },
            Pending::Pause,
            Pending::Text {
                items: vec![TextItem::Char("B".into()), TextItem::Char("C".into())],
                already_read: false,
            },
            Pending::Click,
        ],
    );

    // Advance past chunk 1 -> hits Pending::Pause, setting waiting_click=true and queueing ONNOTIFY("PAUSE").
    vm.now = 100.0;
    vm.update_plays();
    assert!(vm.play_of("msg").is_some_and(|p| p.waiting_click));
    assert!(vm.get_prop("msg", Prop::TEXTPAUSED).truthy());
    assert!(vm.queue.iter().any(|ev| {
        ev.obj == "msg"
            && ev.prop == Prop::ONNOTIFY
            && ev.params.first().map(Value::as_str).as_deref() == Some("PAUSE")
    }));

    // User clicks BEFORE the queued ONNOTIFY("PAUSE") has been dispatched.
    vm.click();
    assert!(vm.play_of("msg").is_some_and(|p| !p.waiting_click));
    assert!(!vm.get_prop("msg", Prop::TEXTPAUSED).truthy());
    assert!(
        !vm.queue.iter().any(|ev| {
            ev.obj == "msg"
                && ev.prop == Prop::ONNOTIFY
                && ev.params.first().map(Value::as_str).as_deref() == Some("PAUSE")
        }),
        "dismissing a pause via click must purge any stale queued ONNOTIFY(PAUSE)"
    );

    // Advancing playback proceeds smoothly through chunk 2 to Pending::Click without deadlocking.
    vm.now = 500.0;
    vm.update_plays();
    let msg = vm.scene.get("msg").unwrap();
    assert_eq!(msg.str(Prop::TEXT), "ABC");
    assert!(msg.play.as_ref().is_some_and(|p| p.waiting_click));
    assert!(!msg.get(Prop::TEXTPAUSED).is_some_and(Value::truthy));
}

#[test]
fn onplaying_and_repeating_timer_events_deduplicate_in_queue() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "msg",
        Kind::Message,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONPLAYING, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.start_play(
        "msg",
        vec![Pending::Text {
            items: vec![
                TextItem::Char("A".into()),
                TextItem::Char("B".into()),
                TextItem::Char("C".into()),
            ],
            already_read: false,
        }],
    );

    vm.now = 50.0;
    vm.update_plays();
    vm.now = 100.0;
    vm.update_plays();
    vm.now = 150.0;
    vm.update_plays();
    let onplaying_count = vm
        .queue
        .iter()
        .filter(|ev| ev.obj == "msg" && ev.prop == Prop::ONPLAYING)
        .count();
    assert_eq!(
        onplaying_count, 1,
        "ONPLAYING must not flood the event queue across consecutive frames"
    );

    vm.scene.create(
        "t0",
        Kind::Other(CmdType::Timer as u8),
        HashMap::from([
            (Prop::DELAY, Value::Int(0)),
            (Prop::AUTOSCRAP, Value::Bool(false)),
            (Prop::ONNOTIFY, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.timers.insert(
        "t0".into(),
        TimerState {
            due_at: 10.0,
            paused_at: None,
        },
    );
    vm.now = 10.0;
    vm.update_timers();
    vm.now = 26.0;
    vm.update_timers();
    vm.now = 42.0;
    vm.update_timers();
    let timer_count = vm
        .queue
        .iter()
        .filter(|ev| ev.obj == "t0" && ev.prop == Prop::ONNOTIFY)
        .count();
    assert_eq!(
        timer_count, 1,
        "repeating Timer must not pile up duplicate queued events before previous one dispatches"
    );
}

#[test]
fn setprop_text_on_open_modal_menu_refreshes_choices_saved_state_and_auto_width() {
    let mut vm = fixture_vm();
    vm.set_menu_font_override(crate::text::find_font(None, 0));

    // Create an auto-sized modal save menu (like LiveNovel セーブメニュー).
    let mut props = HashMap::from([
        (Prop::NAME, Value::Str("save_menu".into())),
        (Prop::TEXT, Value::Str("01. ----\r\n02. ----".into())),
        (Prop::FONTHEIGHT, Value::Int(20)),
        (Prop::MARGINX, Value::Int(8)),
        (Prop::ROWCOUNT, Value::Int(10)),
        (Prop::VISIBLE, Value::Bool(true)),
        (Prop::ONSELECT, Value::Str("ゲームメイン.lsb".into())),
    ]);
    let initial_choices = vec!["01. ----".to_string(), "02. ----".to_string()];
    vm.set_menu_intrinsic_width(&mut props, &initial_choices, 2);
    vm.scene.create("save_menu", Kind::Menu, props);
    if let Some(o) = vm.scene.get_mut("save_menu") {
        o.menu_auto_width = true;
        o.menu_auto_height = true;
    }
    vm.push_modal_menu(State::Menu {
        name: "save_menu".into(),
        choices: initial_choices.clone(),
        values: initial_choices,
        var: "選択値".into(),
    });
    let width_before = vm.get_prop("save_menu", Prop::WIDTH).as_int();

    // Simulate entering ONSELECT handler (moves State::Menu into frame.saved_state).
    vm.choose(0);
    vm.dispatch_events();
    assert!(matches!(vm.state, State::Running));
    assert!(matches!(
        vm.frames.last().and_then(|f| f.saved_state.as_ref()),
        Some(State::Menu { name, .. }) if name == "save_menu"
    ));

    // Handler updates PR_TEXT in place after GameSave without closing the menu.
    assert!(vm.apply_set_prop(
        "save_menu",
        Prop::TEXT,
        Value::Str("01. 2026/12/21 19:45 第一章 教室\r\n02. ----".into()),
    ));

    let width_after = vm.get_prop("save_menu", Prop::WIDTH).as_int();
    assert!(
        width_after > width_before,
        "auto-width menu must grow to fit updated save slot caption ({width_before} -> {width_after})"
    );
    let (_, live_choices) = vm.modal_menu().expect("modal menu still open");
    assert_eq!(
        live_choices,
        vec!["01. 2026/12/21 19:45 第一章 教室", "02. ----"]
    );

    // Exiting the ONSELECT handler restores saved_state — it must preserve the updated choices!
    vm.do_return(Value::Empty);
    assert!(matches!(
        &vm.state,
        State::Menu { name, choices, values, .. }
            if name == "save_menu"
                && choices == &vec!["01. 2026/12/21 19:45 第一章 教室".to_string(), "02. ----".to_string()]
                && values == &vec!["01. 2026/12/21 19:45 第一章 教室".to_string(), "02. ----".to_string()]
    ));
}

#[test]
fn sound_autoscraps_after_pcm_duration_and_unblocks_wait_exists() {
    let mut vm = fixture_vm();
    vm.now = 100.0;

    let cmd = Command {
        kind: CmdType::Sound as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 1,
        fields: vec![(
            "components".into(),
            crate::lsb::Field::Props(vec![
                (Prop::NAME, literal(Param::Str("キャンセル".into()))),
                (Prop::SOURCE, literal(Param::Str("se.wav".into()))),
                (Prop::VOLUME, int_expr(1000)),
                (Prop::REPEAT, int_expr(0)),
                (Prop::AUTOSCRAP, int_expr(1)),
            ]),
        )],
    };
    vm.step_sound(&cmd);

    assert!(vm.scene.get("キャンセル").is_some());
    assert_eq!(
        vm.get_prop("キャンセル", Prop::PLAYING),
        Value::Bool(true)
    );
    assert!(
        vm.events
            .iter()
            .any(|e| matches!(e, Event::PlaySound { channel, repeat: false, .. } if channel == "キャンセル"))
    );

    // Wait a tiny amount — sound should still exist before PCM duration completes.
    vm.now = 101.0;
    vm.update_sounds();
    assert!(
        vm.scene.get("キャンセル").is_some(),
        "AUTOSCRAP sound must remain alive while playing"
    );

    // Advance well past se.wav clip duration — sound must auto-scrap so Exists() becomes false.
    vm.now = 10_000.0;
    vm.update_sounds();
    assert!(
        vm.scene.get("キャンセル").is_none(),
        "one-shot AUTOSCRAP=1 sound must auto-scrap after finishing"
    );
    assert_eq!(
        vm.call_engine(Func::EXISTS, &[Value::Str("キャンセル".into())], &[]),
        Some(Value::Bool(false))
    );
}

#[test]
fn sound_autoscraps_immediately_when_asset_missing() {
    let mut vm = fixture_vm();
    vm.now = 50.0;
    let cmd = Command {
        kind: CmdType::Sound as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 1,
        fields: vec![(
            "components".into(),
            crate::lsb::Field::Props(vec![
                (Prop::NAME, literal(Param::Str("missing_se".into()))),
                (Prop::SOURCE, literal(Param::Str("nonexistent.ogg".into()))),
                (Prop::REPEAT, int_expr(0)),
                (Prop::AUTOSCRAP, int_expr(1)),
            ]),
        )],
    };
    vm.step_sound(&cmd);
    assert!(vm.scene.get("missing_se").is_some());

    vm.now = 51.0;
    vm.update_sounds();
    assert!(
        vm.scene.get("missing_se").is_none(),
        "missing AUTOSCRAP=1 sound must not stall Wait(Exists(...) == 1)"
    );
}

#[test]
fn movie_stop_fades_and_scraps_sound_channels_and_respects_replacement() {
    let mut vm = fixture_vm();
    vm.now = 1000.0;

    let make_bgm = |name: &str| Command {
        kind: CmdType::Sound as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 1,
        fields: vec![(
            "components".into(),
            crate::lsb::Field::Props(vec![
                (Prop::NAME, literal(Param::Str(name.into()))),
                (Prop::SOURCE, literal(Param::Str("se.wav".into()))),
                (Prop::VOLUME, int_expr(1000)),
                (Prop::REPEAT, int_expr(1)),
                (Prop::AUTOSCRAP, int_expr(0)),
            ]),
        )],
    };
    let make_stop = |target: &str, time_ms: i32, wait: i32| Command {
        kind: CmdType::MovieStop as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 2,
        fields: vec![
            (
                "Target".into(),
                crate::lsb::Field::Expr(literal(Param::Str(target.into()))),
            ),
            ("Time".into(), crate::lsb::Field::Expr(int_expr(time_ms))),
            ("Wait".into(), crate::lsb::Field::Expr(int_expr(wait))),
            ("StopEvent".into(), crate::lsb::Field::Expr(int_expr(0))),
        ],
    };

    // 1) Time=0 immediately stops and scraps the Sound object.
    vm.step_sound(&make_bgm("bgm_instant"));
    vm.events.clear();
    vm.step_movie_stop(&make_stop("bgm_instant", 0, 0));
    assert!(vm.scene.get("bgm_instant").is_none());
    assert!(
        vm.events
            .iter()
            .any(|e| matches!(e, Event::StopSound { channel } if channel == "bgm_instant"))
    );

    // 2) Time=500, Wait=0 emits FadeSound, keeps object alive during fade, then scraps at deadline.
    vm.step_sound(&make_bgm("ワードBGM"));
    vm.events.clear();
    vm.step_movie_stop(&make_stop("ワードBGM", 500, 0));
    assert!(matches!(vm.state, State::Running));
    assert!(vm.scene.get("ワードBGM").is_some());
    assert!(vm.events.iter().any(|e| matches!(
        e,
        Event::FadeSound {
            channel,
            duration_ms: 500
        } if channel == "ワードBGM"
    )));

    vm.now = 1499.0;
    vm.update_sounds();
    assert!(vm.scene.get("ワードBGM").is_some());

    vm.now = 1500.0;
    vm.update_sounds();
    assert!(
        vm.scene.get("ワードBGM").is_none(),
        "MovieStop fade must scrap the sound object once fade completes"
    );

    // 3) Replacing a fading Sound channel with a new Sound must cancel the old stop deadline.
    vm.now = 2000.0;
    vm.step_sound(&make_bgm("ワードBGM"));
    vm.step_movie_stop(&make_stop("ワードBGM", 2000, 0));
    vm.step_sound(&make_bgm("ワードBGM"));
    vm.now = 5000.0;
    vm.update_sounds();
    assert!(
        vm.scene.get("ワードBGM").is_some(),
        "new Sound created on the same channel must not be scrapped by an earlier MovieStop"
    );

    // 4) Time=500, Wait=1 enters State::WaitUntil for 500ms.
    vm.now = 6000.0;
    vm.step_movie_stop(&make_stop("ワードBGM", 500, 1));
    assert!(matches!(
        vm.state,
        State::WaitUntil {
            until,
            skippable: false
        } if (until - 6500.0).abs() < 1e-6
    ));
}

#[test]
fn sound_volume_motion_and_snapshot_restore_sync_set_sound_volume() {
    let mut vm = fixture_vm();
    vm.now = 0.0;
    let cmd = Command {
        kind: CmdType::Sound as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 1,
        fields: vec![(
            "components".into(),
            crate::lsb::Field::Props(vec![
                (Prop::NAME, literal(Param::Str("BGM".into()))),
                (Prop::SOURCE, literal(Param::Str("se.wav".into()))),
                (Prop::VOLUME, int_expr(0)),
                (Prop::REPEAT, int_expr(1)),
                (Prop::AUTOSCRAP, int_expr(0)),
            ]),
        )],
    };
    vm.step_sound(&cmd);

    // Snapshot & restore (simulating GameSave(50) -> GameLoad(50) when BGM was faded to 0).
    let snap = vm.encode_snapshot();
    vm.events.clear();
    vm.restore_snapshot(&snap).expect("restore snapshot");
    assert!(vm.events.iter().any(|e| matches!(
        e,
        Event::PlaySound {
            channel,
            volume,
            repeat: true,
            ..
        } if channel == "BGM" && volume.abs() < 1e-6
    )));

    // PropMotion fades BGM volume back up to 1000 over 500ms — update_sounds must emit SetSoundVolume.
    vm.events.clear();
    vm.scene.add_motion(crate::scene::Motion {
        name: Some("BGMフェード".into()),
        obj: "BGM".into(),
        prop: Prop::VOLUME,
        from: 0.0,
        to: 1000.0,
        start: 0.0,
        dur: 500.0,
        soft: false,
        move_type: 0,
        is_prop_motion: true,
        paused: false,
        paused_at: None,
    });
    vm.now = 250.0;
    vm.scene.update(250.0);
    vm.update_sounds();
    assert!(vm.events.iter().any(|e| matches!(
        e,
        Event::SetSoundVolume { channel, volume } if channel == "BGM" && (*volume - 0.5).abs() < 0.02
    )));

    vm.events.clear();
    vm.now = 500.0;
    vm.scene.update(500.0);
    vm.update_sounds();
    assert!(vm.events.iter().any(|e| matches!(
        e,
        Event::SetSoundVolume { channel, volume } if channel == "BGM" && (*volume - 1.0).abs() < 0.02
    )));
}

#[test]
fn listcompo_filters_by_layer_type_parent_and_recursive() {
    use crate::scene::LayerType;

    let mut vm = fixture_vm();
    vm.scene.create("root_box", Kind::Box, HashMap::new());
    vm.scene.create(
        "nested_box",
        Kind::Box,
        HashMap::from([(Prop::PARENT, Value::Str("root_box".into()))]),
    );
    vm.scene.create(
        "nested_img",
        Kind::Image,
        HashMap::from([(Prop::PARENT, Value::Str("nested_box".into()))]),
    );
    vm.scene.create(
        "cinema_fx",
        Kind::Image,
        HashMap::from([(Prop::SOURCE, Value::Str("fx.lcm".into()))]),
    );
    if let Some(o) = vm.scene.get_mut("cinema_fx") {
        o.is_cinema_component = true;
        o.layer_type = LayerType::Cinema as u8;
    }
    vm.scene
        .create("bgm", Kind::Other(CmdType::Sound as u8), HashMap::new());
    vm.scene.create("clip", Kind::Movie, HashMap::new());
    vm.scene.create("title", Kind::Caption, HashMap::new());
    vm.scene.create("back_img", Kind::Image, HashMap::new());
    vm.scene.mark_back("back_img");

    // LT_BOX (2) across front surface
    let n_box = vm.call_engine(
        Func::LISTCOMPO,
        &[Value::Empty, Value::Int(LayerType::Box as i64)],
        &[Param::Var("out".into())],
    );
    assert_eq!(n_box, Some(Value::Int(2)));
    assert_eq!(
        vm.lookup("out"),
        Some(&Value::Array(vec![
            Value::Str("root_box".into()),
            Value::Str("nested_box".into()),
        ]))
    );

    // LT_CINEMA (4) distinguishes Cinema from regular Images (8)
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[Value::Empty, Value::Int(LayerType::Cinema as i64)],
            &[Param::Var("out".into())],
        ),
        Some(Value::Int(1))
    );
    assert_eq!(
        vm.lookup("out"),
        Some(&Value::Array(vec![Value::Str("cinema_fx".into())]))
    );
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[Value::Empty, Value::Int(LayerType::Images as i64)],
            &[Param::Var("out".into())],
        ),
        Some(Value::Int(1))
    );
    assert_eq!(
        vm.lookup("out"),
        Some(&Value::Array(vec![Value::Str("nested_img".into())]))
    );

    // LT_SOUND (17), LT_VIDEO (16), LT_LABEL (9)
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[Value::Empty, Value::Int(LayerType::Sound as i64)],
            &[Param::Var("out".into())],
        ),
        Some(Value::Int(1))
    );
    assert_eq!(
        vm.lookup("out"),
        Some(&Value::Array(vec![Value::Str("bgm".into())]))
    );
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[Value::Empty, Value::Int(LayerType::Video as i64)],
            &[Param::Var("out".into())],
        ),
        Some(Value::Int(1))
    );
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[Value::Empty, Value::Int(LayerType::Label as i64)],
            &[Param::Var("out".into())],
        ),
        Some(Value::Int(1))
    );

    // Parent + recursive: root_box -> nested_box -> nested_img (type LT_IMAGES=8)
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[
                Value::Empty,
                Value::Int(LayerType::Images as i64),
                Value::Str("root_box".into()),
                Value::Bool(false),
            ],
            &[Param::Var("out".into())],
        ),
        Some(Value::Int(0))
    );
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[
                Value::Empty,
                Value::Int(LayerType::Images as i64),
                Value::Str("root_box".into()),
                Value::Bool(true),
            ],
            &[Param::Var("out".into())],
        ),
        Some(Value::Int(1))
    );
    assert_eq!(
        vm.lookup("out"),
        Some(&Value::Array(vec![Value::Str("nested_img".into())]))
    );

    // Front root ("") vs BACKSURFACE
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[
                Value::Empty,
                Value::Int(LayerType::Box as i64),
                Value::Str(String::new()),
            ],
            &[Param::Var("out".into())],
        ),
        Some(Value::Int(1))
    );
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[
                Value::Empty,
                Value::Int(LayerType::Images as i64),
                Value::Str("BACKSURFACE".into()),
            ],
            &[Param::Var("out".into())],
        ),
        Some(Value::Int(1))
    );
    assert_eq!(
        vm.lookup("out"),
        Some(&Value::Array(vec![Value::Str("back_img".into())]))
    );

    // Prop::COMPOTYPE returns exact LayerType ordinals
    assert_eq!(
        vm.get_prop("cinema_fx", Prop::COMPOTYPE),
        Value::Int(LayerType::Cinema as i64)
    );
    assert_eq!(
        vm.get_prop("bgm", Prop::COMPOTYPE),
        Value::Int(LayerType::Sound as i64)
    );
    assert_eq!(
        vm.get_prop("nested_img", Prop::COMPOTYPE),
        Value::Int(LayerType::Images as i64)
    );
}

#[test]
fn listcompo_propmotion_tracks_active_motions_only_and_drops_to_zero() {
    use crate::scene::{LayerType, Motion};

    let mut vm = fixture_vm();
    // Background scene objects that must NOT keep ListCompo(ダミー, 26) > 0.
    vm.scene.create("ワード背景", Kind::Image, HashMap::new());
    vm.scene.create("事件矩形", Kind::Box, HashMap::new());
    vm.scene.create("シールド", Kind::Box, HashMap::new());

    // Synthetic CREATECG fade (is_prop_motion = false) must not count as LT_PROPMOTION.
    vm.scene.add_motion(Motion {
        name: None,
        obj: "ワード背景".into(),
        prop: Prop::ALPHA,
        from: 0.0,
        to: 255.0,
        start: 0.0,
        dur: 500.0,
        soft: false,
        move_type: 0,
        is_prop_motion: false,
        paused: false,
        paused_at: None,
    });
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[Value::Empty, Value::Int(LayerType::PropMotion as i64)],
            &[Param::Var("ダミー".into())],
        ),
        Some(Value::Int(0))
    );

    // Active PropMotion is listed by LT_PROPMOTION (26) and reports COMPOTYPE == 26.
    vm.scene.add_motion(Motion {
        name: Some("出来事移動".into()),
        obj: "事件矩形".into(),
        prop: Prop::LEFT,
        from: 960.0,
        to: 0.0,
        start: 0.0,
        dur: 300.0,
        soft: false,
        move_type: 2,
        is_prop_motion: true,
        paused: false,
        paused_at: None,
    });
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[Value::Empty, Value::Int(LayerType::PropMotion as i64)],
            &[Param::Var("ダミー".into())],
        ),
        Some(Value::Int(1))
    );
    assert_eq!(
        vm.lookup("ダミー"),
        Some(&Value::Array(vec![Value::Str("出来事移動".into())]))
    );
    assert_eq!(
        vm.get_prop("出来事移動", Prop::COMPOTYPE),
        Value::Int(LayerType::PropMotion as i64)
    );

    // Once the motion completes, ListCompo(ダミー, 26) drops to 0 so `While (ListCompo(ダミー, 26) > 0)` exits.
    vm.scene.update(300.0);
    assert_eq!(
        vm.call_engine(
            Func::LISTCOMPO,
            &[Value::Empty, Value::Int(LayerType::PropMotion as i64)],
            &[Param::Var("ダミー".into())],
        ),
        Some(Value::Int(0))
    );
    assert_eq!(vm.lookup("ダミー"), Some(&Value::Array(vec![])));
}

#[test]
fn snapshot_roundtrip_preserves_layer_type_and_cinema_flag() {
    use crate::scene::LayerType;

    let mut vm = fixture_vm();
    vm.scene.create(
        "fx",
        Kind::Image,
        HashMap::from([(Prop::SOURCE, Value::Str("fx.lcm".into()))]),
    );
    if let Some(o) = vm.scene.get_mut("fx") {
        o.is_cinema_component = true;
        o.layer_type = LayerType::Cinema as u8;
    }
    vm.scene.create("memo", Kind::Edit, HashMap::new());
    if let Some(o) = vm.scene.get_mut("memo") {
        o.layer_type = LayerType::Memo as u8;
    }

    let snap = vm.encode_snapshot();
    vm.scene.clear();
    vm.restore_snapshot(&snap).expect("restore v2 snapshot");

    let fx = vm.scene.get("fx").expect("fx restored");
    assert_eq!(fx.layer_type, LayerType::Cinema as u8);
    assert!(fx.is_cinema_component);
    let memo = vm.scene.get("memo").expect("memo restored");
    assert_eq!(memo.layer_type, LayerType::Memo as u8);
}

#[test]
fn stale_inflight_pause_notify_frame_cannot_re_pause_after_click() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "msg",
        Kind::Message,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::TEXTPAUSED, Value::Bool(false)),
        ]),
    );
    let script = vm.frames[0].script.clone();
    // Simulate ONNOTIFY("PAUSE") already popped from queue onto self.frames.
    vm.frames.push(Frame {
        script,
        pc: 0,
        locals: HashMap::new(),
        result_var: String::new(),
        params: vec![Value::Str("PAUSE".into())],
        saved_state: Some(State::Running),
        sender: Some("msg".into()),
        event_prop: Some(Prop::ONNOTIFY),
        auto_scrap_sender: false,
        stale_pause_notify: false,
    });
    vm.ensure_play("msg").unwrap().waiting_click = true;
    vm.scene.set("msg", Prop::TEXTPAUSED, Value::Bool(true));

    // Rapid click lands while ONNOTIFY("PAUSE") frame is still on self.frames.
    vm.click();
    assert!(!vm.get_prop("msg", Prop::TEXTPAUSED).truthy());
    assert!(vm.frames.last().unwrap().stale_pause_notify);

    // Next tick: stale frame executes SetProp("msg", TEXTPAUSED, 1) -> must be ignored!
    vm.apply_set_prop("msg", Prop::TEXTPAUSED, Value::Bool(true));
    assert!(
        !vm.get_prop("msg", Prop::TEXTPAUSED).truthy(),
        "stale ONNOTIFY(PAUSE) frame must not strand TEXTPAUSED=true"
    );

    // Also verify click recovers if a message box is somehow stranded in TEXTPAUSED && !waiting_click.
    vm.frames.pop();
    vm.scene.set("msg", Prop::TEXTPAUSED, Value::Bool(true));
    vm.play_mut("msg").unwrap().plan.push_back(Pending::Click);
    vm.click();
    assert!(!vm.get_prop("msg", Prop::TEXTPAUSED).truthy());
}

#[test]
fn cinema_sound_and_img_expose_index_count_and_respect_paused_and_seek() {
    let mut vm = fixture_vm();
    // 1) Cinema: PAUSED=1 holds INDEX at 0; unpausing advances INDEX to COUNT-1; SetProp(INDEX) seeks.
    vm.scene.create(
        "intro",
        Kind::Image,
        HashMap::from([
            (Prop::PAUSED, Value::Bool(true)),
            (Prop::REPEAT, Value::Bool(false)),
        ]),
    );
    if let Some(o) = vm.scene.get_mut("intro") {
        o.is_cinema_component = true;
    }
    let movie = crate::lcm::Movie {
        width: 16,
        height: 16,
        duration_frames: 60,
        clips: vec![],
    };
    vm.start_lcm_movie("intro", movie);
    assert_eq!(vm.get_prop("intro", Prop::COUNT), Value::Int(60));
    assert_eq!(vm.get_prop("intro", Prop::INDEX), Value::Int(0));
    assert!(!vm.get_prop("intro", Prop::PLAYING).truthy());

    // Advance 500ms while paused -> INDEX must stay 0.
    vm.now = 500.0;
    vm.update_cinemas();
    assert_eq!(vm.get_prop("intro", Prop::INDEX), Value::Int(0));

    // Unpause -> advance 500ms (30 frames at 60fps) -> INDEX ~= 30.
    vm.apply_set_prop("intro", Prop::PAUSED, Value::Bool(false));
    vm.update_cinemas();
    vm.now = 1000.0;
    vm.update_cinemas();
    assert_eq!(vm.get_prop("intro", Prop::INDEX), Value::Int(30));

    // Seek via SetProp(INDEX, 10).
    vm.apply_set_prop("intro", Prop::INDEX, Value::Int(10));
    assert_eq!(vm.get_prop("intro", Prop::INDEX), Value::Int(10));

    // Advance past end -> INDEX reaches COUNT - 1 = 59 and PLAYING becomes false.
    vm.now = 3000.0;
    vm.update_cinemas();
    assert_eq!(vm.get_prop("intro", Prop::INDEX), Value::Int(59));
    assert!(!vm.get_prop("intro", Prop::PLAYING).truthy());

    // 2) ImgNew: SetProp(INDEX) updates o.frame and Prop::INDEX.
    vm.scene.create(
        "pages",
        Kind::Image,
        HashMap::from([(Prop::COUNT, Value::Int(5)), (Prop::INDEX, Value::Int(0))]),
    );
    vm.apply_set_prop("pages", Prop::INDEX, Value::Int(3));
    assert_eq!(vm.scene.get("pages").unwrap().frame, 3);
    assert_eq!(vm.get_prop("pages", Prop::INDEX), Value::Int(3));
}

#[test]
fn system_vars_are_case_insensitive_for_at_prefix() {
    let mut vm = fixture_vm();
    vm.now = 1234.0;
    vm.set_mouse_button(false, true);
    assert_eq!(vm.system_var("@LClicK"), Some(Value::Bool(true)));
    assert_eq!(vm.system_var("@Tickcount"), Some(Value::Int(1234)));
    assert_eq!(vm.system_var("@sender"), Some(Value::Str(String::new())));
    vm.assign("@selstr", Value::Str("hello".into()));
    assert_eq!(vm.lookup("@SELSTR"), Some(&Value::Str("hello".into())));
}

#[test]
fn dbfindnext_reaches_eof_so_record_count_loop_terminates() {
    let mut db = crate::db::Db::default();
    db.call(Func::DBCREATETABLE, &[Value::Str("t".into())], &|_| None);
    db.load_tsv("t", "ID\tName\n1\ta\n2\tb\n");
    assert_eq!(db.call(Func::DBRECORDCOUNT, &[], &|_| None), Some(Value::Int(2)));
    assert_eq!(db.call(Func::DBGETRECNO, &[], &|_| None), Some(Value::Int(0)));
    assert_eq!(db.call(Func::DBFINDNEXT, &[], &|_| None), Some(Value::Bool(true)));
    assert_eq!(db.call(Func::DBGETRECNO, &[], &|_| None), Some(Value::Int(1)));
    assert_eq!(db.call(Func::DBFINDNEXT, &[], &|_| None), Some(Value::Bool(false)));
    // At EOF recno == record_count so `While (DBRecordCount() > DBGetRecNo())` exits.
    assert_eq!(db.call(Func::DBGETRECNO, &[], &|_| None), Some(Value::Int(2)));
}

#[test]
fn gal_1bpp_and_lcm_negative_opacity_parse_cleanly() {
    // Minimal Gale106 1-bpp 8x2 frame:
    let mut buf = Vec::new();
    buf.extend_from_slice(b"Gale106");
    let mut hdr = vec![0u8; 0x28];
    hdr[4..8].copy_from_slice(&8i32.to_le_bytes()); // w
    hdr[8..12].copy_from_slice(&2i32.to_le_bytes()); // h
    hdr[12..16].copy_from_slice(&1i32.to_le_bytes()); // bpp=1
    hdr[16..20].copy_from_slice(&1i32.to_le_bytes()); // 1 frame
    hdr[0x16] = 1; // raw compression (uncompressed)
    buf.extend_from_slice(&(hdr.len() as i32).to_le_bytes());
    buf.extend_from_slice(&hdr);
    buf.extend_from_slice(&0i32.to_le_bytes()); // frame name len
    buf.extend_from_slice(&[0xFF; 13]); // frame hdr (no colorkey)
    buf.extend_from_slice(&1i32.to_le_bytes()); // 1 layer
    buf.extend_from_slice(&8i32.to_le_bytes()); // w
    buf.extend_from_slice(&2i32.to_le_bytes()); // h
    buf.extend_from_slice(&1i32.to_le_bytes()); // bpp=1
    // 2-entry BGRA palette: index 0 = black, index 1 = white
    buf.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 0]);
    buf.extend_from_slice(&0i32.to_le_bytes()); // left
    buf.extend_from_slice(&0i32.to_le_bytes()); // top
    buf.push(1); // visible
    buf.extend_from_slice(&(-1i32).to_le_bytes()); // trans
    buf.extend_from_slice(&255i32.to_le_bytes()); // alpha
    buf.push(0); // alpha_on
    buf.extend_from_slice(&0i32.to_le_bytes()); // layer name len
    // 2 rows, 1 byte per row: 0b1010_0000 and 0b0101_0000
    buf.extend_from_slice(&2i32.to_le_bytes());
    buf.extend_from_slice(&[0b1010_0000, 0b0101_0000]);
    buf.extend_from_slice(&0i32.to_le_bytes()); // no alpha mask
    let decoded = crate::gal::decode(&buf).expect("1-bpp GAL decodes");
    assert_eq!((decoded.w, decoded.h), (8, 2));
    assert_eq!(&decoded.rgba[0..4], &[255, 255, 255, 255]);
    assert_eq!(&decoded.rgba[4..8], &[0, 0, 0, 255]);
}

#[test]
fn mouse_selindex_pi_historymaxcount_and_soundon_system_vars_work() {
    let mut vm = fixture_vm();
    vm.mouse_move(320.4, 180.6);
    assert_eq!(vm.system_var("@MouseX"), Some(Value::Int(320)));
    assert_eq!(vm.system_var("@MouseY"), Some(Value::Int(181)));
    let Some(Value::Float(pi)) = vm.system_var("@Pi") else {
        panic!("@Pi");
    };
    assert!((pi - std::f64::consts::PI).abs() < 1e-12);

    vm.assign("@HistoryMaxCount", Value::Int(50));
    assert_eq!(vm.system_var("@HistoryMaxCount"), Some(Value::Int(50)));
    assert_eq!(vm.history_max, 50);

    // @SoundON mute/unmute updates active playing Sound channel volumes.
    vm.scene.create(
        "BGM",
        Kind::Other(CmdType::Sound as u8),
        HashMap::from([(Prop::VOLUME, Value::Int(1000)), (Prop::REPEAT, Value::Bool(true))]),
    );
    vm.start_sound_clock("BGM", None, 1.0, true, false);
    vm.events.clear();
    vm.assign("@SoundON", Value::Bool(false));
    assert_eq!(vm.system_var("@SoundON"), Some(Value::Bool(false)));
    assert!(vm.events.iter().any(|e| matches!(
        e,
        Event::SetSoundVolume { channel, volume } if channel == "BGM" && *volume == 0.0
    )));
    vm.events.clear();
    vm.assign("@SoundON", Value::Bool(true));
    assert!(vm.events.iter().any(|e| matches!(
        e,
        Event::SetSoundVolume { channel, volume } if channel == "BGM" && (*volume - 1.0).abs() < 1e-6
    )));

    // @SelIndex tracks chosen modal menu index.
    vm.scene.create("m", Kind::Menu, HashMap::new());
    vm.state = State::Menu {
        name: "m".into(),
        choices: vec!["A".into(), "B".into()],
        values: vec!["va".into(), "vb".into()],
        var: "picked".into(),
    };
    vm.choose(1);
    assert_eq!(vm.system_var("@SelIndex"), Some(Value::Int(1)));
}

#[test]
fn sysevents_delegate_to_onnotify_and_listcompo_reads_cabinets() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "msg",
        Kind::Message,
        HashMap::from([(Prop::ONNOTIFY, Value::Str("ev.lsb".into()))]),
    );
    vm.system_text_event("msg", "NAMELABEL", &["春花".into()]);
    assert!(vm.queue.iter().any(|e| {
        e.obj == "msg"
            && e.prop == Prop::ONNOTIFY
            && e.params.first().map(Value::as_str).as_deref() == Some("NAMELABEL")
    }));
    assert!(!vm.warned.contains("unimpl:sysevent NAMELABEL"));

    // ListCompo(s, 0, "<cabinet_name>") returns saved objects inside vm.cabinets.
    vm.scene.create("bg_saved", Kind::Image, HashMap::new());
    vm.scene.mark_back("bg_saved");
    let obj = vm.scene.take("bg_saved").unwrap();
    vm.cabinets.insert("裏待機キャビネット".into(), vec![obj]);
    let n = vm.call_engine(
        Func::LISTCOMPO,
        &[
            Value::Empty,
            Value::Int(0),
            Value::Str("裏待機キャビネット".into()),
        ],
        &[Param::Var("s".into())],
    );
    assert_eq!(n, Some(Value::Int(1)));
    assert_eq!(
        vm.lookup("s"),
        Some(&Value::Array(vec![Value::Str("bg_saved".into())]))
    );
}

#[test]
fn engine_builtins_history_coords_db_pushvar_cinema_and_extract() {
    let mut vm = fixture_vm();

    // 1. SetHistoryMaxCount(format, count) uses arg 1 and trims history.
    for i in 0..5 {
        vm.history.push_back(HistoryEntry {
            page: "p".into(),
            text: vec![TextItem::Char(i.to_string())],
        });
    }
    assert_eq!(
        vm.call_engine(
            Func::SETHISTORYMAXCOUNT,
            &[Value::Str("標準".into()), Value::Int(2)],
            &[],
        ),
        Some(Value::Bool(true))
    );
    assert_eq!(vm.history_max, 2);
    assert_eq!(vm.history.len(), 2);

    // 2. ToScreenX/Y & ToClientX/Y transform via abs_pos(obj).
    vm.scene.create(
        "panel",
        Kind::Box,
        HashMap::from([(Prop::LEFT, Value::Int(100)), (Prop::TOP, Value::Int(50))]),
    );
    vm.scene.create(
        "child",
        Kind::Box,
        HashMap::from([
            (Prop::PARENT, Value::Str("panel".into())),
            (Prop::LEFT, Value::Int(20)),
            (Prop::TOP, Value::Int(30)),
        ]),
    );
    assert_eq!(
        vm.call_engine(Func::TOSCREENX, &[Value::Str("child".into()), Value::Int(5)], &[]),
        Some(Value::Int(125))
    );
    assert_eq!(
        vm.call_engine(Func::TOSCREENY, &[Value::Str("child".into()), Value::Int(7)], &[]),
        Some(Value::Int(87))
    );
    assert_eq!(
        vm.call_engine(Func::TOCLIENTX, &[Value::Str("child".into()), Value::Int(125)], &[]),
        Some(Value::Int(5))
    );
    assert_eq!(
        vm.call_engine(Func::TOCLIENTY, &[Value::Str("child".into()), Value::Int(87)], &[]),
        Some(Value::Int(7))
    );

    // 3. DBCreateTable(name, is_status) + DBGetTable(i, out_name, out_is_status) -> bool.
    vm.call_engine(
        Func::DBCREATETABLE,
        &[Value::Str("a_normal".into()), Value::Bool(false)],
        &[],
    );
    vm.call_engine(
        Func::DBCREATETABLE,
        &[Value::Str("b_status".into()), Value::Bool(true)],
        &[],
    );
    let r0 = vm.call_engine(
        Func::DBGETTABLE,
        &[Value::Int(0), Value::Empty, Value::Empty],
        &[Param::Int(0), Param::Var("nm".into()), Param::Var("st".into())],
    );
    assert_eq!(r0, Some(Value::Bool(true)));
    assert_eq!(vm.lookup("nm"), Some(&Value::Str("a_normal".into())));
    assert_eq!(vm.lookup("st"), Some(&Value::Bool(false)));
    let r1 = vm.call_engine(
        Func::DBGETTABLE,
        &[Value::Int(1), Value::Empty, Value::Empty],
        &[Param::Int(1), Param::Var("nm".into()), Param::Var("st".into())],
    );
    assert_eq!(r1, Some(Value::Bool(true)));
    assert_eq!(vm.lookup("nm"), Some(&Value::Str("b_status".into())));
    assert_eq!(vm.lookup("st"), Some(&Value::Bool(true)));
    let r2 = vm.call_engine(
        Func::DBGETTABLE,
        &[Value::Int(2), Value::Empty, Value::Empty],
        &[Param::Int(2), Param::Var("nm".into()), Param::Var("st".into())],
    );
    assert_eq!(r2, Some(Value::Bool(false)));

    // 4. PushVar / PopVar + LNYM3 snapshot roundtrip.
    vm.assign("選択値", Value::Str("orig".into()));
    vm.assign("選択番号", Value::Int(3));
    assert_eq!(
        vm.call_engine(
            Func::PUSHVAR,
            &[Value::Str("選択値".into()), Value::Str("選択番号".into())],
            &[],
        ),
        Some(Value::Bool(true))
    );
    vm.assign("選択値", Value::Str("nested".into()));
    vm.assign("選択番号", Value::Int(9));
    let snap = vm.encode_snapshot();
    vm.restore_snapshot(&snap).expect("restore LNYM3 snapshot");
    assert_eq!(vm.lookup("選択値"), Some(&Value::Str("nested".into())));
    assert_eq!(vm.call_engine(Func::POPVAR, &[], &[]), Some(Value::Bool(true)));
    assert_eq!(vm.lookup("選択値"), Some(&Value::Str("orig".into())));
    assert_eq!(vm.lookup("選択番号"), Some(&Value::Int(3)));

    // 5. SetCinemaProp / GetCinemaProp.
    let movie = crate::lcm::Movie {
        width: 100,
        height: 100,
        duration_frames: 10,
        clips: vec![crate::lcm::Track {
            name: "chara".into(),
            previous: None,
            start: 0,
            duration: 10,
            order: 0,
            pivot: [0, 0],
            position_start: [0, 0],
            position_end: [0, 0],
            position_curve: [0, 0],
            scale_x: [1.0, 1.0],
            scale_y: [1.0, 1.0],
            scale_curve: [0, 0],
            opacity_start: 255,
            opacity_end: 255,
            period: 0,
            flags: [false, false, false],
            content: crate::lcm::TrackContent::Image("old.gal".into()),
        }],
    };
    vm.scene.create("cin", Kind::Image, HashMap::new());
    vm.start_lcm_movie("cin", movie);
    assert_eq!(
        vm.call_engine(
            Func::SETCINEMAPROP,
            &[
                Value::Str("cin".into()),
                Value::Str("chara".into()),
                Value::Str("COP_SOURCE".into()),
                Value::Str("new.gal".into()),
            ],
            &[],
        ),
        Some(Value::Bool(true))
    );
    assert_eq!(
        vm.call_engine(
            Func::GETCINEMAPROP,
            &[
                Value::Str("cin".into()),
                Value::Str("chara".into()),
                Value::Str("COP_SOURCE".into()),
            ],
            &[],
        ),
        Some(Value::Str("new.gal".into()))
    );

    // 6. ExtractFile(mem:..., 0, "SS") writes into save_dir/SS/<file>.
    let tmp_dir = std::env::temp_dir().join(format!(
        "livenyan_extract_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    vm.save_dir = tmp_dir.clone();
    vm.mem_files.insert("shot1.gal".into(), b"GALDATA".to_vec());
    assert_eq!(
        vm.call_engine(
            Func::EXTRACTFILE,
            &[
                Value::Str("mem:shot1.gal".into()),
                Value::Int(0),
                Value::Str("SS".into()),
            ],
            &[],
        ),
        Some(Value::Bool(true))
    );
    assert_eq!(
        std::fs::read(tmp_dir.join("SS").join("shot1.gal")).unwrap(),
        b"GALDATA"
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn prop_motion_preserves_floats_honors_paused_and_plusxy_angle_clip_mapimg() {
    use crate::scene::Motion;

    let mut vm = fixture_vm();
    vm.scene.create(
        "parent",
        Kind::Box,
        HashMap::from([
            (Prop::LEFT, Value::Int(100)),
            (Prop::TOP, Value::Int(50)),
            (Prop::PLUSX, Value::Int(10)),
            (Prop::PLUSY, Value::Int(-5)),
        ]),
    );
    vm.scene.create(
        "sprite",
        Kind::Image,
        HashMap::from([
            (Prop::PARENT, Value::Str("parent".into())),
            (Prop::LEFT, Value::Int(20)),
            (Prop::TOP, Value::Int(30)),
            (Prop::PLUSX, Value::Int(3)),
            (Prop::PLUSY, Value::Int(7)),
            (Prop::WIDTH, Value::Int(100)),
            (Prop::HEIGHT, Value::Int(80)),
            (Prop::FLOATZOOMX, Value::Float(1.0)),
            (Prop::HOVERSOURCE, Value::Str("hover.gal".into())),
            (Prop::CLIPLEFT, Value::Int(10)),
            (Prop::CLIPTOP, Value::Int(5)),
            (Prop::CLIPWIDTH, Value::Int(40)),
            (Prop::CLIPHEIGHT, Value::Int(30)),
        ]),
    );

    // 1. PLUSX / PLUSY apply on both parent and child in abs_pos.
    let (ax, ay) = vm.scene.abs_pos(vm.scene.get("sprite").unwrap());
    assert_eq!((ax, ay), (133.0, 82.0));

    // 2. CLIP* produces expected source crop rectangle.
    assert_eq!(
        vm.scene.get("sprite").unwrap().clip_rect(100, 80),
        Some((10.0, 5.0, 40.0, 30.0))
    );

    // 3. ANGLE (256=360deg) <-> FLOATANGLE (2pi=360deg) sync & angle_rad().
    vm.apply_set_prop("sprite", Prop::ANGLE, Value::Int(64)); // 90 deg = pi/2
    assert!(
        (vm.scene.get("sprite").unwrap().angle_rad() - std::f64::consts::FRAC_PI_2).abs() < 1e-6
    );
    vm.apply_set_prop("sprite", Prop::FLOATANGLE, Value::Float(std::f64::consts::PI));
    assert_eq!(vm.get_prop("sprite", Prop::ANGLE), Value::Int(128));

    // 4. PropMotion preserves float values and honors Paused=1 until unpaused via SetProp.
    vm.now = 100.0;
    vm.scene.add_motion(Motion {
        name: Some("zoom_m".into()),
        obj: "sprite".into(),
        prop: Prop::FLOATZOOMX,
        from: 1.0,
        to: 2.0,
        start: 100.0,
        dur: 200.0,
        soft: false,
        move_type: 0,
        is_prop_motion: true,
        paused: true,
        paused_at: Some(100.0),
    });
    assert_eq!(vm.get_prop("zoom_m", Prop::PAUSED), Value::Bool(true));
    // While paused, advancing time must NOT move FLOATZOOMX.
    vm.now = 500.0;
    vm.scene.update(vm.now);
    assert_eq!(vm.get_prop("sprite", Prop::FLOATZOOMX), Value::Float(1.0));
    // Unpause at t=500 -> midpoint at t=600 must be exact Value::Float(1.5)!
    assert!(vm.apply_set_prop("zoom_m", Prop::PAUSED, Value::Bool(false)));
    assert_eq!(vm.get_prop("zoom_m", Prop::PAUSED), Value::Bool(false));
    vm.now = 600.0;
    vm.scene.update(vm.now);
    match vm.get_prop("sprite", Prop::FLOATZOOMX) {
        Value::Float(z) => assert!((z - 1.5).abs() < 1e-6, "expected 1.5, got {z}"),
        other => panic!("expected Value::Float(1.5), got {other:?}"),
    }

    // 5. Image with HOVERSOURCE & MapImgNew .imp fires ONMAPIN / ONMAPOUT on mouse_move.
    vm.apply_set_prop("sprite", Prop::ONMAPIN, Value::Str("ev.lsb".into()));
    vm.apply_set_prop("sprite", Prop::ONMAPOUT, Value::Str("ev.lsb".into()));
    vm.image_maps.insert(
        "sprite".into(),
        crate::imp::ImageMap {
            areas: vec![crate::imp::MapArea {
                name: "zoneA".into(),
                shape: crate::imp::MapShape::Rect {
                    left: 0,
                    top: 0,
                    right: 50,
                    bottom: 40,
                },
            }],
        },
    );
    // Pointer inside sprite (abs_pos 133, 82) & inside zoneA (0..50, 0..40) -> hovered + ONMAPIN.
    vm.queue.clear();
    vm.mouse_move(145.0, 95.0);
    assert!(vm.is_hovered("sprite"));
    assert!(vm.queue.iter().any(|e| {
        e.obj == "sprite"
            && e.prop == Prop::ONMAPIN
            && e.params == vec![Value::Str("zoneA".into()), Value::Int(0)]
    }));
    // Move outside zoneA (still inside sprite rect 133..233, 82..162) -> ONMAPOUT + unhovered.
    vm.queue.clear();
    vm.mouse_move(220.0, 150.0);
    assert!(!vm.is_hovered("sprite"));
    assert!(vm.queue.iter().any(|e| {
        e.obj == "sprite"
            && e.prop == Prop::ONMAPOUT
            && e.params == vec![Value::Str("zoneA".into()), Value::Int(0)]
    }));
}

#[test]
fn changecg_box_to_image_preserves_tag_alignment_and_alpha_without_parsing_fade_ms_as_left() {
    let mut vm = fixture_vm();
    // CREATECG solid black Box with C, B alignment and 500ms fade.
    vm.system_text_event(
        "メッセージボックス",
        "CREATECG",
        &[
            "背景".into(),
            "$000000".into(),
            "NORMAL".into(),
            "#1".into(),
            "C".into(),
            "B".into(),
            "0".into(),
            "19".into(),
            "500".into(),
            "0".into(),
            "0".into(),
            "".into(),
        ],
    );
    let box_obj = vm.scene.get("背景").expect("initial Box created");
    assert_eq!(box_obj.kind, Kind::Box);
    assert_eq!(box_obj.int(Prop::LEFT, -1), 0);
    assert_eq!(box_obj.int(Prop::TOP, -1), 0);
    assert_eq!(box_obj.str(Prop::TAG), "C,B");

    // CHANGECG Box -> Image with 500ms fade duration at args[4] (no alpha arg).
    vm.system_text_event(
        "メッセージボックス",
        "CHANGECG",
        &[
            "背景".into(),
            "グラフィック\\CG\\031.gal".into(),
            "NORMAL".into(),
            "19".into(),
            "500".into(),
            "0".into(),
            "0".into(),
            "".into(),
        ],
    );
    let img_obj = vm.scene.get("背景").expect("recreated Image");
    assert_eq!(img_obj.kind, Kind::Image);
    assert_eq!(img_obj.int(Prop::LEFT, -1), 0, "args[4]=500 is fade ms, not LEFT");
    assert_eq!(img_obj.int(Prop::TOP, -1), 0);
    assert_eq!(img_obj.str(Prop::TAG), "C,B");
    let fade_motion = vm
        .scene
        .motions
        .iter()
        .find(|m| m.obj == "背景" && m.prop == Prop::ALPHA)
        .expect("500ms alpha fade motion");
    assert_eq!(fade_motion.to, 255.0);

    // CHANGECG Image -> Box -> Image with 1500ms fade duration at args[4] and explicit args[11] alpha.
    vm.system_text_event(
        "メッセージボックス",
        "CHANGECG",
        &[
            "背景".into(),
            "$000000".into(),
            "NORMAL".into(),
            "1".into(),
            "0".into(),
        ],
    );
    assert_eq!(vm.scene.get("背景").unwrap().kind, Kind::Box);
    assert_eq!(vm.scene.get("背景").unwrap().str(Prop::TAG), "C,B");

    vm.system_text_event(
        "メッセージボックス",
        "CHANGECG",
        &[
            "背景".into(),
            "グラフィック\\暗闇.gal".into(),
            "NORMAL".into(),
            "1".into(),
            "1500".into(),
            "0".into(),
            "0".into(),
            "".into(),
            "1".into(),
            "0".into(),
            "0".into(),
            "200".into(),
        ],
    );
    let img2 = vm.scene.get("背景").expect("recreated Image 2");
    assert_eq!(img2.kind, Kind::Image);
    assert_eq!(img2.int(Prop::LEFT, -1), 0, "args[4]=1500 must not shift LEFT");
    assert_eq!(img2.int(Prop::TOP, -1), 0);
    assert_eq!(img2.str(Prop::TAG), "C,B");
    let fade2 = vm
        .scene
        .motions
        .iter()
        .find(|m| m.obj == "背景" && m.prop == Prop::ALPHA)
        .expect("1500ms alpha fade motion");
    assert_eq!(fade2.to, 200.0);

    // Same-kind CHANGECG (Image -> Image) honors args[11] alpha as well.
    vm.system_text_event(
        "メッセージボックス",
        "CHANGECG",
        &[
            "背景".into(),
            "グラフィック\\暗闇2.gal".into(),
            "NORMAL".into(),
            "1".into(),
            "0".into(),
            "0".into(),
            "0".into(),
            "".into(),
            "1".into(),
            "0".into(),
            "0".into(),
            "128".into(),
        ],
    );
    assert_eq!(vm.scene.get("背景").unwrap().int(Prop::ALPHA, -1), 128);
    assert_eq!(vm.scene.get("背景").unwrap().int(Prop::LEFT, -1), 0);
}

#[test]
fn createcg_and_changecg_parse_bbggrr_tcolor_without_swapping_rb() {
    let mut vm = fixture_vm();
    // Delphi TColor $1C407B -> B=0x1C, G=0x40, R=0x7B (warm sepia amber).
    vm.system_text_event(
        "メッセージボックス",
        "CREATECG",
        &[
            "msk".into(),
            "$1C407B".into(),
            "NORMAL".into(),
            "#1".into(),
            "C".into(),
            "B".into(),
            "500".into(),
            "".into(),
            "0".into(),
            "0".into(),
            "0".into(),
            "".into(),
            "1".into(),
            "0".into(),
            "0".into(),
            "100".into(),
        ],
    );
    let msk = vm.scene.get("msk").expect("msk box");
    assert_eq!(msk.int(Prop::ALPHA, -1), 100);
    assert_eq!(
        crate::text::tcolor(msk.int(Prop::COLOR, 0), 255),
        [0x7B, 0x40, 0x1C, 255]
    );

    // Box -> Box CHANGECG fast path also preserves $BBGGRR without swapping R/B.
    vm.system_text_event(
        "メッセージボックス",
        "CHANGECG",
        &[
            "msk".into(),
            "$1B2F5C".into(),
            "NORMAL".into(),
            "1".into(),
            "0".into(),
        ],
    );
    let msk = vm.scene.get("msk").expect("msk updated");
    assert_eq!(
        crate::text::tcolor(msk.int(Prop::COLOR, 0), 255),
        [0x5C, 0x2F, 0x1B, 255]
    );
}

#[test]
fn expand_system_event_arg_evaluates_nested_2d_array_expression() {
    let mut vm = fixture_vm();
    // パーティ管理[2, 1] = 3
    let mut party_row2 = vec![Value::Empty; 2];
    party_row2[1] = Value::Int(3);
    let mut party = vec![Value::Empty; 3];
    party[2] = Value::Array(party_row2);
    vm.assign("パーティ管理", Value::Array(party));

    // 戦闘汎用[3, 4] = "グラフィック\\UI\\status_p1.gal"
    let mut row3 = vec![Value::Empty; 5];
    row3[4] = Value::Str("グラフィック\\UI\\status_p1.gal".into());
    let mut table = vec![Value::Empty; 4];
    table[3] = Value::Array(row3);
    vm.assign("戦闘汎用", Value::Array(table));

    assert_eq!(
        vm.expand_system_event_arg("?戦闘汎用[パーティ管理[2,1],4]"),
        "グラフィック\\UI\\status_p1.gal"
    );
    // Undefined variable in ? expression resolves to empty string, not raw expr text.
    assert_eq!(vm.expand_system_event_arg("?未定義配列[0,0]"), "");
}

#[test]
fn empty_cinema_source_produces_no_warning_or_placeholder_deadline() {
    use crate::lsb::{Command, Field, LiveParser, OpeData, Param, op};

    let mut vm = fixture_vm();
    vm.warned.clear();
    let str_expr = |s: &str| LiveParser {
        entries: vec![OpeData {
            op: op::TO,
            name: "____arg".into(),
            func: None,
            operands: vec![Param::Str(s.into())],
        }],
    };
    let cmd = Command {
        kind: CmdType::Cinema as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 1,
        fields: vec![(
            "components",
            Field::Props(vec![
                (Prop::NAME, str_expr("サムネイル1")),
                (Prop::SOURCE, str_expr("")),
            ]),
        )],
    };
    vm.step_obj_new(CmdType::Cinema, &cmd);
    assert!(
        vm.scene.get("サムネイル1").is_some(),
        "empty Cinema container should still be created"
    );
    assert!(
        vm.warned.is_empty(),
        "empty Cinema source must produce 0 warnings, got {:?}",
        vm.warned
    );
    assert!(
        !vm.effect_busy("サムネイル1"),
        "empty Cinema must not arm a timed placeholder deadline"
    );
}

#[test]
fn rclickscrap_menu_fires_onclosing_and_onclosed_and_auto_scraps_on_return() {
    let mut vm = fixture_vm();
    // 1) RCLICKSCRAP=true with empty ONRBTNUP and non-empty ONCLOSED (like システムオプションメニュー).
    vm.scene.create(
        "システムオプションメニュー",
        Kind::Menu,
        HashMap::from([
            (Prop::RCLICKSCRAP, Value::Bool(true)),
            (Prop::ONCLOSED, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.push_modal_menu(State::Menu {
        name: "システムオプションメニュー".into(),
        choices: vec!["オプション1".into()],
        values: vec!["オプション1".into()],
        var: String::new(),
    });

    vm.click_at(-1.0, -1.0, true);
    assert!(
        vm.queue
            .iter()
            .any(|ev| ev.obj == "システムオプションメニュー" && ev.prop == Prop::ONCLOSED),
        "RCLICKSCRAP must queue ONCLOSED when ONRBTNUP and ONCLOSING are empty"
    );
    assert!(
        !vm.scene
            .get("システムオプションメニュー")
            .unwrap()
            .visible()
    );
    vm.dispatch_events();
    let frame = vm.frames.last().expect("ONCLOSED frame");
    assert_eq!(frame.event_prop, Some(Prop::ONCLOSED));
    assert!(frame.auto_scrap_sender);
    vm.do_return(Value::Empty);
    assert!(
        vm.scene.get("システムオプションメニュー").is_none(),
        "submenu must be scrapped after ONCLOSED returns"
    );

    // 2) RCLICKSCRAP=true with BOTH ONCLOSING and ONCLOSED chains ONCLOSING -> ONCLOSED -> scrap.
    vm.scene.create(
        "セーブメニュー",
        Kind::Menu,
        HashMap::from([
            (Prop::RCLICKSCRAP, Value::Bool(true)),
            (Prop::ONCLOSING, Value::Str("ゲームメイン.lsb".into())),
            (Prop::ONCLOSED, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.push_modal_menu(State::Menu {
        name: "セーブメニュー".into(),
        choices: vec!["01".into()],
        values: vec!["01".into()],
        var: String::new(),
    });

    vm.click_at(-1.0, -1.0, true);
    vm.dispatch_events();
    assert_eq!(vm.frames.last().unwrap().event_prop, Some(Prop::ONCLOSING));
    assert!(vm.frames.last().unwrap().auto_scrap_sender);
    vm.do_return(Value::Empty);
    // ONCLOSING queued ONCLOSED and deferred scrap until ONCLOSED returns.
    assert!(vm.scene.get("セーブメニュー").is_some());
    assert!(
        vm.queue
            .iter()
            .any(|ev| ev.obj == "セーブメニュー" && ev.prop == Prop::ONCLOSED)
    );
    vm.dispatch_events();
    assert_eq!(vm.frames.last().unwrap().event_prop, Some(Prop::ONCLOSED));
    assert!(vm.frames.last().unwrap().auto_scrap_sender);
    vm.do_return(Value::Empty);
    assert!(vm.scene.get("セーブメニュー").is_none());
}

#[test]
fn hidden_modal_menu_survives_submenu_and_restores_on_visible_true() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "システムメニュー",
        Kind::Menu,
        HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
    );
    vm.push_modal_menu(State::Menu {
        name: "システムメニュー".into(),
        choices: vec!["セーブ".into(), "オプション".into()],
        values: vec!["セーブ".into(), "オプション".into()],
        var: String::new(),
    });
    assert_eq!(
        vm.modal_menu().map(|(n, _)| n),
        Some("システムメニュー".into())
    );

    // Hiding parent menu while entering シナリオ回想 or オプション must NOT evict it from modal_menus.
    assert!(vm.apply_set_prop("システムメニュー", Prop::VISIBLE, Value::Bool(false)));
    assert!(matches!(vm.state, State::Running));
    assert!(vm.modal_menu().is_none());
    assert_eq!(vm.modal_menus.len(), 1);

    // Open submenu on top, then close submenu and unhide parent menu.
    vm.scene.create(
        "システムオプションメニュー",
        Kind::Menu,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::RCLICKSCRAP, Value::Bool(true)),
        ]),
    );
    vm.push_modal_menu(State::Menu {
        name: "システムオプションメニュー".into(),
        choices: vec!["音量".into()],
        values: vec!["音量".into()],
        var: String::new(),
    });
    assert_eq!(
        vm.modal_menu().map(|(n, _)| n),
        Some("システムオプションメニュー".into())
    );

    // Right-click closes submenu; parent is still hidden until SetProp(VISIBLE, true).
    vm.click_at(-1.0, -1.0, true);
    assert!(vm.scene.get("システムオプションメニュー").is_none());
    assert!(vm.modal_menu().is_none());

    // Restoring parent visibility immediately restores State::Menu and modal_menu().
    assert!(vm.apply_set_prop("システムメニュー", Prop::VISIBLE, Value::Bool(true)));
    assert_eq!(
        vm.modal_menu(),
        Some((
            "システムメニュー".into(),
            vec!["セーブ".into(), "オプション".into()]
        ))
    );
    assert!(matches!(
        &vm.state,
        State::Menu { name, .. } if name == "システムメニュー"
    ));

    // Explicit MenuClose removes it from modal_menus permanently even if AUTOSCRAP=false.
    let close_cmd = Command {
        kind: CmdType::MenuClose as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 0,
        fields: vec![("Target", crate::lsb::Field::Expr(literal(Param::Str("システムメニュー".into()))))],
    };
    vm.step_menu_close(&close_cmd);
    assert!(vm.modal_menus.is_empty());
    assert!(vm.apply_set_prop("システムメニュー", Prop::VISIBLE, Value::Bool(true)));
    assert!(vm.modal_menu().is_none());
}

#[test]
fn named_flip_ignores_same_cohort_message_ui_and_nonvisual_objects_when_restoring_cabinet() {
    use crate::lsb::Field;

    let mut vm = fixture_vm();
    vm.scene.set_cohort(1);
    vm.scene.create("背景", Kind::Image, HashMap::new());
    vm.scene.create("立A", Kind::Image, HashMap::new());
    vm.scene.mark_back("背景");
    vm.scene.mark_back("立A");
    let save_cab = Command {
        kind: CmdType::SaveCabinet as u8,
        indent: 0,
        mute: false,
        not_update: false,
        line_no: 0,
        fields: vec![
            (
                "components",
                Field::Props(vec![(
                    Prop::NAME,
                    literal(Param::Str("キャビネット".into())),
                )]),
            ),
            ("Act", Field::Expr(int_expr(1))),
            ("Targets", Field::Exprs(vec![])),
        ],
    };
    vm.step_cabinet(CmdType::SaveCabinet, &save_cab);

    // System menu cohort: メニュー背景 + message UI subtree + recreated cursor + Sound object.
    vm.scene.set_cohort(2);
    vm.scene.create("メニュー背景", Kind::Image, HashMap::new());
    vm.scene.create("メッセージボックス土台", Kind::Image, HashMap::new());
    vm.scene.create(
        "メッセージボックス",
        Kind::Message,
        HashMap::from([(Prop::PARENT, Value::Str("メッセージボックス土台".into()))]),
    );
    vm.scene.create(
        "メッセージカーソル",
        Kind::Image,
        HashMap::from([(Prop::PARENT, Value::Str("メッセージボックス土台".into()))]),
    );
    vm.scene.create(
        "click_se",
        Kind::Other(CmdType::Sound as u8),
        HashMap::new(),
    );

    let load_cab = Command {
        kind: CmdType::LoadCabinet as u8,
        ..save_cab
    };
    vm.step_cabinet(CmdType::LoadCabinet, &load_cab);
    assert!(vm.scene.on_back("背景"));
    assert!(vm.scene.on_back("立A"));

    let flip = flip_command(0, 0, true, 1, &["メニュー背景"]);
    vm.step_flip(&flip);

    assert!(vm.scene.get("メニュー背景").is_none());
    assert!(
        vm.scene.get("背景").is_some() && !vm.scene.on_back("背景"),
        "背景 must be restored to front surface, not wiped by same-cohort メッセージカーソル or Sound"
    );
    assert!(
        vm.scene.get("立A").is_some() && !vm.scene.on_back("立A"),
        "立A must be restored to front surface"
    );
}

#[test]
fn left_click_on_visible_overlay_above_message_box_does_not_advance_dialogue() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "背景",
        Kind::Image,
        HashMap::from([
            (Prop::LEFT, Value::Int(0)),
            (Prop::TOP, Value::Int(0)),
            (Prop::WIDTH, Value::Int(800)),
            (Prop::HEIGHT, Value::Int(600)),
            (Prop::PRIORITY, Value::Int(0)),
            (Prop::VISIBLE, Value::Bool(true)),
        ]),
    );
    vm.scene.create(
        "メッセージボックス",
        Kind::Message,
        HashMap::from([
            (Prop::LEFT, Value::Int(20)),
            (Prop::TOP, Value::Int(420)),
            (Prop::WIDTH, Value::Int(760)),
            (Prop::HEIGHT, Value::Int(160)),
            (Prop::PRIORITY, Value::Int(1000)),
            (Prop::VISIBLE, Value::Bool(true)),
        ]),
    );
    vm.start_play(
        "メッセージボックス",
        vec![
            Pending::Text {
                items: vec![TextItem::Char("A".into())],
                already_read: false,
            },
            Pending::Pause,
            Pending::Text {
                items: vec![TextItem::Char("B".into())],
                already_read: false,
            },
        ],
    );
    vm.now = 100.0;
    vm.update_plays();
    assert!(vm.play_of("メッセージボックス").unwrap().waiting_click);

    // Visible IGNOREMOUSE=0 system overlay above メッセージボックス (no left-click handler).
    vm.scene.create(
        "メニュー背景",
        Kind::Image,
        HashMap::from([
            (Prop::LEFT, Value::Int(0)),
            (Prop::TOP, Value::Int(0)),
            (Prop::WIDTH, Value::Int(800)),
            (Prop::HEIGHT, Value::Int(600)),
            (Prop::PRIORITY, Value::Int(10000)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(0)),
            (Prop::ONRBTNDOWN, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.set_mouse_button(false, true);
    vm.click_at(400.0, 500.0, false);
    assert!(
        vm.play_of("メッセージボックス").unwrap().waiting_click,
        "left-click on メニュー背景 overlay must NOT fall through to advance dialogue"
    );
    assert_eq!(vm.system_var("@LClick"), Some(Value::Bool(false)));

    // Once overlay is removed, clicking 背景 (lower priority than メッセージボックス) advances normally.
    vm.scrap_component("メニュー背景");
    vm.set_mouse_button(false, true);
    vm.click_at(400.0, 100.0, false);
    assert!(
        !vm.play_of("メッセージボックス").unwrap().waiting_click,
        "clicking lower-priority background must still advance dialogue"
    );
}

#[test]
fn ctrl_skip_advances_unread_text_despite_disabled_hud_skip_and_respects_ctrl_skip_flag() {
    let mut vm = fixture_vm();
    // Read-only HUD PrevMenu with disabled スキップ button (simulating unread dialogue 既読==0).
    vm.scene.create(
        "メッセージボックスコントロール",
        Kind::Menu,
        HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
    );
    vm.prevmenus.insert(
        "メッセージボックスコントロール".into(),
        PrevMenu {
            buttons: vec![PmButton {
                x: 0,
                y: 0,
                w: 40,
                h: 20,
                src: "skip.gal".into(),
                src_selected: "skip_on.gal".into(),
                src_disabled: "skip_off.gal".into(),
                name: "スキップ".into(),
                group: -1,
            }],
            hover: None,
        },
    );
    vm.call_engine(
        Func::SETENABLED,
        &[
            Value::Str("メッセージボックスコントロール".into()),
            Value::Str("スキップ".into()),
            Value::Bool(false),
        ],
        &[],
    );
    vm.scene.create(
        "msg",
        Kind::Message,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONNOTIFY, Value::Str("ゲームメイン.lsb".into())),
            (Prop::ONIDLE, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.start_play(
        "msg",
        vec![
            Pending::Text {
                items: vec![TextItem::Char("A".into())],
                already_read: false,
            },
            Pending::Pause,
            Pending::Text {
                items: vec![TextItem::Char("B".into())],
                already_read: false,
            },
            Pending::Click,
            Pending::Text {
                items: vec![TextItem::Char("C".into())],
                already_read: false,
            },
        ],
    );

    // 1) Holding physical Control (VK_CONTROL=17) keeps vm.skip == true and does NOT pre-latch TEXTPAUSED.
    vm.set_key_push(17, true);
    vm.skip = true;
    vm.update(100.0, 0);
    assert!(
        vm.skip,
        "physical Control skip must not be cleared by disabled read-only HUD スキップ button"
    );
    assert!(
        !vm.get_prop("msg", Prop::TEXTPAUSED).truthy(),
        "PAUSE must not pre-latch TEXTPAUSED=true while Ctrl-skip is active"
    );
    assert_eq!(
        vm.frames.last().and_then(|f| f.event_prop),
        Some(Prop::ONNOTIFY),
        "ONNOTIFY(PAUSE) should dispatch"
    );
    // Simulate LiveNovel イベント.lsb #1 early Exit when @KeyPush[17] is true (no cursor, no TEXTPAUSED).
    vm.do_return(Value::Empty);
    assert!(
        vm.play_of("msg").is_some_and(|p| !p.waiting_click),
        "early-exited ONNOTIFY(PAUSE) under Ctrl-skip must not deadlock in waiting_click"
    );
    // Next update advances past Pending::Pause and Pending::Click to reach "ABC".
    vm.queue.clear();
    vm.update(200.0, 0);
    assert_eq!(vm.scene.get("msg").unwrap().str(Prop::TEXT), "ABC");

    // 2) ONIDLE still fires while typing when Control is held.
    while vm.frames.last().is_some_and(|f| f.saved_state.is_some()) {
        vm.do_return(Value::Empty);
    }
    vm.opts.text_cps = 1.0; // slow typing if not skipped
    vm.assign("CTRLスキップON", Value::Int(0));
    vm.start_play(
        "msg",
        vec![
            Pending::Text {
                items: vec![TextItem::Char("X".into()), TextItem::Char("Y".into())],
                already_read: false,
            },
            Pending::Pause,
            Pending::Text {
                items: vec![TextItem::Char("Z".into())],
                already_read: false,
            },
        ],
    );
    vm.queue.clear();
    vm.now = 400.0;
    vm.update_plays(); // emits 1 char ("X"), still typing ("Y" remaining)
    vm.fire_idle_events();
    assert!(
        vm.queue
            .iter()
            .any(|ev| ev.obj == "msg" && ev.prop == Prop::ONIDLE),
        "ONIDLE must fire while typing when Control (@KeyPush[17]) is held"
    );

    // 3) CTRLスキップON = 0 blocks Ctrl-skip at Pending::Pause.
    vm.queue.clear();
    vm.update(2500.0, 0);
    assert!(
        vm.play_of("msg").is_some_and(|p| p.waiting_click),
        "CTRLスキップON=0 must stop Ctrl-skip at Pending::Pause"
    );
    assert!(vm.get_prop("msg", Prop::TEXTPAUSED).truthy());
    assert_eq!(vm.scene.get("msg").unwrap().str(Prop::TEXT), "XY");
}

#[test]
fn idle_scope3_clock_ticks_do_not_churn_statussavedata_until_flush_or_exit() {
    use std::sync::{Arc as StdArc, Mutex};

    let _guard = crate::save::SAVE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let writes: StdArc<Mutex<Vec<String>>> = StdArc::new(Mutex::new(Vec::new()));
    let writes_cb = writes.clone();
    crate::save::install_virtual_save_store(
        Vec::new(),
        Some(Box::new(move |path, _| {
            writes_cb.lock().unwrap().push(path.to_string());
        })),
    );

    let mut vm = fixture_vm();
    vm.global_scopes.insert("プレイ時間".into(), 3);
    vm.frames.clear();
    vm.state = State::Running;

    // Simulate 1-minute idle play-time clock incrementing scope-3 globals across 5s+ intervals.
    for tick in 1..=12 {
        vm.assign("プレイ時間", Value::Int(tick * 5));
        vm.update((tick * 5000) as f64, 0);
    }
    assert!(
        writes.lock().unwrap().is_empty(),
        "idle scope-3 clock ticks must NOT flush statussavedata every 5s"
    );
    assert!(vm.status_dirty);

    // Explicit flush (used by pause / export / dispose) persists global/statussavedata immediately.
    vm.flush_status();
    assert_eq!(
        writes.lock().unwrap().as_slice(),
        ["global/statussavedata"]
    );
    assert!(!vm.status_dirty);

    // Further scope-3 change flushes automatically when the VM reaches State::Ended (exit).
    vm.assign("プレイ時間", Value::Int(999));
    vm.state = State::Ended;
    vm.update(65_000.0, 0);
    assert_eq!(
        writes.lock().unwrap().as_slice(),
        ["global/statussavedata", "global/statussavedata"]
    );
    assert!(!vm.status_dirty);

    crate::save::clear_virtual_save_store();
}

#[test]
fn plain_image_overlay_and_createcg_allow_left_click_advance_while_modal_backdrop_blocks() {
    let mut vm = fixture_vm();
    vm.scene.create(
        "メッセージボックス",
        Kind::Message,
        HashMap::from([
            (Prop::LEFT, Value::Int(0)),
            (Prop::TOP, Value::Int(400)),
            (Prop::WIDTH, Value::Int(800)),
            (Prop::HEIGHT, Value::Int(200)),
            (Prop::PRIORITY, Value::Int(500)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(0)),
        ]),
    );
    // 1. CREATECG must create CG overlays with IGNOREMOUSE=1 (matching native LiveNovel イベント.lsb).
    vm.system_text_event(
        "メッセージボックス",
        "CREATECG",
        &[
            "logo".into(),
            "000000".into(),
            "".into(),
            "0".into(),
            "L".into(),
            "T".into(),
            "255".into(),
            "1000".into(),
        ],
    );
    assert_eq!(
        vm.scene.get("logo").and_then(|o| o.get(Prop::IGNOREMOUSE)),
        Some(&Value::Int(1)),
        "CREATECG must default IGNOREMOUSE=1"
    );

    // 2. Plain handlerless Kind::Image with IGNOREMOUSE=0 above a waiting Message box STILL allows left-click advance.
    vm.scene.create(
        "splash_cg",
        Kind::Image,
        HashMap::from([
            (Prop::LEFT, Value::Int(0)),
            (Prop::TOP, Value::Int(0)),
            (Prop::WIDTH, Value::Int(800)),
            (Prop::HEIGHT, Value::Int(600)),
            (Prop::PRIORITY, Value::Int(900)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(0)),
        ]),
    );
    vm.start_play(
        "メッセージボックス",
        vec![
            Pending::Text {
                items: vec![TextItem::Char("A".into())],
                already_read: false,
            },
            Pending::Pause,
            Pending::Text {
                items: vec![TextItem::Char("B".into())],
                already_read: false,
            },
        ],
    );
    vm.now = 100.0;
    vm.update_plays();
    assert!(vm.play_of("メッセージボックス").unwrap().waiting_click);

    vm.set_mouse_button(false, true);
    vm.click_at(400.0, 300.0, false);
    assert!(
        !vm.play_of("メッセージボックス").unwrap().waiting_click,
        "plain handlerless IGNOREMOUSE=0 Kind::Image above waiting Message must still allow left-click advance"
    );

    // 3. Active modal backdrop (Kind::Box IGNOREMOUSE=0) above Message STILL blocks left-click advance (D4).
    vm.start_play(
        "メッセージボックス",
        vec![
            Pending::Text {
                items: vec![TextItem::Char("C".into())],
                already_read: false,
            },
            Pending::Pause,
            Pending::Text {
                items: vec![TextItem::Char("D".into())],
                already_read: false,
            },
        ],
    );
    vm.now = 200.0;
    vm.update_plays();
    assert!(vm.play_of("メッセージボックス").unwrap().waiting_click);

    vm.scene.create(
        "メニュー背景",
        Kind::Box,
        HashMap::from([
            (Prop::LEFT, Value::Int(0)),
            (Prop::TOP, Value::Int(0)),
            (Prop::WIDTH, Value::Int(800)),
            (Prop::HEIGHT, Value::Int(600)),
            (Prop::PRIORITY, Value::Int(10000)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(0)),
        ]),
    );
    vm.set_mouse_button(false, true);
    vm.click_at(400.0, 500.0, false);
    assert!(
        vm.play_of("メッセージボックス").unwrap().waiting_click,
        "Kind::Box modal backdrop above waiting Message must block left-click advance"
    );
}

#[test]
fn modal_dialog_box_shield_blocks_rclick_and_lclick_leak_to_suspended_menu_and_backdrop() {
    let mut vm = fixture_vm();
    // Underlying system menu backdrop with ONRBTNDOWN (PRIORITY=10000)
    vm.scene.create(
        "メニュー背景",
        Kind::Box,
        HashMap::from([
            (Prop::LEFT, Value::Int(0)),
            (Prop::TOP, Value::Int(0)),
            (Prop::WIDTH, Value::Int(800)),
            (Prop::HEIGHT, Value::Int(600)),
            (Prop::PRIORITY, Value::Int(10000)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(0)),
            (Prop::ONRBTNDOWN, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    // Suspended save menu (RCLICKSCRAP=1, IGNOREMOUSE=1) child of メニュー背景
    vm.scene.create(
        "セーブメニュー",
        Kind::Menu,
        HashMap::from([
            (Prop::PARENT, Value::Str("メニュー背景".into())),
            (Prop::LEFT, Value::Int(100)),
            (Prop::TOP, Value::Int(100)),
            (Prop::WIDTH, Value::Int(400)),
            (Prop::HEIGHT, Value::Int(300)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::RCLICKSCRAP, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(1)),
        ]),
    );
    vm.push_modal_menu(State::Menu {
        name: "セーブメニュー".into(),
        choices: vec!["1. --".into()],
        values: vec!["1. --".into()],
        var: "選択値".into(),
    });
    // Underlying gameplay PrevMenu (PRIORITY=500)
    vm.scene.create(
        "下層メニュー",
        Kind::Menu,
        HashMap::from([
            (Prop::PRIORITY, Value::Int(500)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONSELECT, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );
    vm.prevmenus.insert(
        "下層メニュー".into(),
        PrevMenu {
            buttons: vec![PmButton {
                x: 10,
                y: 10,
                w: 100,
                h: 40,
                src: "b.gal".into(),
                src_selected: String::new(),
                src_disabled: String::new(),
                name: "btn".into(),
                group: 0,
            }],
            hover: None,
        },
    );
    // Modal save-confirm shield above everything (PRIORITY=10999, IGNOREMOUSE=0, no handlers)
    vm.scene.create(
        "セーブメモ土台",
        Kind::Box,
        HashMap::from([
            (Prop::LEFT, Value::Int(0)),
            (Prop::TOP, Value::Int(0)),
            (Prop::WIDTH, Value::Int(800)),
            (Prop::HEIGHT, Value::Int(600)),
            (Prop::PRIORITY, Value::Int(10999)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(0)),
        ]),
    );
    // Child OK button of セーブメモ土台
    vm.scene.create(
        "セーブメモOK",
        Kind::Button,
        HashMap::from([
            (Prop::PARENT, Value::Str("セーブメモ土台".into())),
            (Prop::LEFT, Value::Int(300)),
            (Prop::TOP, Value::Int(350)),
            (Prop::WIDTH, Value::Int(80)),
            (Prop::HEIGHT, Value::Int(30)),
            (Prop::PRIORITY, Value::Int(1)),
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::IGNOREMOUSE, Value::Int(0)),
            (Prop::ONLBTNUP, Value::Str("ゲームメイン.lsb".into())),
        ]),
    );

    // 1. Right-clicking outside dialog must NOT close セーブメニュー and must NOT trigger メニュー背景 ONRBTNDOWN!
    vm.queue.clear();
    vm.set_mouse_button(true, true);
    vm.click_at(50.0, 50.0, true);
    assert!(
        vm.scene.get("セーブメニュー").is_some_and(|o| o.visible()),
        "right-click over セーブメモ土台 must NOT scrap suspended セーブメニュー"
    );
    assert!(
        vm.queue.is_empty(),
        "right-click over セーブメモ土台 must NOT tunnel to メニュー背景 ONRBTNDOWN"
    );
    assert_eq!(
        vm.system_var("@RClick"),
        Some(Value::Bool(false)),
        "blocked right-click must clear @RClick"
    );

    // 2. Left-clicking over underlying PrevMenu position (50, 25) must NOT hit 下層メニュー!
    vm.set_mouse_button(false, true);
    vm.click_at(50.0, 25.0, false);
    assert!(
        vm.queue.is_empty(),
        "left-click over セーブメモ土台 must NOT tunnel to underlying PrevMenu"
    );

    // 3. Left-clicking child セーブメモOK button (340, 365) MUST still dispatch!
    vm.set_mouse_button(false, true);
    vm.click_at(340.0, 365.0, false);
    assert!(
        vm.queue
            .iter()
            .any(|ev| ev.obj == "セーブメモOK" && ev.prop == Prop::ONLBTNUP),
        "child button above セーブメモ土台 must still receive clicks"
    );
}

#[test]
fn createcg_resolves_graphic_prefix_fallback_and_delegated_cgcharnew_preserves_raw_hashes() {
    use crate::archive::{GameData, VfArchive, write_vf_archive};

    let vf = write_vf_archive(&[("グラフィック\\UI\\battle\\card.gal", b"GAL_PLACEHOLDER")]).unwrap();
    let archive =
        VfArchive::open_source(std::path::PathBuf::from("mem.dat"), Arc::new(vf), |_| None)
            .unwrap();
    let data = GameData::from_vf(archive);
    assert_eq!(
        super::resolve_system_cg(&data, "UI\\battle\\card.gal").as_deref(),
        Some("グラフィック\\UI\\battle\\card.gal"),
        "resolve_system_cg must fall back to グラフィック\\ prefix when direct resolve misses"
    );
    assert_eq!(
        super::resolve_system_cg(&data, "グラフィック\\UI\\battle\\card.gal").as_deref(),
        Some("グラフィック\\UI\\battle\\card.gal")
    );

    // Delegated CGCHARNEW must keep raw #ddd CP932 escapes untouched for イベント.lsb -> ■関数.lsb!
    let mut vm = fixture_vm();
    vm.scene.create(
        "メッセージボックス",
        Kind::Message,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONNOTIFY, Value::Str("イベント.lsb".into())),
        ]),
    );
    vm.start_play(
        "メッセージボックス",
        vec![Pending::Notify(
            "\x01CGCHARNEW\r\nP_HP\r\nP_HP土台\r\nR\r\nC\r\n1000\r\nL\r\n2\r\n#144#237\r\n1\r\nUI\\gamo12_1.gal\r\n12\r\n17\r\n0123456789+-"
                .into(),
        )],
    );
    vm.update_plays();
    let ev = vm
        .queue
        .iter()
        .find(|e| {
            e.prop == Prop::ONNOTIFY && e.params.first().map(Value::as_str).as_deref() == Some("CGCHARNEW")
        })
        .expect("CGCHARNEW must enqueue ONNOTIFY");
    assert_eq!(
        ev.params.get(8).map(Value::as_str).as_deref(),
        Some("#144#237"),
        "delegated CGCHARNEW must pass raw #ddd argument untouched to ONNOTIFY"
    );
}

#[test]
fn cgcaption_metrics_and_prevmenu_recreation_clear_stale_hidden_items() {
    let mut vm = fixture_vm();

    // 1. CGCaption computes ORIGWIDTH/ORIGHEIGHT from GLYPHWIDTH/GLYPHHEIGHT/TEXT, NOT sprite sheet size!
    vm.scene.create(
        "P_HP",
        Kind::Caption,
        HashMap::from([
            (Prop::SOURCE, Value::Str("グラフィック\\UI\\画像文字\\gamo12_1.gal".into())),
            (Prop::MAPTEXT, Value::Str("0123456789+-".into())),
            (Prop::GLYPHWIDTH, Value::Int(12)),
            (Prop::GLYPHHEIGHT, Value::Int(17)),
            (Prop::LINESPACE, Value::Int(2)),
            (Prop::TEXT, Value::Str("345".into())),
        ]),
    );
    vm.scene.get_mut("P_HP").unwrap().layer_type = crate::scene::LayerType::CgLabel as u8;
    vm.sync_caption_metrics("P_HP");
    assert_eq!(vm.get_prop("P_HP", Prop::WIDTH), Value::Int(36));
    assert_eq!(vm.get_prop("P_HP", Prop::HEIGHT), Value::Int(17));

    // Updating TEXT updates ORIGWIDTH/ORIGHEIGHT immediately.
    vm.apply_set_prop("P_HP", Prop::TEXT, Value::Str("1000\r\n99".into()));
    assert_eq!(vm.get_prop("P_HP", Prop::WIDTH), Value::Int(48));
    assert_eq!(vm.get_prop("P_HP", Prop::HEIGHT), Value::Int(36));

    // 2. Recreating a PrevMenu in place (load_prevmenu without ObjDel) clears stale SetVisible(0) flags!
    vm.scene.create(
        "選択メニュー",
        Kind::Menu,
        HashMap::from([(Prop::VISIBLE, Value::Bool(true))]),
    );
    vm.call_engine(
        Func::SETVISIBLE,
        &[
            Value::Str("選択メニュー".into()),
            Value::Str("魔法_ファストグリーン".into()),
            Value::Int(0),
        ],
        &[],
    );
    assert!(
        !vm.prevmenu_item_visible("選択メニュー", 0, "魔法_ファストグリーン"),
        "item should initially be hidden"
    );
    // Calling load_prevmenu for the same PrevMenu name resets stale per-item flags immediately.
    vm.load_prevmenu("選択メニュー", "nonexistent_placeholder.lpm");
    assert!(
        vm.prevmenu_item_visible("選択メニュー", 0, "魔法_ファストグリーン"),
        "recreating PrevMenu in place must clear stale hidden flags from previous menu phase"
    );
}

#[test]
fn idle_events_fire_for_ui_overlays_during_event_wait_without_message_reentrancy() {
    let mut vm = fixture_vm();
    // Simulate an ONLBTNUP handler (like save screen 0000227A.lsb) parked on WaitUntil.
    vm.state = State::WaitUntil {
        until: f64::INFINITY,
        skippable: false,
    };
    if let Some(frame) = vm.frames.last_mut() {
        frame.saved_state = Some(State::Running);
        frame.event_prop = Some(Prop::ONLBTNUP);
    }
    vm.scene.create(
        "セーブ土台",
        Kind::Image,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONIDLE, Value::Str("0000227A.lsc:00002280".into())),
        ]),
    );
    vm.scene.create(
        "メッセージボックス",
        Kind::Message,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (Prop::ONIDLE, Value::Str("アイドル時.lsb".into())),
        ]),
    );

    vm.queue.clear();
    vm.fire_idle_events();
    assert!(
        vm.queue
            .iter()
            .any(|ev| ev.obj == "セーブ土台" && ev.prop == Prop::ONIDLE),
        "UI overlay ONIDLE (e.g. save-screen marquee scroll) must fire while parent event handler waits"
    );
    assert!(
        !vm.queue
            .iter()
            .any(|ev| ev.obj == "メッセージボックス" && ev.prop == Prop::ONIDLE),
        "underlying Message ONIDLE must NOT fire while a parent event handler is waiting"
    );

    // When an ONIDLE frame is already active, fire_idle_events must not re-enter.
    vm.queue.clear();
    if let Some(frame) = vm.frames.last_mut() {
        frame.event_prop = Some(Prop::ONIDLE);
    }
    vm.fire_idle_events();
    assert!(
        vm.queue.is_empty(),
        "fire_idle_events must not re-enter while an ONIDLE frame is already on the stack"
    );
}

#[test]
fn idle_events_fire_and_run_during_zero_time_cond_wait_respecting_stop_event_and_reentrancy() {
    let make_script = |stop_event: i32| {
        Arc::new(Lsb {
            name: "ゲームメイン.lsb".into(),
            version: 117,
            flags: 0,
            command_params: vec![],
            commands: vec![
                // pc 0: Wait(Calc: hold, Time: 0, StopEvent: stop_event)
                Command {
                    kind: CmdType::Wait as u8,
                    indent: 0,
                    mute: false,
                    not_update: false,
                    line_no: 1,
                    fields: vec![
                        ("Calc", crate::lsb::Field::Expr(var_expr("hold"))),
                        ("Time", crate::lsb::Field::Expr(int_expr(0))),
                        ("StopEvent", crate::lsb::Field::Expr(int_expr(stop_event))),
                    ],
                },
                // pc 1: done = 1
                Command {
                    kind: CmdType::Calc as u8,
                    indent: 0,
                    mute: false,
                    not_update: false,
                    line_no: 2,
                    fields: vec![(
                        "Calc",
                        crate::lsb::Field::Expr(LiveParser {
                            entries: vec![crate::lsb::OpeData {
                                op: crate::lsb::op::TO,
                                name: "done".into(),
                                func: None,
                                operands: vec![Param::Int(1)],
                            }],
                        }),
                    )],
                },
                // pc 2: Exit
                Command {
                    kind: CmdType::Exit as u8,
                    indent: 0,
                    mute: false,
                    not_update: false,
                    line_no: 3,
                    fields: vec![("Calc", crate::lsb::Field::Expr(int_expr(1)))],
                },
                // pc 3: Label "IDLE_TICK"
                Command {
                    kind: CmdType::Label as u8,
                    indent: 0,
                    mute: false,
                    not_update: false,
                    line_no: 4,
                    fields: vec![("Name", crate::lsb::Field::Str("IDLE_TICK".into()))],
                },
                // pc 4: idle_ticks = idle_ticks + 1
                Command {
                    kind: CmdType::Calc as u8,
                    indent: 0,
                    mute: false,
                    not_update: false,
                    line_no: 5,
                    fields: vec![(
                        "Calc",
                        crate::lsb::Field::Expr(LiveParser {
                            entries: vec![
                                crate::lsb::OpeData {
                                    op: crate::lsb::op::PLUS,
                                    name: "____0".into(),
                                    func: None,
                                    operands: vec![Param::Var("idle_ticks".into()), Param::Int(1)],
                                },
                                crate::lsb::OpeData {
                                    op: crate::lsb::op::TO,
                                    name: "idle_ticks".into(),
                                    func: None,
                                    operands: vec![Param::Var("____0".into())],
                                },
                            ],
                        }),
                    )],
                },
                // pc 5: Exit
                Command {
                    kind: CmdType::Exit as u8,
                    indent: 0,
                    mute: false,
                    not_update: false,
                    line_no: 6,
                    fields: vec![("Calc", crate::lsb::Field::Expr(int_expr(1)))],
                },
                // pc 6: Label "MSG_IDLE"
                Command {
                    kind: CmdType::Label as u8,
                    indent: 0,
                    mute: false,
                    not_update: false,
                    line_no: 7,
                    fields: vec![("Name", crate::lsb::Field::Str("MSG_IDLE".into()))],
                },
                // pc 7: msg_ticks = msg_ticks + 1
                Command {
                    kind: CmdType::Calc as u8,
                    indent: 0,
                    mute: false,
                    not_update: false,
                    line_no: 8,
                    fields: vec![(
                        "Calc",
                        crate::lsb::Field::Expr(LiveParser {
                            entries: vec![
                                crate::lsb::OpeData {
                                    op: crate::lsb::op::PLUS,
                                    name: "____0".into(),
                                    func: None,
                                    operands: vec![Param::Var("msg_ticks".into()), Param::Int(1)],
                                },
                                crate::lsb::OpeData {
                                    op: crate::lsb::op::TO,
                                    name: "msg_ticks".into(),
                                    func: None,
                                    operands: vec![Param::Var("____0".into())],
                                },
                            ],
                        }),
                    )],
                },
                // pc 8: Exit
                Command {
                    kind: CmdType::Exit as u8,
                    indent: 0,
                    mute: false,
                    not_update: false,
                    line_no: 9,
                    fields: vec![("Calc", crate::lsb::Field::Expr(int_expr(1)))],
                },
            ],
        })
    };

    // 1) Parent ONLBTNUP frame parked on Wait(Calc: hold, Time: 0, StopEvent: 0) in State::Running.
    let mut vm = fixture_vm();
    vm.assign("hold", Value::Int(1));
    vm.assign("idle_ticks", Value::Int(0));
    vm.assign("msg_ticks", Value::Int(0));
    let allow_script = make_script(0);
    vm.frames.push(Frame {
        script: allow_script.clone(),
        pc: 0,
        locals: HashMap::new(),
        result_var: String::new(),
        params: vec![],
        saved_state: Some(State::Running),
        sender: Some("セーブボタン".into()),
        event_prop: Some(Prop::ONLBTNUP),
        auto_scrap_sender: false,
        stale_pause_notify: false,
    });
    vm.scene.create(
        "セーブ土台",
        Kind::Image,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (
                Prop::ONIDLE,
                Value::Str("ゲームメイン.lsb:IDLE_TICK".into()),
            ),
        ]),
    );
    vm.scene.create(
        "メッセージボックス",
        Kind::Message,
        HashMap::from([
            (Prop::VISIBLE, Value::Bool(true)),
            (
                Prop::ONIDLE,
                Value::Str("ゲームメイン.lsb:MSG_IDLE".into()),
            ),
        ]),
    );

    vm.update(16.0, 256);
    assert_eq!(
        vm.var("idle_ticks"),
        Some(&Value::Int(1)),
        "visible UI ONIDLE must fire and execute while parent event handler waits on Time=0 StopEvent=0 condition Wait"
    );
    assert_eq!(
        vm.var("msg_ticks"),
        Some(&Value::Int(0)),
        "Message ONIDLE must NOT fire while parent event handler is waiting"
    );
    assert_eq!(
        vm.frames.last().map(|f| f.pc),
        Some(0),
        "parent ONLBTNUP frame must remain parked at Wait while condition holds"
    );
    assert!(vm.var("done").is_none());

    vm.update(32.0, 256);
    assert_eq!(
        vm.var("idle_ticks"),
        Some(&Value::Int(2)),
        "UI ONIDLE must continue firing on subsequent ticks while condition Wait stays active"
    );

    // 2) StopEvent != 0 must block ONIDLE while parked on the condition Wait.
    let stop_script = make_script(1);
    vm.frames.last_mut().unwrap().script = stop_script;
    vm.frames.last_mut().unwrap().pc = 0;
    vm.queue.clear();
    vm.update(48.0, 256);
    assert_eq!(
        vm.var("idle_ticks"),
        Some(&Value::Int(2)),
        "ONIDLE must NOT fire when condition Wait has StopEvent != 0"
    );
    assert!(
        vm.queue.is_empty(),
        "no ONIDLE should be enqueued when StopEvent != 0"
    );

    // 3) Re-entrancy guard: when an ONIDLE frame itself is parked on Wait(Time: 0, StopEvent: 0),
    // neither fire_idle_events nor dispatch_events may re-enter ONIDLE.
    vm.frames.last_mut().unwrap().script = allow_script;
    vm.frames.last_mut().unwrap().pc = 0;
    vm.frames.last_mut().unwrap().event_prop = Some(Prop::ONIDLE);
    vm.fire("セーブ土台", Prop::ONIDLE, vec![]);
    vm.update(64.0, 256);
    assert_eq!(
        vm.var("idle_ticks"),
        Some(&Value::Int(2)),
        "ONIDLE must NOT re-enter even when an active ONIDLE frame is parked on Wait(Time: 0, StopEvent: 0)"
    );

    // 4) Deleting an object purges its stale queued ONIDLE so it cannot run post-delete.
    vm.scrap_component("セーブ土台");
    assert!(
        !vm.queue
            .iter()
            .any(|ev| ev.obj == "セーブ土台" && ev.prop == Prop::ONIDLE),
        "deleting a component must remove its queued ONIDLE"
    );

    // 5) Clearing the condition releases the parent Wait cleanly.
    vm.frames.last_mut().unwrap().event_prop = Some(Prop::ONLBTNUP);
    vm.assign("hold", Value::Int(0));
    vm.update(80.0, 256);
    assert_eq!(
        vm.var("done"),
        Some(&Value::Int(1)),
        "parent event handler must resume once condition Wait turns false"
    );
}
