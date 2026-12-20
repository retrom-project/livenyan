use super::menu::{keep_menu_selection_visible, menu_hit_cached, scroll_menu};
use super::scene::draw_scene;
use super::{Color, Filter, GfxState, RenderBackend};
use crate::archive::GameData;
use crate::assets::Assets;
use crate::config::Config;
use crate::game::Game;
use crate::scene::{Obj, menu_visible_range};
use crate::text::TextRenderer;
use crate::vm::{Event as VmEvent, Options, Vm};
use crate::web_audio::WebAudioMixer;
use std::path::PathBuf;
use std::sync::Arc;

/// Input event forwarded from browser DOM/pointer/keyboard handlers.
#[derive(Debug, Clone)]
pub enum InputEvent {
    MouseMove { x: f32, y: f32 },
    MouseDown { x: f32, y: f32, right: bool },
    MouseUp { right: bool },
    Wheel { x: f32, y: f32, delta_y: f32 },
    KeyDown { vk: u32, repeat: bool, text: Option<String> },
    KeyUp { vk: u32 },
    ReleaseAll,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvent {
    Exited,
}

/// Host-driven LiveMaker session uniting VM, Assets, Scene/Menu rendering, and WebAudioMixer.
pub struct WebSession<B: RenderBackend> {
    pub game: Game,
    pub cfg: Config,
    pub assets: Arc<Assets>,
    pub vm: Vm,
    pub audio: WebAudioMixer,
    pub(crate) gfx: GfxState<B::Tex>,
    pub(crate) font: Option<TextRenderer>,
    pub(crate) backend: B,
    pub(crate) active_menu: Option<String>,
    pub(crate) menu_sel: usize,
    pub(crate) mouse: (f32, f32),
    pub(crate) frames: u64,
    pub(crate) paused: bool,
    pub(crate) exited: bool,
    pub(crate) start_ms: Option<f64>,
    pub(crate) pause_started_ms: Option<f64>,
    pub(crate) paused_total_ms: f64,
    pub(crate) last_vm_ms: f64,
}

impl<B: RenderBackend> WebSession<B> {
    pub fn new(
        data: Arc<GameData>,
        stem: &str,
        backend: B,
        font: Option<TextRenderer>,
        sample_rate: u32,
    ) -> Result<Self, String> {
        let mut cfg = Config::default();
        cfg.assets.cache_mb = 128;
        let game = Game::open_data(PathBuf::from(stem), stem, data, &cfg)?;
        let assets = Arc::new(Assets::new(game.data.clone(), 1, cfg.assets.cache_mb));
        let opts = Options {
            screen: game.logical,
            cinema_ms: cfg.game.cinema_placeholder_ms,
            text_cps: cfg.text.speed_cps,
            lookahead: cfg.assets.prefetch_lookahead,
            trace: false,
            show_text: false,
            trace_conds: false,
            pick: None,
        };
        let mut vm = Vm::new(assets.clone(), &game.entry, opts)?;
        vm.save_dir = PathBuf::from(".");
        let gfx = GfxState::new(vm.pixel_fonts());
        let audio = WebAudioMixer::new(sample_rate, cfg.audio.volume);

        Ok(Self {
            game,
            cfg,
            assets,
            vm,
            audio,
            gfx,
            font,
            backend,
            active_menu: None,
            menu_sel: 0,
            mouse: (-1.0, -1.0),
            frames: 0,
            paused: false,
            exited: false,
            start_ms: None,
            pause_started_ms: None,
            paused_total_ms: 0.0,
            last_vm_ms: 0.0,
        })
    }

