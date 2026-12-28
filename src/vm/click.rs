use super::*;

struct HitSpot {
    name: String,
    kind: Kind,
    mouse: i64,
    ignores: bool,
    handler: bool,
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Image => "Image",
        Kind::Message => "Message",
        Kind::Box => "Box",
        Kind::Tile => "Tile",
        Kind::Button => "Button",
        Kind::Slider => "Slider",
        Kind::Edit => "Edit",
        Kind::Caption => "Caption",
        Kind::Menu => "Menu",
        Kind::Movie => "Movie",
        Kind::Other(_) => "Other",
    }
}

/// Primer botón bajo el punto que no es `except`.
fn buried_button(spots: &[HitSpot], except: &str) -> String {
    let Some(spot) = spots
        .iter()
        .find(|spot| spot.kind == Kind::Button && spot.name != except)
    else {
        return String::new();
    };
    let mut note = format!("under={}/Button", spot.name);
    if spot.ignores {
        note.push_str(&format!(" mouse={}", spot.mouse));
    } else if !spot.handler {
        note.push_str(" no-handler");
    }
    note
}

fn pointer_box(vm: &Vm, object: &crate::scene::Obj) -> (f64, f64) {
    let intrinsic = match object.kind {
        Kind::Image | Kind::Button | Kind::Tile => {
            let src = object.str(Prop::SOURCE);
            slider::source_pixel_size(&vm.assets, &src)
                .or_else(|| vm.savescreen_layout(&src))
                .or_else(|| vm.vfs_image(&src).map(|img| (img.w, img.h)))
        }
        Kind::Caption => {
            let w = vm.get_prop(&object.name, Prop::WIDTH).as_int().max(0) as u32;
            let h = vm.get_prop(&object.name, Prop::HEIGHT).as_int().max(0) as u32;
            (w > 0 && h > 0).then_some((w, h))
        }
        _ => None,
    };
    crate::scene::pointer_box(
        object.int(Prop::WIDTH, 0),
        object.int(Prop::HEIGHT, 0),
        intrinsic,
    )
}

impl Vm {
    /// Movimiento del ratón: hover de PrevMenu (ONMAPIN/ONMAPOUT con @ParamStr = [nombre, índice]).
    pub fn mouse_move(&mut self, x: f64, y: f64) {
        self.mouse = (x, y);
        let hit = self.prevmenu_hit(x, y);
        let names: Vec<String> = self.prevmenus.keys().cloned().collect();
        for n in names {
            let now = hit.as_ref().filter(|h| h.0 == n).map(|h| h.1);
            let before = self.prevmenus[&n].hover;
            if now == before {
                continue;
            }
            self.prevmenus.get_mut(&n).unwrap().hover = now;
            let bname = |vm: &Self, i: usize| {
                vm.prevmenus[&n]
                    .buttons
                    .get(i)
                    .map(|b| b.name.clone())
                    .unwrap_or_default()
            };
            if let Some(i) = before {
                let p = vec![Value::Str(bname(self, i)), Value::Int(i as i64)];
                self.fire(&n, Prop::ONMAPOUT, p);
            }
            if let Some(i) = now {
                log::debug!("PrevMenu {n}: hover button {i}");
                let p = vec![Value::Str(bname(self, i)), Value::Int(i as i64)];
                self.fire(&n, Prop::ONMAPIN, p);
            }
        }
        let hovered = self
            .scene
            .draw_order()
            .into_iter()
            .rev()
            .find(|object| {
                let listens = matches!(object.kind, Kind::Button | Kind::Slider)
                    || object
                        .get(Prop::ONMOUSEIN)
                        .is_some_and(|v| !v.as_str().trim().is_empty())
                    || object
                        .get(Prop::HOVERSOURCE)
                        .is_some_and(|v| !v.as_str().trim().is_empty())
                    || self.image_maps.contains_key(&object.name);
                if !listens
                    || object.ignores_mouse(crate::scene::MouseHit::Hover)
                    || !self.scene.effective_visible(object)
                {
                    return false;
                }
                let (left, top, width, height) = if object.kind == Kind::Slider {
                    self.slider_bounds(object)
                } else {
                    let (width, height) = pointer_box(self, object);
                    self.scene.placed_rect(object, width, height)
                };
                if !(width > 0.0
                    && height > 0.0
                    && x >= left
                    && y >= top
                    && x < left + width
                    && y < top + height)
                {
                    return false;
                }
                if let Some(map) = self.image_maps.get(&object.name) {
                    let (base_w, base_h) = pointer_box(self, object);
                    if map.fits_in_local_bounds(base_w, base_h) {
                        let (zx, zy) = object.zoom_xy();
                        let lx = (x - left) / zx.max(1e-6);
                        let ly = (y - top) / zy.max(1e-6);
                        return map.hit_test(lx, ly).is_some();
                    }
                }
                true
            })
            .map(|object| object.name.clone());
        if hovered != self.hovered_object {
            if let Some(old) = self.hovered_object.take() {
                self.fire(&old, Prop::ONMOUSEOUT, vec![]);
            }
            if let Some(new) = &hovered {
                self.fire(new, Prop::ONMOUSEIN, vec![]);
            }
            self.hovered_object = hovered;
        }
        // Update `.imp` hotspot area hover (ONMAPIN / ONMAPOUT) for MapImgNew objects.
        let map_names: Vec<String> = self.image_maps.keys().cloned().collect();
        for name in map_names {
            let now_area = self.image_map_hit_area(&name, x, y);
            let prev_idx = self.image_map_hover.get(&name).copied();
            let now_idx = now_area.as_ref().map(|(idx, _)| *idx);
            if now_idx == prev_idx {
                continue;
            }
            if let Some(old_idx) = prev_idx {
                self.image_map_hover.remove(&name);
                let old_name = self
                    .image_maps
                    .get(&name)
                    .and_then(|m| m.areas.get(old_idx))
                    .map(|a| a.name.clone())
                    .unwrap_or_default();
                self.fire(
                    &name,
                    Prop::ONMAPOUT,
                    vec![Value::Str(old_name), Value::Int(old_idx as i64)],
                );
            }
            if let Some((idx, area_name)) = now_area {
                self.image_map_hover.insert(name.clone(), idx);
                self.fire(
                    &name,
                    Prop::ONMAPIN,
                    vec![Value::Str(area_name), Value::Int(idx as i64)],
                );
            }
        }
        if let Some(name) = self.slider_drag.clone() {
            self.set_slider_from_pointer(&name, x, y);
        }
    }

