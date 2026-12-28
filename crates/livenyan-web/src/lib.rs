//! Browser/Wasm bindings for the `livenyan` LiveMaker engine (`livenyan-host-v1`).

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod webgl;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod wasm_api {
    use super::webgl::WebGl2Backend;
    use livenyan::archive::{ByteSource, GameData};
    use livenyan::render::{InputEvent, WebSession};
    use livenyan::text_hook::TextHook;
    use livenyan::video::{DerivedVideoCatalog, DerivedVideoEntry, VideoCommand};
    use std::io;
    use std::sync::{Arc, Once};
    use wasm_bindgen::prelude::*;
    use web_sys::{ImageBitmap, OffscreenCanvas};

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(catch, js_name = livenyanReadAt)]
        fn js_read_at(id: u32, offset: f64, out: &mut [u8]) -> Result<u32, JsValue>;

        #[wasm_bindgen(js_name = livenyanSaveUserFile)]
        fn js_save_user_file(path: &str, bytes: &[u8]);

        #[wasm_bindgen(js_namespace = console, js_name = warn)]
        fn console_warn(message: &str);

        #[wasm_bindgen(js_namespace = console, js_name = error)]
        fn console_error(message: &str);
    }

    struct ConsoleLogger;

    impl log::Log for ConsoleLogger {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::Level::Warn
        }

        fn log(&self, record: &log::Record<'_>) {
            if !self.enabled(record.metadata()) {
                return;
            }
            let msg = format!("livenyan [{}]: {}", record.level(), record.args());
            match record.level() {
                log::Level::Error => console_error(&msg),
                _ => console_warn(&msg),
            }
        }

        fn flush(&self) {}
    }

    static LOGGER: ConsoleLogger = ConsoleLogger;
    static INIT: Once = Once::new();

    fn init_runtime_hooks() {
        INIT.call_once(|| {
            std::panic::set_hook(Box::new(|info| {
                console_error(&format!("livenyan panic: {info}"));
            }));
            let _ = log::set_logger(&LOGGER);
            log::set_max_level(log::LevelFilter::Warn);
        });
    }

    fn js_error(error: JsValue) -> io::Error {
        let msg = error
            .as_string()
            .or_else(|| js_sys::Error::from(error).message().as_string())
            .unwrap_or_else(|| "JavaScript host read error".into());
        io::Error::other(msg)
    }

    struct JsByteSource {
        id: u32,
        len: u64,
    }

    impl ByteSource for JsByteSource {
        fn len(&self) -> u64 {
            self.len
        }

        fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
            const MAX_HOST_READ_CHUNK: usize = 4 * 1024 * 1024;
            if buf.is_empty() {
                return Ok(());
            }
            let end = offset
                .checked_add(buf.len() as u64)
                .ok_or(io::ErrorKind::UnexpectedEof)?;
            if end > self.len {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let mut done = 0usize;
            while done < buf.len() {
                let chunk_len = (buf.len() - done).min(MAX_HOST_READ_CHUNK);
                let n = js_read_at(
                    self.id,
                    (offset + done as u64) as f64,
                    &mut buf[done..done + chunk_len],
                )
                .map_err(js_error)? as usize;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                done += n;
            }
            Ok(())
        }
    }

    fn parse_file_list(files: JsValue) -> Result<Vec<(String, Arc<dyn ByteSource>)>, JsValue> {
        let arr = js_sys::Array::from(&files);
        let mut out: Vec<(String, Arc<dyn ByteSource>)> = Vec::with_capacity(arr.length() as usize);
        for i in 0..arr.length() {
            let pair = js_sys::Array::from(&arr.get(i));
            let path = pair
                .get(0)
                .as_string()
                .ok_or_else(|| JsValue::from_str("LIVENYAN_FILE_LIST_INVALID"))?;
            let size = pair
                .get(1)
                .as_f64()
                .ok_or_else(|| JsValue::from_str("LIVENYAN_FILE_SIZE_INVALID"))?;
            if !size.is_finite() || size < 0.0 {
                return Err(JsValue::from_str("LIVENYAN_FILE_SIZE_INVALID"));
            }
            out.push((
                path,
                Arc::new(JsByteSource {
                    id: i,
                    len: size as u64,
                }),
            ));
        }
        Ok(out)
    }

    fn parse_restored_saves(saves: JsValue) -> Result<Vec<(String, Vec<u8>)>, JsValue> {
        if saves.is_null() || saves.is_undefined() {
            return Ok(Vec::new());
        }
        let arr = js_sys::Array::from(&saves);
        let mut out = Vec::with_capacity(arr.length() as usize);
        for i in 0..arr.length() {
            let pair = js_sys::Array::from(&arr.get(i));
            let path = pair
                .get(0)
                .as_string()
                .ok_or_else(|| JsValue::from_str("LIVENYAN_SAVE_RESTORE_INVALID"))?;
            let bytes = js_sys::Uint8Array::new(&pair.get(1)).to_vec();
            out.push((path, bytes));
        }
        Ok(out)
    }

    fn parse_overlay_roots(overlay_roots: JsValue) -> Result<Vec<String>, JsValue> {
        if overlay_roots.is_null() || overlay_roots.is_undefined() {
            return Ok(Vec::new());
        }
        let arr = js_sys::Array::from(&overlay_roots);
        let mut out = Vec::with_capacity(arr.length() as usize);
        for i in 0..arr.length() {
            let root = arr
                .get(i)
                .as_string()
                .ok_or_else(|| JsValue::from_str("LIVENYAN_OVERLAY_ROOT_INVALID"))?;
            if !root.is_empty() {
                out.push(root);
            }
        }
        Ok(out)
    }

    fn parse_derived_videos(raw: JsValue) -> Result<DerivedVideoCatalog, JsValue> {
        if raw.is_null() || raw.is_undefined() {
            return Ok(DerivedVideoCatalog::default());
        }
        let arr = js_sys::Array::from(&raw);
        let mut entries = Vec::with_capacity(arr.length() as usize);
        for i in 0..arr.length() {
            let tuple = js_sys::Array::from(&arr.get(i));
            let key = tuple
                .get(0)
                .as_string()
                .ok_or_else(|| JsValue::from_str("LIVENYAN_DERIVED_MEDIA_ENTRY_INVALID"))?;
            let output = tuple
                .get(1)
                .as_string()
                .ok_or_else(|| JsValue::from_str("LIVENYAN_DERIVED_MEDIA_ENTRY_INVALID"))?;
            let width = tuple
                .get(2)
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 1.0 && *v <= f64::from(u32::MAX))
                .ok_or_else(|| JsValue::from_str("LIVENYAN_DERIVED_MEDIA_ENTRY_INVALID"))?
                as u32;
            let height = tuple
                .get(3)
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 1.0 && *v <= f64::from(u32::MAX))
                .ok_or_else(|| JsValue::from_str("LIVENYAN_DERIVED_MEDIA_ENTRY_INVALID"))?
                as u32;
            let duration_ms = tuple
                .get(4)
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .ok_or_else(|| JsValue::from_str("LIVENYAN_DERIVED_MEDIA_ENTRY_INVALID"))?
                as u64;
            let has_audio = tuple
                .get(5)
                .as_bool()
                .ok_or_else(|| JsValue::from_str("LIVENYAN_DERIVED_MEDIA_ENTRY_INVALID"))?;
            entries.push(DerivedVideoEntry {
                key,
                output,
                width,
                height,
                duration_ms,
                has_audio,
            });
        }
        DerivedVideoCatalog::from_entries(entries)
            .map_err(|e| JsValue::from_str(&format!("LIVENYAN_DERIVED_MEDIA_CATALOG_INVALID: {e}")))
    }

    fn encode_video_command(cmd: VideoCommand) -> JsValue {
        let obj = js_sys::Object::new();
        match cmd {
            VideoCommand::Play {
                id,
                output,
                repeat,
                volume,
                paused,
            } => {
                let _ = js_sys::Reflect::set(&obj, &"type".into(), &"play".into());
                let _ = js_sys::Reflect::set(&obj, &"id".into(), &JsValue::from(id));
                let _ = js_sys::Reflect::set(&obj, &"output".into(), &JsValue::from(output));
                let _ = js_sys::Reflect::set(&obj, &"repeat".into(), &JsValue::from(repeat));
                let _ = js_sys::Reflect::set(&obj, &"volume".into(), &JsValue::from(volume));
                let _ = js_sys::Reflect::set(&obj, &"paused".into(), &JsValue::from(paused));
            }
            VideoCommand::Stop { id } => {
                let _ = js_sys::Reflect::set(&obj, &"type".into(), &"stop".into());
                let _ = js_sys::Reflect::set(&obj, &"id".into(), &JsValue::from(id));
            }
            VideoCommand::StopAll => {
                let _ = js_sys::Reflect::set(&obj, &"type".into(), &"stopAll".into());
            }
            VideoCommand::SetPaused { id, paused } => {
                let _ = js_sys::Reflect::set(&obj, &"type".into(), &"pause".into());
                let _ = js_sys::Reflect::set(&obj, &"id".into(), &JsValue::from(id));
                let _ = js_sys::Reflect::set(&obj, &"paused".into(), &JsValue::from(paused));
            }
            VideoCommand::SetVolume { id, volume } => {
                let _ = js_sys::Reflect::set(&obj, &"type".into(), &"volume".into());
                let _ = js_sys::Reflect::set(&obj, &"id".into(), &JsValue::from(id));
                let _ = js_sys::Reflect::set(&obj, &"volume".into(), &JsValue::from(volume));
            }
            VideoCommand::SetRepeat { id, repeat } => {
                let _ = js_sys::Reflect::set(&obj, &"type".into(), &"repeat".into());
                let _ = js_sys::Reflect::set(&obj, &"id".into(), &JsValue::from(id));
                let _ = js_sys::Reflect::set(&obj, &"repeat".into(), &JsValue::from(repeat));
            }
        }
        obj.into()
    }

    fn update_clock_from_js(now_ms: f64) {
        let date = js_sys::Date::new_0();
        let unix_secs = (date.get_time().max(0.0) / 1000.0) as u64;
        let tz_offset_min = -(date.get_timezone_offset() as i32);
        livenyan::clock::set_host_clock(now_ms, unix_secs, tz_offset_min);
    }

    #[wasm_bindgen]
    pub struct WebEngine {
        canvas: OffscreenCanvas,
        session: WebSession<WebGl2Backend>,
    }

    #[wasm_bindgen]
    impl WebEngine {
        #[wasm_bindgen(constructor)]
        #[allow(clippy::too_many_arguments)]
        pub fn new(
            canvas: OffscreenCanvas,
            files: JsValue,
            restored_saves: JsValue,
            font_bytes: &[u8],
            overlay_font_bytes: Option<Vec<u8>>,
            overlay_roots: JsValue,
            text_codepage_bytes: Option<Vec<u8>>,
            text_replace_bytes: Option<Vec<u8>>,
            text_encoding: &str,
            sample_rate: u32,
            derived_videos: JsValue,
            text_hook_bytes: Option<Vec<u8>>,
        ) -> Result<WebEngine, JsValue> {
            init_runtime_hooks();
            update_clock_from_js(0.0);

            livenyan::util::set_text_encoding(livenyan::util::parse_text_encoding(text_encoding));
            livenyan::text::clear_text_remaps();
            if let Some(codepage) = text_codepage_bytes.as_deref() {
                livenyan::text::set_text_codepage(Some(codepage))
                    .map_err(|e| JsValue::from_str(&format!("LIVENYAN_TEXT_CODEPAGE_INVALID: {e}")))?;
            }
            if let Some(replace_bytes) = text_replace_bytes.as_deref() {
                let map = livenyan::text::parse_text_replacements_json(replace_bytes)
                    .map_err(|e| JsValue::from_str(&format!("LIVENYAN_TEXT_REPLACE_INVALID: {e}")))?;
                livenyan::text::set_text_replacements(map);
            }
            let parsed_hook = match text_hook_bytes.as_deref() {
                Some(bytes) if !bytes.is_empty() => Some(Arc::new(
                    TextHook::parse(bytes).map_err(|e| {
                        JsValue::from_str(&format!("LIVENYAN_TEXT_HOOK_INVALID: {e}"))
                    })?,
                )),
                _ => None,
            };
            let font_priority = parsed_hook.as_ref().is_some_and(|h| h.font_priority());

            let restored = parse_restored_saves(restored_saves)?;
            livenyan::save::install_virtual_save_store(
                restored,
                Some(Box::new(|path, bytes| {
                    js_save_user_file(path, bytes);
                })),
            );

            let bundled_font = livenyan::text::load_font_arc_regular(font_bytes.to_vec(), 0)
                .map_err(|e| JsValue::from_str(&format!("LIVENYAN_FONT_INVALID: {e}")))?;

            let overlay_font = match overlay_font_bytes {
                Some(bytes) if !bytes.is_empty() => {
                    let overlay = livenyan::text::load_font_arc_regular(bytes, 0).map_err(|e| {
                        JsValue::from_str(&format!("LIVENYAN_OVERLAY_FONT_INVALID: {e}"))
                    })?;
                    Some((overlay, "overlay-font".to_string()))
                }
                _ => None,
            };

            let default_renderer = livenyan::text::set_host_cjk_and_overlay_fonts(
                (bundled_font, "bundled-cjk".to_string()),
                overlay_font,
                font_priority,
            );

            let host_files = parse_file_list(files)?;
            let parsed_overlay_roots = parse_overlay_roots(overlay_roots)?;
            let parsed_derived_videos = parse_derived_videos(derived_videos)?;
            let data = GameData::open_host_with_overlays(host_files, &parsed_overlay_roots)
                .map_err(|e| JsValue::from_str(&format!("LIVENYAN_OPEN_FAILED: {e}")))?;
            livenyan::text::register_game_outline_fonts_from_data(&data);

            // Determine game logical dimensions via a preliminary probe or default, then create WebGL2.
            let backend = WebGl2Backend::new(&canvas, 800, 600)
                .map_err(|e| JsValue::from_str(&format!("LIVENYAN_WEBGL_FAILED: {e}")))?;

            let mut session = WebSession::new(
                data,
                "game",
                backend,
                Some(default_renderer),
                sample_rate,
            )
            .map_err(|e| JsValue::from_str(&format!("LIVENYAN_INIT_FAILED: {e}")))?;

            session.set_derived_videos(parsed_derived_videos);
            session.set_text_hook(parsed_hook);

            let (lw, lh) = session.logical_size();
            canvas.set_width(lw);
            canvas.set_height(lh);
            session.backend_mut().resize(lw, lh);

            Ok(Self { canvas, session })
        }

        pub fn width(&self) -> u32 {
            self.session.logical_size().0
        }

        pub fn height(&self) -> u32 {
            self.session.logical_size().1
        }

        pub fn frames(&self) -> u32 {
            self.session.frames().min(u64::from(u32::MAX)) as u32
        }

        pub fn exited(&self) -> bool {
            self.session.is_exited()
        }

        pub fn step(&mut self, now_ms: f64) -> bool {
            update_clock_from_js(now_ms);
            self.session.step(now_ms).is_some()
        }

        pub fn input(
            &mut self,
            kind: u32,
            x: f32,
            y: f32,
            code: u32,
            extra: f32,
            text: Option<String>,
        ) {
            let ev = match kind {
                1 => InputEvent::MouseMove { x, y },
                2 => InputEvent::MouseDown {
                    x,
                    y,
                    right: code == 2,
                },
                3 => InputEvent::MouseUp { right: code == 2 },
                4 => InputEvent::KeyDown {
                    vk: code,
                    repeat: extra != 0.0,
                    text,
                },
                5 => InputEvent::KeyUp { vk: code },
                6 => InputEvent::Wheel {
                    x,
                    y,
                    delta_y: extra,
                },
                7 => InputEvent::ReleaseAll,
                _ => return,
            };
            self.session.handle_input(ev);
        }

        pub fn pause(&mut self, paused: bool, now_ms: f64) {
            self.session.set_paused(paused, now_ms);
        }

        #[wasm_bindgen(js_name = renderAudio)]
        pub fn render_audio(&mut self, out: &mut [f32]) {
            self.session.render_audio(out);
        }

        #[wasm_bindgen(js_name = takeSoundfontRequest)]
        pub fn take_soundfont_request(&mut self) -> bool {
            self.session.take_soundfont_request()
        }

        #[wasm_bindgen(js_name = setSoundfont)]
        pub fn set_soundfont(&mut self, bytes: Option<Vec<u8>>) {
            self.session.set_soundfont(bytes.as_deref());
        }

        #[wasm_bindgen(js_name = takeVideoCommands)]
        pub fn take_video_commands(&mut self) -> js_sys::Array {
            let out = js_sys::Array::new();
            for cmd in self.session.take_video_commands() {
                out.push(&encode_video_command(cmd));
            }
            out
        }

        #[wasm_bindgen(js_name = uploadVideoFrame)]
        pub fn upload_video_frame(
            &mut self,
            id: u32,
            bitmap: &ImageBitmap,
        ) -> Result<(), JsValue> {
            self.session
                .backend_mut()
                .upload_external_video_bitmap(id, bitmap)
                .map_err(|e| JsValue::from_str(&e))
        }

        #[wasm_bindgen(js_name = notifyVideoEnded)]
        pub fn notify_video_ended(&mut self, id: u32) {
            self.session.notify_video_ended(id);
        }

        #[wasm_bindgen(js_name = handleContextLost)]
        pub fn handle_context_lost(&mut self) {
            self.session.backend_mut().mark_context_lost();
            self.session.reset_gpu_resources();
        }

        #[wasm_bindgen(js_name = handleContextRestored)]
        pub fn handle_context_restored(&mut self) -> Result<(), JsValue> {
            self.session.reset_gpu_resources();
            self.session
                .backend_mut()
                .restore(&self.canvas)
                .map_err(|e| JsValue::from_str(&format!("LIVENYAN_WEBGL_RESTORE_FAILED: {e}")))?;
            self.session.rerender_current_frame();
            Ok(())
        }

        #[wasm_bindgen(js_name = setTextHook)]
        pub fn set_text_hook(&mut self, text_hook_bytes: Option<Vec<u8>>) -> Result<(), JsValue> {
            let parsed = match text_hook_bytes.as_deref() {
                Some(bytes) if !bytes.is_empty() => Some(Arc::new(
                    TextHook::parse(bytes).map_err(|e| {
                        JsValue::from_str(&format!("LIVENYAN_TEXT_HOOK_INVALID: {e}"))
                    })?,
                )),
                _ => None,
            };
            self.session.set_text_hook(parsed);
            Ok(())
        }

        #[wasm_bindgen(js_name = setHostFont)]
        pub fn set_host_font(&mut self, font_bytes: &[u8]) -> Result<(), JsValue> {
            let font = livenyan::text::load_font_arc_regular(font_bytes.to_vec(), 0)
                .map_err(|e| JsValue::from_str(&format!("LIVENYAN_FONT_INVALID: {e}")))?;
            let renderer =
                livenyan::text::update_host_cjk_font((font, "bundled-cjk".to_string()));
            self.session.set_default_font(Some(renderer));
            Ok(())
        }

        #[wasm_bindgen(js_name = flushStatus)]
        pub fn flush_status(&mut self) {
            self.session.flush_status();
        }

        pub fn dispose(&mut self) {
            self.session.dispose();
        }
    }
}