    pub fn logical_size(&self) -> (u32, u32) {
        self.game.logical
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn is_exited(&self) -> bool {
        self.exited
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn set_paused(&mut self, paused: bool, now_ms: f64) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        self.audio.set_paused(paused);
        if paused {
            self.pause_started_ms = Some(now_ms);
            self.handle_input(InputEvent::ReleaseAll);
        } else if let Some(started) = self.pause_started_ms.take() {
            self.paused_total_ms += (now_ms - started).max(0.0);
        }
    }

    pub fn render_audio(&mut self, out: &mut [f32]) {
        self.audio.render(out);
    }

    pub fn handle_input(&mut self, event: InputEvent) {
        if self.exited {
            return;
        }
        let (lw, lh) = self.game.logical;
        let in_bounds = |x: f32, y: f32| {
            x.is_finite()
                && y.is_finite()
                && x >= 0.0
                && y >= 0.0
                && x < lw as f32
                && y < lh as f32
        };

        match event {
            InputEvent::MouseMove { x, y } => {
                if in_bounds(x, y) {
                    self.mouse = (x, y);
                    self.vm.mouse_move(f64::from(x), f64::from(y));
                    if self.vm.modal_menu_interactive()
                        && let Some((name, choices)) = self.vm.modal_menu()
                        && let Some(i) = menu_hit_cached(
                            &self.gfx,
                            &name,
                            &choices,
                            lw,
                            lh,
                            x,
                            y,
                            self.vm.scene.get(&name),
                        )
                    {
                        self.menu_sel = i;
                    }
                } else {
                    self.mouse = (-1.0, -1.0);
                    self.vm.mouse_move(-1.0, -1.0);
                }
            }
            InputEvent::MouseDown { x, y, right } => {
                if !in_bounds(x, y) {
                    self.mouse = (-1.0, -1.0);
                    self.vm.mouse_move(-1.0, -1.0);
                    return;
                }
                self.mouse = (x, y);
                self.vm.mouse_move(f64::from(x), f64::from(y));
                if right {
                    self.vm.set_mouse_button(true, true);
                    self.vm.click_at(f64::from(x), f64::from(y), true);
                } else {
                    self.vm.set_mouse_button(false, true);
                    if self.vm.modal_menu_interactive()
                        && let Some((name, choices)) = self.vm.modal_menu()
                    {
                        if let Some(i) = menu_hit_cached(
                            &self.gfx,
                            &name,
                            &choices,
                            lw,
                            lh,
                            x,
                            y,
                            self.vm.scene.get(&name),
                        ) {
                            self.vm.choose_at(i, f64::from(x), f64::from(y));
                        } else {
                            self.vm.log_menu_miss(f64::from(x), f64::from(y));
                        }
                    } else {
                        self.vm.click_at(f64::from(x), f64::from(y), false);
                    }
                }
            }
            InputEvent::MouseUp { right } => {
                if right {
                    self.vm.set_mouse_button(true, false);
                } else {
                    self.vm.set_mouse_button(false, false);
                    self.vm.end_slider_drag();
                }
            }
            InputEvent::Wheel { x, y, delta_y } => {
                if in_bounds(x, y) {
                    self.mouse = (x, y);
                }
                self.vm.set_mouse_wheel(delta_y > 0.0, delta_y < 0.0);
                if delta_y != 0.0
                    && self.vm.modal_menu_interactive()
                    && let Some((name, choices)) = self.vm.modal_menu()
                    && menu_hit_cached(
                        &self.gfx,
                        &name,
                        &choices,
                        lw,
                        lh,
                        self.mouse.0,
                        self.mouse.1,
                        self.vm.scene.get(&name),
                    )
                    .is_some()
                {
                    scroll_menu(
                        &mut self.vm,
                        &name,
                        choices.len(),
                        delta_y.round() as i64,
                        &mut self.menu_sel,
                    );
                }
            }
            InputEvent::KeyDown { vk, repeat, text } => {
                let vk_usize = vk as usize;
                if vk_usize < 256 {
                    if repeat {
                        self.vm.set_key_repeat(vk_usize);
                    } else {
                        self.vm.set_key_push(vk_usize, true);
                    }
                }
                if self.vm.active_edit_name().is_some() {
                    if is_edit_control_vk(vk) {
                        self.vm.edit_key(i64::from(vk));
                        return;
                    }
                    if let Some(t) = text
                        && !t.is_empty()
                    {
                        self.vm.insert_edit_text(&t);
                        return;
                    }
                }
                if !repeat && self.vm.active_edit_name().is_none() && is_edit_control_vk(vk) {
                    self.vm.slider_keydown(i64::from(vk));
                }
                match vk {
                    0x11 => self.vm.skip = true, // VK_CONTROL
                    0x26 => self.menu_sel = self.menu_sel.saturating_sub(1), // VK_UP
                    0x28 => self.menu_sel = self.menu_sel.saturating_add(1), // VK_DOWN
                    0x0D | 0x20 => {
                        // VK_RETURN | VK_SPACE
                        if self.vm.modal_menu_interactive()
                            && let Some((_, choices)) = self.vm.modal_menu()
                        {
                            let i = self.menu_sel.min(choices.len().saturating_sub(1));
                            self.vm.choose(i);
                            self.vm.consume_key_click(vk_usize);
                        } else if !self.vm.idle_handles_key_page_click() {
                            self.vm.click();
                            self.vm.consume_key_click(vk_usize);
                        }
                    }
                    _ => {}
                }
            }
            InputEvent::KeyUp { vk } => {
                let vk_usize = vk as usize;
                if vk_usize < 256 {
                    self.vm.set_key_push(vk_usize, false);
                }
                if vk == 0x11 {
                    self.vm.skip = false;
                }
            }
            InputEvent::ReleaseAll => {
                self.vm.skip = false;
                self.vm.set_mouse_button(false, false);
                self.vm.set_mouse_button(true, false);
                self.vm.end_slider_drag();
                for vk in 0..256 {
                    self.vm.set_key_push(vk, false);
                }
            }
        }
    }

    pub fn step(&mut self, host_now_ms: f64) -> Option<HostEvent> {
        if self.exited || self.paused {
            return None;
        }
        let origin = *self.start_ms.get_or_insert(host_now_ms);
        let vm_now = (host_now_ms - origin - self.paused_total_ms).max(self.last_vm_ms);
        self.last_vm_ms = vm_now;

        self.sync_menu_selection();
        let _steps = self.vm.update(vm_now, 20_000);
        self.sync_menu_selection();

        for ev in self.vm.events.drain(..) {
            match ev {
                VmEvent::PlaySound {
                    channel,
                    file,
                    volume,
                    repeat,
                } => self.audio.play(channel, file, volume, repeat),
                VmEvent::StopSound { channel } => self.audio.stop(&channel),
                VmEvent::FadeSound {
                    channel,
                    duration_ms,
                } => self.audio.fade_out(&channel, duration_ms),
            }
        }
        self.audio.update(&self.assets, vm_now);

        if self.vm.ended() {
            self.exited = true;
            return Some(HostEvent::Exited);
        }

        self.render_frame();
        self.frames = self.frames.saturating_add(1);
        None
    }

    fn sync_menu_selection(&mut self) {
        let opened = self.vm.modal_menu();
        if let Some((name, choices)) = &opened {
            if self.active_menu.as_deref() != Some(name.as_str()) {
                self.active_menu = Some(name.clone());
                self.menu_sel = self
                    .vm
                    .scene
                    .get(name)
                    .map(|menu| {
                        menu_visible_range(
                            choices.len(),
                            menu.int(crate::lsb::Prop::ROWCOUNT, 0),
                            menu.int(crate::lsb::Prop::TOPINDEX, 0),
                        )
                        .start
                    })
                    .unwrap_or(0);
            }
            self.menu_sel = self.menu_sel.min(choices.len().saturating_sub(1));
            keep_menu_selection_visible(&mut self.vm, name, choices.len(), self.menu_sel);
        } else {
            self.active_menu = None;
        }
    }

    fn render_frame(&mut self) {
        let (lw, lh) = self.game.logical;
        let savescreen_reqs = self.vm.take_pending_savescreen();

        // Fulfill SaveScreen requests BEFORE drawing the live frame so each capture
        // reflects only the objects visible at SaveScreen() time (no ghost menus created
        // later in the same VM tick, and mem:__workscr.gal is ready on this very frame).
        if !savescreen_reqs.is_empty() {
            let all_objects: Vec<Obj> = self
                .vm
                .scene
                .draw_order_with_back()
                .into_iter()
                .cloned()
                .collect();
            let modal_snapshot = self.vm.modal_menu();
            for req in savescreen_reqs {
                let cap_objects: Vec<Obj> = all_objects
                    .iter()
                    .filter(|o| req.visible_names.contains(&o.name))
                    .cloned()
                    .collect();
                let cap_modal = modal_snapshot
                    .as_ref()
                    .filter(|(name, _)| req.visible_names.contains(name))
                    .map(|(name, choices)| (name.as_str(), choices.as_slice(), usize::MAX));
                self.backend.clear(Color::BLACK);
                draw_scene(
                    &mut self.backend,
                    &self.assets,
                    &mut self.vm,
                    &cap_objects,
                    &mut self.gfx,
                    self.font.as_mut(),
                    &self.cfg,
                    Filter::Linear,
                    (lw, lh),
                    cap_modal,
                );
                if let Some(rgba) = self.backend.read_pixels(lw, lh) {
                    let path = req.path.clone();
                    if !self.vm.complete_savescreen(&req, lw, lh, rgba) {
                        log::warn!("SaveScreen: failed to write {path:?}");
                    }
                }
            }
        }

        let mut ordered_objects: Vec<Obj> = self
            .vm
            .scene
            .draw_order()
            .into_iter()
            .cloned()
            .collect();
        self.vm.append_wipe_incoming(&mut ordered_objects);

        let modal = self.vm.modal_menu();
        let modal_interactive = self.vm.modal_menu_interactive();
        let modal_hover = if modal_interactive
            && let Some((name, choices)) = &modal
        {
            menu_hit_cached(
                &self.gfx,
                name,
                choices,
                lw,
                lh,
                self.mouse.0,
                self.mouse.1,
                self.vm.scene.get(name),
            )
            .unwrap_or(usize::MAX)
        } else {
            usize::MAX
        };
        let modal_spec = modal
            .as_ref()
            .map(|(name, choices)| (name.as_str(), choices.as_slice(), modal_hover));

        self.backend.clear(Color::BLACK);
        draw_scene(
            &mut self.backend,
            &self.assets,
            &mut self.vm,
            &ordered_objects,
            &mut self.gfx,
            self.font.as_mut(),
            &self.cfg,
            Filter::Linear,
            (lw, lh),
            modal_spec,
        );
        if modal.is_none()
            && let Some(old) = self.gfx.menu.take()
        {
            for tex in old.textures.into_iter().flatten() {
                self.backend.destroy_texture(tex);
            }
        }
        let presented_names: Vec<String> = ordered_objects
            .iter()
            .filter(|o| {
                self.vm.scene.effective_visible(o)
                    && (o.kind != crate::scene::Kind::Menu
                        || self.vm.prevmenus.contains_key(&o.name))
            })
            .map(|o| o.name.clone())
            .collect();
        self.vm.scene.mark_presented(&presented_names);
    }

    pub fn flush_status(&mut self) {
        if crate::save::has_virtual_save_store() {
            self.vm.flush_status();
        }
    }

    pub fn dispose(&mut self) {
        self.flush_status();
        self.exited = true;
        self.gfx.destroy_all(&mut self.backend);
    }
}

fn is_edit_control_vk(vk: u32) -> bool {
    matches!(
        vk,
        8 | 9 | 13 | 27 | 33 | 34 | 35 | 36 | 37 | 38 | 39 | 40 | 46
    )
}

#[cfg(test)]
mod tests {
    use super::super::Rect;
    use super::*;
    use crate::archive::ByteSource;
    use std::path::PathBuf;