    /// Returns `(area_index, area_name)` when `(x, y)` hits an `.imp` region on `name`.
    pub(crate) fn image_map_hit_area(&self, name: &str, x: f64, y: f64) -> Option<(usize, String)> {
        let map = self.image_maps.get(name)?;
        let object = self.scene.get(name)?;
        if object.ignores_mouse(crate::scene::MouseHit::Hover)
            || !self.scene.effective_visible(object)
        {
            return None;
        }
        let (base_w, base_h) = pointer_box(self, object);
        let (left, top, width, height) = self.scene.placed_rect(object, base_w, base_h);
        if !(width > 0.0
            && height > 0.0
            && x >= left
            && y >= top
            && x < left + width
            && y < top + height)
        {
            return None;
        }
        let (zx, zy) = object.zoom_xy();
        let lx = (x - left) / zx.max(1e-6);
        let ly = (y - top) / zy.max(1e-6);
        if let Some((idx, area_name)) = map.hit_test(lx, ly) {
            return Some((idx, area_name.to_string()));
        }
        if !map.fits_in_local_bounds(base_w, base_h) {
            // Template/canvas-coordinate `.imp` (e.g. Shigetsu scenario map): try parent-relative
            // coords first, then fall back to single-area hotspot when pointer is inside the rect.
            let parent_name = object.str(Prop::PARENT);
            if let Some(parent) = self.scene.get(&parent_name) {
                let (px, py) = self.scene.abs_pos(parent);
                if let Some((idx, area_name)) = map.hit_test(x - px, y - py) {
                    return Some((idx, area_name.to_string()));
                }
            }
            if map.areas.len() == 1 {
                return Some((0, map.areas[0].name.clone()));
            }
        }
        None
    }

