use super::{State, Vm};
use crate::lsb::Command;
use crate::lsb::expr::Value;
use crate::lsb::names::Prop;
use crate::scene::Kind;
use std::collections::HashMap;

pub(crate) fn parse_menu_choices(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().map(Value::as_str).collect(),
        other => other
            .as_str()
            .split('\n')
            .map(|line| line.trim_end_matches('\r').to_string())
            .filter(|line| !line.is_empty())
            .collect(),
    }
}

#[cfg(test)]
pub(crate) fn translate_menu_choices(
    source: &[String],
    translations: &HashMap<String, String>,
) -> Vec<String> {
    translate_menu_choices_with_hook(source, translations, None)
}

pub(crate) fn translate_menu_choices_with_hook(
    source: &[String],
    translations: &HashMap<String, String>,
    text_hook: Option<&crate::text_hook::TextHook>,
) -> Vec<String> {
    source
        .iter()
        .map(|choice| {
            translations
                .get(&crate::text_export::menu_item_id(choice))
                .cloned()
                .or_else(|| text_hook.and_then(|h| h.resolve_text(choice)))
                .unwrap_or_else(|| choice.clone())
        })
        .collect()
}

impl Vm {
    /// MenuClose: cierra el menú modal y dispara ONCLOSING/ONCLOSED.
    pub(crate) fn step_menu_close(&mut self, c: &Command) -> String {
        let target = self.eval(c.expr("Target")).as_str();
        let detail = format!("target={target:?}");
        if matches!(&self.state, State::Menu { name, .. } if name == &target) {
            self.state = State::Running;
        }
        self.modal_menus
            .retain(|state| !matches!(state, State::Menu { name, .. } if name == &target));
        for frame in &mut self.frames {
            if matches!(&frame.saved_state, Some(State::Menu { name, .. }) if name == &target) {
                frame.saved_state = Some(State::Running);
            }
        }
        if !target.is_empty() {
            self.scene.set(&target, Prop::REVERSE, Value::Bool(true));
            self.scene.set(&target, Prop::VISIBLE, Value::Bool(false));
            if !self.fire(&target, Prop::ONCLOSING, vec![]) {
                let auto_scrap = self.component_auto_scrap(&target);
                if self.fire(&target, Prop::ONCLOSED, vec![]) {
                    if auto_scrap && let Some(ev) = self.queue.back_mut() {
                        ev.auto_scrap_sender = true;
                    }
                } else if auto_scrap {
                    self.scrap_component(&target);
                }
            }
        }
        self.reapply_modal_menu();
        detail
    }

    /// Synchronizes an open modal `Kind::Menu` (`State::Menu` in `state`, `modal_menus`,
    /// and any handler `saved_state`) and its auto-measured dimensions after `SetProp`
    /// mutates `PR_TEXT` or typography/layout properties.
    pub(crate) fn sync_menu_from_props(&mut self, name: &str) {
        let Some((props, auto_width, auto_height)) = self.scene.get(name).and_then(|o| {
            (o.kind == Kind::Menu)
                .then(|| (o.props.clone(), o.menu_auto_width, o.menu_auto_height))
        }) else {
            return;
        };
        let values = match props.get(&Prop::TEXT) {
            Some(v) => parse_menu_choices(v),
            None => return,
        };
        let choices = translate_menu_choices_with_hook(
            &values,
            &self.translations,
            self.text_hook.as_deref(),
        );

        let update_state = |state: &mut State| {
            if let State::Menu {
                name: m_name,
                choices: m_choices,
                values: m_values,
                ..
            } = state
                && m_name == name
            {
                m_choices.clone_from(&choices);
                m_values.clone_from(&values);
            }
        };
        update_state(&mut self.state);
        for modal in &mut self.modal_menus {
            update_state(modal);
        }
        for frame in &mut self.frames {
            if let Some(saved) = frame.saved_state.as_mut() {
                update_state(saved);
            }
        }

        let visible_rows = crate::scene::menu_visible_range(
            choices.len(),
            props.get(&Prop::ROWCOUNT).map(Value::as_int).unwrap_or(0),
            props.get(&Prop::TOPINDEX).map(Value::as_int).unwrap_or(0),
        )
        .len();
        if auto_width
            && let Some(width) = self.menu_intrinsic_width(&props, &choices, visible_rows)
        {
            let width = width.ceil() as i64;
            self.scene.set(name, Prop::WIDTH, Value::Int(width));
            self.scene.set(name, Prop::ORIGWIDTH, Value::Int(width));
        }
        if auto_height {
            let font_height = props
                .get(&Prop::FONTHEIGHT)
                .map(Value::as_f64)
                .unwrap_or(24.0);
            let line_space = props
                .get(&Prop::LINESPACE)
                .map(Value::as_f64)
                .unwrap_or(0.0);
            let margin_y = props.get(&Prop::MARGINY).map(Value::as_int).unwrap_or(0);
            let border_v = self.menu_border_vertical_inset(&props);
            let (_, menu_height) = crate::scene::native_menu_size(
                visible_rows,
                self.opts.screen.0,
                font_height,
                line_space,
                margin_y,
                border_v,
            );
            self.scene.set(name, Prop::HEIGHT, Value::Int(menu_height));
            self.scene
                .set(name, Prop::ORIGHEIGHT, Value::Int(menu_height));
        }
    }