    struct MockBackend {
        next_id: u32,
        blits: usize,
        clears: usize,
        destroyed: usize,
        sizes: std::collections::HashMap<u32, (u32, u32)>,
    }

    impl MockBackend {
        fn new() -> Self {
            Self {
                next_id: 1,
                blits: 0,
                clears: 0,
                destroyed: 0,
                sizes: Default::default(),
            }
        }
    }

    impl RenderBackend for MockBackend {
        type Tex = u32;

        fn create_texture(
            &mut self,
            w: u32,
            h: u32,
            _rgba: &[u8],
            _filter: Filter,
        ) -> Result<Self::Tex, String> {
            let id = self.next_id;
            self.next_id += 1;
            self.sizes.insert(id, (w, h));
            Ok(id)
        }

        fn update_texture(
            &mut self,
            _tex: &mut Self::Tex,
            _w: u32,
            _h: u32,
            _rgba: &[u8],
        ) -> Result<(), String> {
            Ok(())
        }

        fn texture_size(&self, tex: &Self::Tex) -> (u32, u32) {
            self.sizes.get(tex).copied().unwrap_or((0, 0))
        }

        fn destroy_texture(&mut self, tex: Self::Tex) {
            self.sizes.remove(&tex);
            self.destroyed += 1;
        }