    /// Dispatches `Prop::ONWHEELUP` / `Prop::ONWHEELDOWN` on the topmost visible
    /// hit object under `(x, y)` (falling back to `ROOT`), honoring `IGNOREMOUSE`.
    pub fn wheel_at(&mut self, x: f64, y: f64, up: bool, down: bool) {
        if self.modal_menu_interactive() {
            return;
        }
        let mut props = Vec::new();
        if up {
            props.push(Prop::ONWHEELUP);
        }
        if down {
            props.push(Prop::ONWHEELDOWN);
        }
        for prop in props {
            let target = self
                .scene
                .draw_order()
                .into_iter()
                .rev()
                .find(|object| {
                    let has_handler = object
                        .get(prop)
                        .is_some_and(|v| !v.as_str().trim().is_empty());
                    if !has_handler
                        || object.ignores_mouse(crate::scene::MouseHit::Hover)
                        || !self.scene.effective_visible(object)
                    {
                        return false;
                    }
                    let (left, top, width, height) = if object.kind == Kind::Slider {
                        self.slider_bounds(object)
                    } else {
                        let (width, height) = pointer_box(self, object);
                        self.scene.placed_rect(object, width, height)
                    };
                    width > 0.0
                        && height > 0.0
                        && x >= left
                        && y >= top
                        && x < left + width
                        && y < top + height
                })
                .map(|object| object.name.clone());
            if let Some(name) = target {
                self.fire(&name, prop, vec![]);
            } else {
                self.fire(ROOT, prop, vec![]);
            }
        }
    }

    /// Script de escena: el marco más cercano que no es el bucle del cuadro de mensaje.
    fn click_scene(&self) -> &str {
        self.frames
            .iter()
            .rev()
            .find(|frame| !frame.script.name.contains("メッセージボックス"))
            .or_else(|| self.frames.last())
            .map(|frame| frame.script.name.as_str())
            .unwrap_or("<none>")
    }