    /// Menu: crea el menú, traduce etiquetas visibles y entra en estado modal.
    ///
    /// Opciones: `PR_TEXT` (p. ej. `@ParamStr[0]` del novel system); si vacío,
    /// array `_tmp`. Al elegir, `choose` asigna a `選択値` y dispara ONSELECT con
    /// `[texto, índice]` (el handler `選択.lsb` vuelve a escribir `選択値`/`選択番号`).
    pub(crate) fn step_menu(&mut self, c: &Command) -> String {
        let mut props = self.props_of(c);
        let name = props
            .get(&Prop::NAME)
            .map(|v| v.as_str())
            .unwrap_or_default();
        let mut choices: Vec<String> = props
            .get(&Prop::TEXT)
            .map(parse_menu_choices)
            .unwrap_or_default();
        if choices.is_empty()
            && let Some(Value::Array(a)) = self.lookup("_tmp")
        {
            choices = a
                .iter()
                .map(|x| x.as_str())
                .filter(|s| !s.trim().is_empty())
                .collect();
        }
        let values = choices.clone();
        choices = translate_menu_choices_with_hook(
            &choices,
            &self.translations,
            self.text_hook.as_deref(),
        );
        let translated_count = choices
            .iter()
            .zip(&values)
            .filter(|(display, raw)| display != raw)
            .count();
        log::debug!(
            "Menu {name:?}: translated {translated_count}/{} visible option labels",
            choices.len()
        );
        let detail = format!("name={name:?} choices={}", choices.len());
        self.prevmenus.remove(&name);
        let auto_width = !props
            .get(&Prop::WIDTH)
            .is_some_and(|width| width.as_int() > 0);
        let auto_height = !props
            .get(&Prop::HEIGHT)
            .is_some_and(|height| height.as_int() > 0);
        let font_height = props
            .get(&Prop::FONTHEIGHT)
            .map(Value::as_f64)
            .unwrap_or(24.0);
        let line_space = props
            .get(&Prop::LINESPACE)
            .map(Value::as_f64)
            .unwrap_or(0.0);
        let margin_y = props.get(&Prop::MARGINY).map(Value::as_int).unwrap_or(0);
        let visible_rows = crate::scene::menu_visible_range(
            choices.len(),
            props.get(&Prop::ROWCOUNT).map(Value::as_int).unwrap_or(0),
            props.get(&Prop::TOPINDEX).map(Value::as_int).unwrap_or(0),
        )
        .len();
        self.set_menu_intrinsic_width(&mut props, &choices, visible_rows);
        let border_v = self.menu_border_vertical_inset(&props);
        let (_, menu_height) = crate::scene::native_menu_size(
            visible_rows,
            self.opts.screen.0,
            font_height,
            line_space,
            margin_y,
            border_v,
        );
        props.entry(Prop::HEIGHT).or_insert(Value::Int(menu_height));
        props
            .entry(Prop::ORIGHEIGHT)
            .or_insert(Value::Int(menu_height));
        self.scene.create(&name, Kind::Menu, props);
        if let Some(menu) = self.scene.get_mut(&name) {
            menu.menu_auto_width = auto_width;
            menu.menu_auto_height = auto_height;
        }
        self.fire(&name, Prop::ONOPENING, vec![]);
        // El script sigue: SetCheck, el título y el Flip van después del Menu.
        // El menú queda modal (el clic entra por choose) sin congelar la VM.
        if !choices.is_empty() {
            self.push_modal_menu(State::Menu {
                name,
                choices,
                values,
                var: "選択値".into(),
            });
        }
        detail
    }
}