        fn clear(&mut self, _color: Color) {
            self.clears += 1;
        }

        fn fill_rect(&mut self, _rect: Rect, _color: Color, _blend: super::super::Blend) {}

        fn blit(
            &mut self,
            _tex: &Self::Tex,
            _src: Option<Rect>,
            _dst: Rect,
            _alpha: u8,
            _color_mod: [u8; 3],
            _blend: super::super::Blend,
        ) {
            self.blits += 1;
        }

        fn read_pixels(&mut self, w: u32, h: u32) -> Option<Vec<u8>> {
            Some(vec![255u8; (w as usize) * (h as usize) * 4])
        }
    }

    #[test]
    fn web_session_boots_fixture_exe_renders_and_steps() {
        let exe_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/game.exe");
        let exe_bytes = std::fs::read(&exe_path).unwrap();
        let files: Vec<(String, Arc<dyn ByteSource>)> =
            vec![("game.exe".into(), Arc::new(exe_bytes))];
        let data = GameData::open_host(files).unwrap();
        let mut session =
            WebSession::new(data, "game", MockBackend::new(), None, 48_000).unwrap();
        let mut t = 0.0;
        for _ in 0..20 {
            if session.step(t).is_some() {
                break;
            }
            if session.vm.wants_click() {
                session.handle_input(InputEvent::MouseDown {
                    x: 10.0,
                    y: 10.0,
                    right: false,
                });
            }
            t += 100.0;
        }
        assert!(session.frames() >= 1);
        assert!(session.backend().clears >= 1);
        assert!(session.backend().blits >= 1);
        session.dispose();
        assert!(session.backend().destroyed >= 1);
    }
}