    /// Qué haría `click()` con el texto o la espera, sin ejecutarlo.
    fn click_advance(&self) -> &'static str {
        if self.scene.live().any(|object| {
            self.message_box_accepts_click(object)
                && object
                    .play
                    .as_ref()
                    .is_some_and(|play| play.pos < play.cur.len())
        }) {
            return "reveal";
        }
        if self.scene.live().any(|object| {
            self.message_box_accepts_click(object)
                && object.play.as_ref().is_some_and(|play| play.waiting_click)
        }) {
            return "page";
        }
        if self.scene.live().any(|object| {
            self.message_box_accepts_click(object)
                && object.play.as_ref().is_some_and(|play| {
                    play.click_skips_wait && (play.wait_for.is_some() || play.next > self.now)
                })
        }) {
            return "skip-wait";
        }
        if !self.one_shot_cinemas().is_empty() {
            return "cinema";
        }
        if matches!(
            self.state,
            State::WaitUntil {
                skippable: true,
                ..
            }
        ) {
            return "skip-wait";
        }
        "none"
    }

    /// True when a visible message box is waiting on a page/pause cursor and its
    /// `ONIDLE` (`アイドル時.lsb`) will natively consume `@LClick` or `@KeyClick[13]` to advance.
    pub(crate) fn idle_handles_key_page_click(&self) -> bool {
        if self.click_advance() != "page" {
            return false;
        }
        if self.scene.get("メッセージカーソル").is_none() {
            return false;
        }
        self.scene.draw_order().into_iter().any(|object| {
            object.kind == Kind::Message
                && self.message_box_accepts_click(object)
                && object.play.as_ref().is_some_and(|play| play.waiting_click)
                && object
                    .get(Prop::ONIDLE)
                    .is_some_and(|value| !value.as_str().trim().is_empty())
        })
    }

    fn idle_handles_page_click(&self) -> bool {
        self.mouse_left_click && self.idle_handles_key_page_click()
    }

    /// Comando del script de escena (no el bucle del cuadro de mensaje) y si el menú de elección existe.
    fn stuck_choice(&self) -> String {
        let frame = self
            .frames
            .iter()
            .rev()
            .find(|frame| !frame.script.name.contains("メッセージボックス"))
            .or_else(|| self.frames.last());
        let cmd = match frame {
            Some(frame) => match frame.script.commands.get(frame.pc) {
                Some(command) => format!(
                    "cmd={} L{} {} #{}",
                    frame.script.name,
                    command.line_no,
                    command.name(),
                    frame.pc
                ),
                None => format!("cmd={} #{}", frame.script.name, frame.pc),
            },
            None => "cmd=<none>".to_string(),
        };
        let menu = if self.scene.get("選択メニュー").is_some() {
            "yes"
        } else {
            "no"
        };
        let top = match self.frames.last() {
            Some(frame) => match frame.script.commands.get(frame.pc) {
                Some(command) => format!(
                    "{} L{} {} #{}",
                    frame.script.name,
                    command.line_no,
                    command.name(),
                    frame.pc
                ),
                None => format!("{} #{}", frame.script.name, frame.pc),
            },
            None => "<none>".to_string(),
        };
        let flag = self
            .lookup("__メッセージ終了")
            .map(|value| format!("{value:?}"))
            .unwrap_or_else(|| "<unset>".to_string());
        format!(
            "{cmd} 選択メニュー={menu} top={top} state={:?} flag={flag} depth={}",
            self.state,
            self.frames.len()
        )
    }

    fn object_kind_name(&self, name: &str) -> &'static str {
        self.scene
            .get(name)
            .map(|object| kind_name(object.kind))
            .unwrap_or("-")
    }

    fn objects_under_pointer(
        &self,
        x: f64,
        y: f64,
        hit: crate::scene::MouseHit,
        props: &[u8],
    ) -> Vec<HitSpot> {
        self.scene
            .draw_order()
            .into_iter()
            .rev()
            .filter_map(|object| {
                if !self.scene.effective_visible(object) {
                    return None;
                }
                let (width, height) = pointer_box(self, object);
                let (left, top, width, height) = self.scene.placed_rect(object, width, height);
                if !(width > 0.0
                    && height > 0.0
                    && x >= left
                    && y >= top
                    && x < left + width
                    && y < top + height)
                {
                    return None;
                }
                let handler = props.iter().any(|prop| {
                    object
                        .get(*prop)
                        .is_some_and(|value| !value.as_str().trim().is_empty())
                });
                Some(HitSpot {
                    name: object.name.clone(),
                    kind: object.kind,
                    mouse: object.int(Prop::IGNOREMOUSE, 0),
                    ignores: object.ignores_mouse(hit),
                    handler,
                })
            })
            .collect()
    }

    pub(super) fn log_click(
        &self,
        x: f64,
        y: f64,
        right: bool,
        object: &str,
        kind: &str,
        result: &str,
        delivers_click: bool,
        extra: &str,
    ) {
        let effect = self.click_advance();
        let advance = if delivers_click {
            format!(" advance={effect}")
        } else if effect == "none" {
            String::new()
        } else {
            format!(" advance=held:{effect}")
        };
        let side = if right { " right" } else { "" };
        let extra = if extra.is_empty() {
            String::new()
        } else {
            format!(" {extra}")
        };
        let stall = if delivers_click && effect == "none" {
            format!(" {}", self.stuck_choice())
        } else {
            String::new()
        };
        log::info!(
            "click ({x:.0},{y:.0}){side} scene={} object={object} kind={kind} result={result}{advance}{extra}{stall}",
            self.click_scene()
        );
    }

    fn log_unhandled_click(&self, x: f64, y: f64, right: bool, spots: &[HitSpot]) {
        let delivers = !right;
        let Some(top) = spots.first() else {
            let result = if delivers && self.click_advance() != "none" {
                "advance"
            } else {
                "noop"
            };
            self.log_click(x, y, right, "(none)", "-", result, delivers, "");
            return;
        };
        let result = if top.ignores { "ignored" } else { "no-handler" };
        let mut extra = Vec::new();
        if top.ignores {
            extra.push(format!("mouse={}", top.mouse));
        }
        let buried = buried_button(spots, &top.name);
        if !buried.is_empty() {
            extra.push(buried);
        }
        self.log_click(
            x,
            y,
            right,
            &top.name,
            kind_name(top.kind),
            result,
            delivers,
            &extra.join(" "),
        );
    }

    fn root_ancestor(&self, name: &str) -> String {
        let mut current = name.to_string();
        for _ in 0..64 {
            let Some(parent) = self
                .scene
                .get(&current)
                .map(|object| object.str(Prop::PARENT))
            else {
                break;
            };
            if parent.is_empty() || self.scene.get(&parent).is_none() {
                break;
            }
            current = parent;
        }
        current
    }

    fn object_has_mouse_handler(object: &crate::scene::Obj) -> bool {
        const MOUSE_HANDLER_PROPS: [u8; 6] = [
            Prop::ONLBTNUP,
            Prop::ONLBTNDOWN,
            Prop::ONRBTNUP,
            Prop::ONRBTNDOWN,
            Prop::ONSELECT,
            Prop::ONNOTIFY,
        ];
        MOUSE_HANDLER_PROPS.iter().any(|prop| {
            object
                .get(*prop)
                .is_some_and(|value| !value.as_str().trim().is_empty())
        })
    }

    fn is_modal_menu_subtree(&self, name: &str) -> bool {
        let root = self.root_ancestor(name);
        let active_match = matches!(&self.state, State::Menu { name: menu, .. }
            if self.scene.get(menu).is_some() && self.root_ancestor(menu) == root);
        active_match
            || self.modal_menus.iter().any(|state| {
                matches!(state, State::Menu { name: menu, .. }
                    if self.scene.get(menu).is_some() && self.root_ancestor(menu) == root)
            })
    }

    /// Returns the z-index in `order` of the topmost visible mouse-opaque `Kind::Box` modal
    /// shield covering `(x, y)` (e.g. `メニュー背景`, `セーブメモ土台`, `ダイアログ土台`).
    /// Objects drawn strictly beneath this shield must not receive clicks or right-clicks.
    fn modal_shield_z_at(
        &self,
        order: &[String],
        x: f64,
        y: f64,
        hit: crate::scene::MouseHit,
    ) -> Option<usize> {
        order.iter().enumerate().rev().find_map(|(z, name)| {
            let object = self.scene.get(name)?;
            if object.kind != Kind::Box
                || object.ignores_mouse(hit)
                || !self.scene.effective_visible(object)
            {
                return None;
            }
            let (width, height) = pointer_box(self, object);
            let (ox, oy, w, h) = self.scene.placed_rect(object, width, height);
            (w > 0.0 && h > 0.0 && x >= ox && y >= oy && x < ox + w && y < oy + h).then_some(z)
        })
    }

    fn overlay_blocks_message_click(&self, spots: &[HitSpot]) -> bool {
        let order: Vec<&str> = self
            .scene
            .draw_order()
            .into_iter()
            .map(|o| o.name.as_str())
            .collect();
        let waiting: Vec<(&crate::scene::Obj, usize, String)> = self
            .scene
            .live()
            .filter(|object| {
                object.kind == Kind::Message
                    && self.message_box_accepts_click(object)
                    && object
                        .play
                        .as_ref()
                        .is_some_and(|p| p.waiting_click || p.pos < p.cur.len())
            })
            .filter_map(|object| {
                let msg_z = order.iter().position(|&n| n == object.name)?;
                Some((object, msg_z, self.root_ancestor(&object.name)))
            })
            .collect();
        if waiting.is_empty() {
            return false;
        }
        // Only interactive overlays (mouse handlers, modal menu subtrees, or Box/Menu/Button/
        // Edit/Slider modal shields) block left-clicking through to advance a waiting Message box.
        // Plain decorative Kind::Image splashes/CGs without click handlers do NOT block advance.
        for spot in spots {
            if spot.ignores {
                continue;
            }
            let Some(object) = self.scene.get(&spot.name) else {
                continue;
            };
            if object.kind == Kind::Message {
                continue;
            }
            let is_blocking_overlay = Self::object_has_mouse_handler(object)
                || matches!(
                    object.kind,
                    Kind::Box | Kind::Menu | Kind::Button | Kind::Edit | Kind::Slider
                )
                || self.is_modal_menu_subtree(&object.name);
            if !is_blocking_overlay {
                continue;
            }
            let Some(spot_z) = order.iter().position(|&n| n == spot.name) else {
                continue;
            };
            let spot_root = self.root_ancestor(&spot.name);
            if waiting
                .iter()
                .all(|(_, msg_z, msg_root)| spot_z > *msg_z && spot_root != *msg_root)
            {
                return true;
            }
        }
        false
    }

    fn close_rclick_menu(&mut self, name: &str, x: f64, y: f64, kind: &str) {
        self.modal_menus
            .retain(|state| !matches!(state, State::Menu { name: existing, .. } if existing == name));
        for frame in &mut self.frames {
            if matches!(&frame.saved_state, Some(State::Menu { name: existing, .. }) if existing == name)
            {
                frame.saved_state = Some(State::Running);
            }
        }
        self.scene.set(name, Prop::REVERSE, Value::Bool(true));
        self.scene.set(name, Prop::VISIBLE, Value::Bool(false));
        if self.fire(name, Prop::ONCLOSING, vec![]) {
            if let Some(ev) = self.queue.back_mut() {
                ev.auto_scrap_sender = true;
            }
            self.log_click(x, y, true, name, kind, "ONCLOSING", false, "");
        } else if self.fire(name, Prop::ONCLOSED, vec![]) {
            if let Some(ev) = self.queue.back_mut() {
                ev.auto_scrap_sender = true;
            }
            self.log_click(x, y, true, name, kind, "ONCLOSED", false, "");
        } else {
            self.log_click(x, y, true, name, kind, "scrap", false, "");
            self.scrap_component(name);
            return;
        }
        self.reapply_modal_menu();
    }

    /// Clic (izquierdo o derecho) en coordenadas lógicas: manejadores de objeto o avance.
    pub fn click_at(&mut self, x: f64, y: f64, right: bool) {
        let mouse_hit = if right {
            crate::scene::MouseHit::Right
        } else {
            crate::scene::MouseHit::Left
        };
        let order: Vec<String> = self
            .scene
            .draw_order()
            .into_iter()
            .map(|o| o.name.clone())
            .collect();
        let z_index = |name: &str| order.iter().position(|n| n == name).unwrap_or(0);
        let shield_z = self.modal_shield_z_at(&order, x, y, mouse_hit);
        let mut shield_blocked = false;

        if right {
            let modal_menu = match &self.state {
                State::Menu { name, .. } => Some(name.clone()),
                _ => None,
            }
            .filter(|name| {
                let eligible = self.scene.get(name).is_some_and(|o| {
                    self.scene.effective_visible(o)
                        && !o.ignores_mouse(crate::scene::MouseHit::Right)
                        && o.get(Prop::RCLICKSCRAP).is_some_and(Value::truthy)
                });
                if eligible && shield_z.is_some_and(|sz| z_index(name) < sz) {
                    shield_blocked = true;
                    return false;
                }
                eligible
            });
            let menu = modal_menu.or_else(|| {
                self.scene
                    .draw_order()
                    .into_iter()
                    .rev()
                    .find(|o| {
                        if o.kind != Kind::Menu
                            || !self.scene.effective_visible(o)
                            || o.ignores_mouse(crate::scene::MouseHit::Right)
                            || !o.get(Prop::RCLICKSCRAP).is_some_and(Value::truthy)
                        {
                            return false;
                        }
                        let (width, height) = pointer_box(self, o);
                        let (left, top, width, height) = self.scene.placed_rect(o, width, height);
                        let inside = x >= left && y >= top && x < left + width && y < top + height;
                        if inside && shield_z.is_some_and(|sz| z_index(&o.name) < sz) {
                            shield_blocked = true;
                            return false;
                        }
                        inside
                    })
                    .map(|o| o.name.clone())
            });
            if let Some(name) = menu {
                if matches!(&self.state, State::Menu { name: active, .. } if active == &name) {
                    self.state = State::Running;
                }
                let next = self
                    .scene
                    .get(&name)
                    .map(|object| object.str(Prop::ONRBTNUP))
                    .unwrap_or_default();
                let kind = self.object_kind_name(&name);
                self.mouse_right_click = false;
                if next.trim().is_empty() {
                    self.close_rclick_menu(&name, x, y, kind);
                } else if self.fire(&name, Prop::ONRBTNUP, vec![]) {
                    self.log_click(
                        x,
                        y,
                        true,
                        &name,
                        kind,
                        "ONRBTNUP",
                        false,
                        &format!("script={next}"),
                    );
                } else {
                    self.close_rclick_menu(&name, x, y, kind);
                }
                return;
            }
        } else if self.begin_slider_drag(x, y) {
            let name = self.slider_focus.clone().unwrap_or_else(|| "slider".into());
            if shield_z.is_some_and(|sz| z_index(&name) < sz) {
                self.end_slider_drag();
                shield_blocked = true;
            } else {
                let kind = self.object_kind_name(&name);
                self.log_click(x, y, false, &name, kind, "drag", false, "");
                return;
            }
        }
        let props: &[u8] = if right {
            &[Prop::ONRBTNUP, Prop::ONRBTNDOWN]
        } else {
            &[
                Prop::ONLBTNUP,
                Prop::ONLBTNDOWN,
                Prop::ONSELECT,
                Prop::ONNOTIFY,
            ]
        };
        let menu_hit = (!right)
            .then(|| self.prevmenu_hit_for_click(x, y))
            .flatten()
            .filter(|(name, _)| {
                if shield_z.is_some_and(|sz| z_index(name) < sz) {
                    shield_blocked = true;
                    return false;
                }
                true
            });
        let menu_key = menu_hit.as_ref().and_then(|(name, _)| {
            self.scene
                .get(name)
                .map(|o| (o.int(Prop::PRIORITY, 0), o.seq))
        });
        let object_hit = self
            .scene
            .hit_handler_with(x, y, props, mouse_hit, |object| pointer_box(self, object))
            .filter(|o| {
                if shield_z.is_some_and(|sz| z_index(&o.name) < sz) {
                    shield_blocked = true;
                    return false;
                }
                true
            })
            .map(|o| (o.name.clone(), (o.int(Prop::PRIORITY, 0), o.seq)));
        if !right {
            let edit_hit = self
                .scene
                .draw_order()
                .into_iter()
                .rev()
                .find(|o| {
                    if o.kind != Kind::Edit
                        || o.ignores_mouse(crate::scene::MouseHit::Left)
                        || !self.scene.effective_visible(o)
                        || shield_z.is_some_and(|sz| z_index(&o.name) < sz)
                    {
                        return false;
                    }
                    let (left, top) = self.scene.abs_pos(o);
                    let (width, height) =
                        (o.int(Prop::WIDTH, 0) as f64, o.int(Prop::HEIGHT, 0) as f64);
                    x >= left && y >= top && x < left + width && y < top + height
                })
                .map(|o| o.name.clone());
            if let Some(edit_name) = edit_hit
                && menu_hit
                    .as_ref()
                    .is_none_or(|(mn, _)| z_index(&edit_name) >= z_index(mn))
                && object_hit
                    .as_ref()
                    .is_none_or(|(oname, _)| z_index(&edit_name) > z_index(oname) || oname == &edit_name)
            {
                self.focus_edit_at(x, y);
                let has_mouse_handler = self.scene.get(&edit_name).is_some_and(|o| {
                    [Prop::ONLBTNUP, Prop::ONLBTNDOWN]
                        .iter()
                        .any(|p| o.get(*p).is_some_and(|v| !v.as_str().trim().is_empty()))
                });
                if !has_mouse_handler {
                    self.mouse_left_click = false;
                    let kind = self.object_kind_name(&edit_name);
                    self.log_click(x, y, false, &edit_name, kind, "focus-edit", false, "");
                    return;
                }
            } else if !self.active_component.is_empty() {
                let old = std::mem::take(&mut self.active_component);
                self.fire(&old, Prop::ONFOCUSOUT, vec![]);
            }
        }

        if let Some((n, i)) = menu_hit
            && menu_key.is_some_and(|menu_key| {
                object_hit
                    .as_ref()
                    .is_none_or(|(_, object_key)| menu_key >= *object_key)
            })
        {
            let bname = self.prevmenus[&n].buttons[i].name.clone();
            if !self.prevmenu_item_enabled(&n, i, &bname) {
                self.mouse_left_click = false;
                let kind = self.object_kind_name(&n);
                self.log_click(x, y, false, &n, kind, "disabled", false, &bname);
                return;
            }
            // selección: ONSELECT y, al terminar (sin animación de selección), ONPLAYEND
            let group = self.prevmenus[&n].buttons[i].group;
            log::debug!("PrevMenu {n}: selected button {i} group {group}");
            // Grupo distinto de 0: el motor alterna SELECTED antes del ONSELECT
            // (docs/livenovel/option3.html: オート y スキップ son toggles, grupo -1).
            // Los botones de acción momentánea (group == 0) no quedan enclavados como selected.
            if group != 0 {
                let name_key = (n.clone(), MenuItemKey::Name(bname.clone()));
                let next = !self.selected.get(&name_key).copied().unwrap_or(false);
                if group > 0 {
                    let same_group: Vec<(usize, String)> = self.prevmenus[&n]
                        .buttons
                        .iter()
                        .enumerate()
                        .filter(|(_, button)| button.group == group)
                        .map(|(index, button)| (index, button.name.clone()))
                        .collect();
                    for (index, name) in same_group {
                        self.selected
                            .insert((n.clone(), MenuItemKey::Index(index as i64)), false);
                        self.selected
                            .insert((n.clone(), MenuItemKey::Name(name)), false);
                    }
                }
                self.selected
                    .insert((n.clone(), MenuItemKey::Index(i as i64)), next);
                self.selected
                    .insert((n.clone(), MenuItemKey::Name(bname.clone())), next);
            }
            self.assign("@SelStr", Value::Str(bname.clone()));
            let p = vec![Value::Str(bname.clone()), Value::Int(i as i64)];
            let on_select = self
                .scene
                .get(&n)
                .map(|object| object.str(Prop::ONSELECT))
                .unwrap_or_default();
            let on_play_end = self
                .scene
                .get(&n)
                .map(|object| object.str(Prop::ONPLAYEND))
                .unwrap_or_default();
            let kind = self.object_kind_name(&n);
            let mut extra = format!("item={bname}");
            if !on_select.trim().is_empty() {
                extra.push_str(&format!(" script={on_select}"));
            }
            if !on_play_end.trim().is_empty() {
                extra.push_str(&format!(" then={on_play_end}"));
            }
            self.log_click(x, y, false, &n, kind, "ONSELECT", false, &extra);
            // Consumir el edge: si queda @LClick, アイドル時 cancela オート/スキップ y
            // 閉じる sale del Wait Not(@LClick) con el mismo clic.
            self.mouse_left_click = false;
            self.fire(&n, Prop::ONSELECT, p.clone());
            self.fire(&n, Prop::ONPLAYEND, p);
            return;
        }
        if let Some((name, _)) = object_hit {
            let spots = self.objects_under_pointer(x, y, mouse_hit, props);
            let buried = if self
                .scene
                .get(&name)
                .is_some_and(|object| object.kind == Kind::Button)
            {
                String::new()
            } else {
                buried_button(&spots, &name)
            };
            // Clic en message box con texto pendiente: avanzar reproducción, no disparar
            // ONNOTIFY vacío (la caja declara ONNOTIFY para tags del texto, no para el ratón).
            if !right
                && self
                    .scene
                    .get(&name)
                    .is_some_and(|o| o.kind == Kind::Message)
                && self.wants_click()
            {
                if self.idle_handles_page_click() {
                    let kind = self.object_kind_name(&name);
                    self.log_click(x, y, false, &name, kind, "idle-advance", true, &buried);
                    return;
                }
                // El avance lo hace el clic del motor. Si también queda @LClick,
                // el ONIDLE del cuadro (アイドル時) vuelve a avanzar la misma página.
                self.mouse_left_click = false;
                let kind = self.object_kind_name(&name);
                self.log_click(x, y, false, &name, kind, "advance", true, &buried);
                self.click();
                return;
            }
            let mut fired = false;
            for &p in props {
                if !right
                    && p == Prop::ONNOTIFY
                    && self
                        .scene
                        .get(&name)
                        .is_some_and(|o| o.kind == Kind::Edit || o.kind == Kind::Message)
                {
                    continue;
                }
                // Menu nativo: ONSELECT lleva índice vía `choose` / State::Menu, no un
                // fire vacío sobre el rectángulo entero (reabría el diálogo de guardado).
                if !right
                    && p == Prop::ONSELECT
                    && self.scene.get(&name).is_some_and(|o| o.kind == Kind::Menu)
                {
                    continue;
                }
                if self.fire(&name, p, vec![]) {
                    let script = self
                        .scene
                        .get(&name)
                        .map(|object| object.str(p))
                        .unwrap_or_default();
                    let kind = self.object_kind_name(&name);
                    let mut extra = Vec::new();
                    if !script.trim().is_empty() {
                        extra.push(format!("script={script}"));
                    }
                    if !buried.is_empty() {
                        extra.push(buried.clone());
                    }
                    self.log_click(
                        x,
                        y,
                        right,
                        &name,
                        kind,
                        crate::lsb::prop_name(p),
                        false,
                        &extra.join(" "),
                    );
                    if !right {
                        self.mouse_left_click = false;
                    }
                    fired = true;
                    break;
                }
            }
            if !fired {
                let kind = self.object_kind_name(&name);
                let skipped = self
                    .scene
                    .get(&name)
                    .map(|object| {
                        props
                            .iter()
                            .filter(|prop| {
                                object
                                    .get(**prop)
                                    .is_some_and(|value| !value.as_str().trim().is_empty())
                            })
                            .map(|prop| crate::lsb::prop_name(*prop))
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .unwrap_or_default();
                let mut extra = Vec::new();
                if !skipped.is_empty() {
                    extra.push(format!("skipped={skipped}"));
                }
                if !buried.is_empty() {
                    extra.push(buried);
                }
                self.log_click(
                    x,
                    y,
                    right,
                    &name,
                    kind,
                    "no-handler",
                    false,
                    &extra.join(" "),
                );
            }
            return;
        }
        let spots = self.objects_under_pointer(x, y, mouse_hit, props);
        if shield_blocked {
            if right {
                self.mouse_right_click = false;
            } else {
                self.mouse_left_click = false;
            }
            self.log_unhandled_click(x, y, right, &spots);
            return;
        }
        if !right && self.overlay_blocks_message_click(&spots) {
            self.mouse_left_click = false;
            self.log_unhandled_click(x, y, right, &spots);
            return;
        }
        if !right && self.idle_handles_page_click() {
            self.log_unhandled_click(x, y, right, &spots);
            return;
        }
        if !right && self.wants_click() {
            self.mouse_left_click = false;
        }
        self.log_unhandled_click(x, y, right, &spots);
        if !right {
            self.click();
        }
    }
}
