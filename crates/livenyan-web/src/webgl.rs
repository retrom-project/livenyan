//! Minimal WebGL2 2D quad renderer implementing `livenyan::render::RenderBackend`.

use livenyan::render::{Blend, Color, Filter, Rect, RenderBackend};
use std::collections::HashMap;
use wasm_bindgen::JsCast;
use web_sys::{
    ImageBitmap, OffscreenCanvas, WebGl2RenderingContext as Gl, WebGlBuffer, WebGlProgram,
    WebGlShader, WebGlTexture, WebGlUniformLocation, WebGlVertexArrayObject,
};

const VERTEX_SHADER: &str = r#"#version 300 es
precision highp float;
layout(location = 0) in vec2 a_pos;
uniform vec2 u_viewport;
uniform vec4 u_dst;
uniform vec4 u_uv;
uniform vec2 u_pivot;
uniform vec2 u_rot;
out vec2 v_uv;
void main() {
    vec2 px = u_dst.xy + a_pos * u_dst.zw;
    vec2 rel = px - u_pivot;
    px = u_pivot + vec2(
        rel.x * u_rot.x - rel.y * u_rot.y,
        rel.x * u_rot.y + rel.y * u_rot.x
    );
    vec2 ndc = vec2(
        (px.x / u_viewport.x) * 2.0 - 1.0,
        1.0 - (px.y / u_viewport.y) * 2.0
    );
    gl_Position = vec4(ndc, 0.0, 1.0);
    v_uv = u_uv.xy + a_pos * u_uv.zw;
}
"#;

const FRAGMENT_SHADER: &str = r#"#version 300 es
precision highp float;
uniform sampler2D u_tex;
uniform float u_use_tex;
uniform vec4 u_color;
uniform float u_brightness;
in vec2 v_uv;
out vec4 out_color;
void main() {
    if (u_use_tex > 0.5) {
        vec4 tex = texture(u_tex, v_uv);
        out_color = vec4(
            clamp(tex.rgb * u_color.rgb + vec3(u_brightness), 0.0, 1.0),
            tex.a * u_color.a
        );
    } else {
        out_color = u_color;
    }
}
"#;

pub struct GlTexture {
    handle: WebGlTexture,
    width: u32,
    height: u32,
}

pub struct WebGl2Backend {
    gl: Gl,
    program: WebGlProgram,
    vao: WebGlVertexArrayObject,
    vbo: WebGlBuffer,
    u_viewport: WebGlUniformLocation,
    u_dst: WebGlUniformLocation,
    u_uv: WebGlUniformLocation,
    u_pivot: WebGlUniformLocation,
    u_rot: WebGlUniformLocation,
    u_use_tex: WebGlUniformLocation,
    u_color: WebGlUniformLocation,
    u_brightness: WebGlUniformLocation,
    u_tex: WebGlUniformLocation,
    brightness: f32,
    width: u32,
    height: u32,
    external_videos: HashMap<u32, GlTexture>,
    context_lost: bool,
}

impl WebGl2Backend {
    pub fn new(canvas: &OffscreenCanvas, width: u32, height: u32) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);
        if canvas.width() != w {
            canvas.set_width(w);
        }
        if canvas.height() != h {
            canvas.set_height(h);
        }

        let attrs = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&attrs, &"preserveDrawingBuffer".into(), &true.into());
        let _ = js_sys::Reflect::set(&attrs, &"alpha".into(), &false.into());
        let _ = js_sys::Reflect::set(&attrs, &"antialias".into(), &false.into());
        let _ = js_sys::Reflect::set(&attrs, &"depth".into(), &false.into());
        let _ = js_sys::Reflect::set(&attrs, &"stencil".into(), &false.into());
        let _ = js_sys::Reflect::set(&attrs, &"premultipliedAlpha".into(), &false.into());

        let context = canvas
            .get_context_with_context_options("webgl2", &attrs)
            .map_err(|e| format!("webgl2 context error: {e:?}"))?
            .ok_or_else(|| "webgl2 context unavailable".to_string())?;
        let gl: Gl = context
            .dyn_into()
            .map_err(|_| "failed to cast WebGl2RenderingContext".to_string())?;

        let vs = compile_shader(&gl, Gl::VERTEX_SHADER, VERTEX_SHADER)?;
        let fs = compile_shader(&gl, Gl::FRAGMENT_SHADER, FRAGMENT_SHADER)?;
        let program = gl
            .create_program()
            .ok_or_else(|| "create_program failed".to_string())?;
        gl.attach_shader(&program, &vs);
        gl.attach_shader(&program, &fs);
        gl.link_program(&program);
        gl.delete_shader(Some(&vs));
        gl.delete_shader(Some(&fs));
        if !gl
            .get_program_parameter(&program, Gl::LINK_STATUS)
            .as_bool()
            .unwrap_or(false)
        {
            let log = gl.get_program_info_log(&program).unwrap_or_default();
            gl.delete_program(Some(&program));
            return Err(format!("shader link error: {log}"));
        }

        let u_viewport = gl
            .get_uniform_location(&program, "u_viewport")
            .ok_or("missing u_viewport")?;
        let u_dst = gl
            .get_uniform_location(&program, "u_dst")
            .ok_or("missing u_dst")?;
        let u_uv = gl
            .get_uniform_location(&program, "u_uv")
            .ok_or("missing u_uv")?;
        let u_pivot = gl
            .get_uniform_location(&program, "u_pivot")
            .ok_or("missing u_pivot")?;
        let u_rot = gl
            .get_uniform_location(&program, "u_rot")
            .ok_or("missing u_rot")?;
        let u_use_tex = gl
            .get_uniform_location(&program, "u_use_tex")
            .ok_or("missing u_use_tex")?;
        let u_color = gl
            .get_uniform_location(&program, "u_color")
            .ok_or("missing u_color")?;
        let u_brightness = gl
            .get_uniform_location(&program, "u_brightness")
            .ok_or("missing u_brightness")?;
        let u_tex = gl
            .get_uniform_location(&program, "u_tex")
            .ok_or("missing u_tex")?;

        let vao = gl
            .create_vertex_array()
            .ok_or_else(|| "create_vertex_array failed".to_string())?;
        let vbo = gl
            .create_buffer()
            .ok_or_else(|| "create_buffer failed".to_string())?;

        gl.bind_vertex_array(Some(&vao));
        gl.bind_buffer(Gl::ARRAY_BUFFER, Some(&vbo));
        let quad: [f32; 8] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let quad_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(quad.as_ptr() as *const u8, std::mem::size_of_val(&quad))
        };
        gl.buffer_data_with_u8_array(Gl::ARRAY_BUFFER, quad_bytes, Gl::STATIC_DRAW);
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_with_i32(0, 2, Gl::FLOAT, false, 0, 0);

        gl.use_program(Some(&program));
        gl.uniform1i(Some(&u_tex), 0);
        gl.uniform1f(Some(&u_brightness), 0.0);
        gl.uniform2f(Some(&u_viewport), w as f32, h as f32);
        gl.viewport(0, 0, w as i32, h as i32);
        gl.pixel_storei(Gl::UNPACK_ALIGNMENT, 1);

        Ok(Self {
            gl,
            program,
            vao,
            vbo,
            u_viewport,
            u_dst,
            u_uv,
            u_pivot,
            u_rot,
            u_use_tex,
            u_color,
            u_brightness,
            u_tex,
            brightness: 0.0,
            width: w,
            height: h,
            external_videos: HashMap::new(),
            context_lost: false,
        })
    }

    pub fn mark_context_lost(&mut self) {
        self.context_lost = true;
        self.external_videos.clear();
    }

    pub fn restore(&mut self, canvas: &OffscreenCanvas) -> Result<(), String> {
        let w = self.width;
        let h = self.height;
        self.context_lost = true;
        self.external_videos.clear();
        let restored = Self::new(canvas, w, h)?;
        *self = restored;
        Ok(())
    }

    pub fn upload_external_video_bitmap(
        &mut self,
        id: u32,
        bitmap: &ImageBitmap,
    ) -> Result<(), String> {
        if self.is_context_lost() {
            return Ok(());
        }
        let w = bitmap.width();
        let h = bitmap.height();
        if w == 0 || h == 0 {
            return Ok(());
        }
        self.gl.active_texture(Gl::TEXTURE0);
        self.gl.pixel_storei(Gl::UNPACK_FLIP_Y_WEBGL, 0);
        self.gl.pixel_storei(Gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL, 0);
        if let Some(tex) = self.external_videos.get_mut(&id) {
            self.gl.bind_texture(Gl::TEXTURE_2D, Some(&tex.handle));
            if tex.width == w && tex.height == h {
                self.gl
                    .tex_sub_image_2d_with_i32_and_i32_and_u32_and_type_and_image_bitmap(
                        Gl::TEXTURE_2D,
                        0,
                        0,
                        0,
                        w as i32,
                        h as i32,
                        Gl::RGBA,
                        Gl::UNSIGNED_BYTE,
                        bitmap,
                    )
                    .map_err(|e| format!("video tex_sub_image_2d failed: {e:?}"))?;
            } else {
                self.gl
                    .tex_image_2d_with_u32_and_u32_and_image_bitmap(
                        Gl::TEXTURE_2D,
                        0,
                        Gl::RGBA as i32,
                        Gl::RGBA,
                        Gl::UNSIGNED_BYTE,
                        bitmap,
                    )
                    .map_err(|e| format!("video tex_image_2d resize failed: {e:?}"))?;
                tex.width = w;
                tex.height = h;
            }
            return Ok(());
        }
        let handle = self
            .gl
            .create_texture()
            .ok_or_else(|| "create_texture failed for video".to_string())?;
        self.gl.bind_texture(Gl::TEXTURE_2D, Some(&handle));
        self.gl
            .tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_MIN_FILTER, Gl::LINEAR as i32);
        self.gl
            .tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_MAG_FILTER, Gl::LINEAR as i32);
        self.gl.tex_parameteri(
            Gl::TEXTURE_2D,
            Gl::TEXTURE_WRAP_S,
            Gl::CLAMP_TO_EDGE as i32,
        );
        self.gl.tex_parameteri(
            Gl::TEXTURE_2D,
            Gl::TEXTURE_WRAP_T,
            Gl::CLAMP_TO_EDGE as i32,
        );
        if let Err(e) = self.gl.tex_image_2d_with_u32_and_u32_and_image_bitmap(
            Gl::TEXTURE_2D,
            0,
            Gl::RGBA as i32,
            Gl::RGBA,
            Gl::UNSIGNED_BYTE,
            bitmap,
        ) {
            self.gl.delete_texture(Some(&handle));
            return Err(format!("video tex_image_2d failed: {e:?}"));
        }
        self.external_videos.insert(
            id,
            GlTexture {
                handle,
                width: w,
                height: h,
            },
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_handle(
        &self,
        handle: &WebGlTexture,
        tex_w: u32,
        tex_h: u32,
        src: Option<Rect>,
        dst: Rect,
        alpha: u8,
        color_mod: [u8; 3],
        blend: Blend,
        flip_h: bool,
        flip_v: bool,
        angle_rad: f32,
        pivot_xy: [f32; 2],
    ) {
        if self.is_context_lost() || dst.w <= 0.0 || dst.h <= 0.0 || tex_w == 0 || tex_h == 0 {
            return;
        }
        let (mut u0, mut v0, mut uw, mut vh) = match src {
            Some(r) => (
                r.x / tex_w as f32,
                r.y / tex_h as f32,
                r.w / tex_w as f32,
                r.h / tex_h as f32,
            ),
            None => (0.0, 0.0, 1.0, 1.0),
        };
        if flip_h {
            u0 += uw;
            uw = -uw;
        }
        if flip_v {
            v0 += vh;
            vh = -vh;
        }
        let (sin_a, cos_a) = if angle_rad.abs() > 1e-6 {
            angle_rad.sin_cos()
        } else {
            (0.0, 1.0)
        };
        self.apply_blend(blend);
        self.gl.use_program(Some(&self.program));
        self.gl.bind_vertex_array(Some(&self.vao));
        self.gl.active_texture(Gl::TEXTURE0);
        self.gl.bind_texture(Gl::TEXTURE_2D, Some(handle));
        self.gl.uniform1i(Some(&self.u_tex), 0);
        self.gl
            .uniform2f(Some(&self.u_viewport), self.width as f32, self.height as f32);
        self.gl
            .uniform4f(Some(&self.u_dst), dst.x, dst.y, dst.w, dst.h);
        self.gl.uniform4f(Some(&self.u_uv), u0, v0, uw, vh);
        self.gl
            .uniform2f(Some(&self.u_pivot), pivot_xy[0], pivot_xy[1]);
        self.gl.uniform2f(Some(&self.u_rot), cos_a, sin_a);
        self.gl.uniform1f(Some(&self.u_use_tex), 1.0);
        self.gl.uniform1f(Some(&self.u_brightness), self.brightness);
        self.gl.uniform4f(
            Some(&self.u_color),
            f32::from(color_mod[0]) / 255.0,
            f32::from(color_mod[1]) / 255.0,
            f32::from(color_mod[2]) / 255.0,
            f32::from(alpha) / 255.0,
        );
        self.gl.draw_arrays(Gl::TRIANGLE_STRIP, 0, 4);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        self.width = w;
        self.height = h;
        if self.is_context_lost() {
            return;
        }
        self.gl.viewport(0, 0, w as i32, h as i32);
        self.gl.use_program(Some(&self.program));
        self.gl
            .uniform2f(Some(&self.u_viewport), w as f32, h as f32);
    }

    fn apply_blend(&self, blend: Blend) {
        match blend {
            Blend::Blend => {
                self.gl.enable(Gl::BLEND);
                self.gl.blend_func_separate(
                    Gl::SRC_ALPHA,
                    Gl::ONE_MINUS_SRC_ALPHA,
                    Gl::ONE,
                    Gl::ONE_MINUS_SRC_ALPHA,
                );
            }
            Blend::None => {
                self.gl.disable(Gl::BLEND);
            }
        }
    }
}

impl Drop for WebGl2Backend {
    fn drop(&mut self) {
        if self.context_lost || self.gl.is_context_lost() {
            self.external_videos.clear();
            return;
        }
        for (_, tex) in self.external_videos.drain() {
            self.gl.delete_texture(Some(&tex.handle));
        }
        self.gl.delete_buffer(Some(&self.vbo));
        self.gl.delete_vertex_array(Some(&self.vao));
        self.gl.delete_program(Some(&self.program));
    }
}

impl RenderBackend for WebGl2Backend {
    type Tex = GlTexture;

    fn is_context_lost(&self) -> bool {
        self.context_lost || self.gl.is_context_lost()
    }

    fn create_texture(
        &mut self,
        w: u32,
        h: u32,
        rgba: &[u8],
        filter: Filter,
    ) -> Result<Self::Tex, String> {
        if self.is_context_lost() {
            return Err("webgl2 context lost".into());
        }
        if w == 0 || h == 0 {
            return Err("empty texture dimensions".into());
        }
        let expected = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or("texture size overflow")?;
        if rgba.len() < expected {
            return Err("texture RGBA buffer shorter than dimensions".into());
        }
        let handle = self
            .gl
            .create_texture()
            .ok_or_else(|| "create_texture failed".to_string())?;
        self.gl.active_texture(Gl::TEXTURE0);
        self.gl.bind_texture(Gl::TEXTURE_2D, Some(&handle));
        let gl_filter = match filter {
            Filter::Linear => Gl::LINEAR as i32,
            Filter::Nearest => Gl::NEAREST as i32,
        };
        self.gl
            .tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_MIN_FILTER, gl_filter);
        self.gl
            .tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_MAG_FILTER, gl_filter);
        self.gl.tex_parameteri(
            Gl::TEXTURE_2D,
            Gl::TEXTURE_WRAP_S,
            Gl::CLAMP_TO_EDGE as i32,
        );
        self.gl.tex_parameteri(
            Gl::TEXTURE_2D,
            Gl::TEXTURE_WRAP_T,
            Gl::CLAMP_TO_EDGE as i32,
        );
        self.gl.pixel_storei(Gl::UNPACK_ALIGNMENT, 1);
        self.gl
            .tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_u8_array_and_src_offset(
                Gl::TEXTURE_2D,
                0,
                Gl::RGBA8 as i32,
                w as i32,
                h as i32,
                0,
                Gl::RGBA,
                Gl::UNSIGNED_BYTE,
                &rgba[..expected],
                0,
            )
            .map_err(|e| format!("tex_image_2d failed: {e:?}"))?;
        Ok(GlTexture {
            handle,
            width: w,
            height: h,
        })
    }

    fn update_texture(
        &mut self,
        tex: &mut Self::Tex,
        w: u32,
        h: u32,
        rgba: &[u8],
    ) -> Result<(), String> {
        if self.is_context_lost() {
            return Err("webgl2 context lost".into());
        }
        let expected = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or("texture size overflow")?;
        if rgba.len() < expected {
            return Err("texture update buffer too small".into());
        }
        self.gl.active_texture(Gl::TEXTURE0);
        self.gl.bind_texture(Gl::TEXTURE_2D, Some(&tex.handle));
        self.gl.pixel_storei(Gl::UNPACK_ALIGNMENT, 1);
        if tex.width == w && tex.height == h {
            self.gl
                .tex_sub_image_2d_with_i32_and_i32_and_u32_and_type_and_u8_array_and_src_offset(
                    Gl::TEXTURE_2D,
                    0,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    Gl::RGBA,
                    Gl::UNSIGNED_BYTE,
                    &rgba[..expected],
                    0,
                )
                .map_err(|e| format!("tex_sub_image_2d failed: {e:?}"))?;
        } else {
            self.gl
                .tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_u8_array_and_src_offset(
                    Gl::TEXTURE_2D,
                    0,
                    Gl::RGBA8 as i32,
                    w as i32,
                    h as i32,
                    0,
                    Gl::RGBA,
                    Gl::UNSIGNED_BYTE,
                    &rgba[..expected],
                    0,
                )
                .map_err(|e| format!("tex_image_2d resize failed: {e:?}"))?;
            tex.width = w;
            tex.height = h;
        }
        Ok(())
    }

    fn texture_size(&self, tex: &Self::Tex) -> (u32, u32) {
        (tex.width, tex.height)
    }

    fn destroy_texture(&mut self, tex: Self::Tex) {
        if !self.is_context_lost() {
            self.gl.delete_texture(Some(&tex.handle));
        }
    }

    fn clear(&mut self, color: Color) {
        if self.is_context_lost() {
            return;
        }
        self.gl.disable(Gl::SCISSOR_TEST);
        self.gl.clear_color(
            f32::from(color.r) / 255.0,
            f32::from(color.g) / 255.0,
            f32::from(color.b) / 255.0,
            f32::from(color.a) / 255.0,
        );
        self.gl.clear(Gl::COLOR_BUFFER_BIT);
    }

    fn fill_rect(&mut self, rect: Rect, color: Color, blend: Blend) {
        if self.is_context_lost() || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        self.apply_blend(blend);
        self.gl.use_program(Some(&self.program));
        self.gl.bind_vertex_array(Some(&self.vao));
        self.gl
            .uniform2f(Some(&self.u_viewport), self.width as f32, self.height as f32);
        self.gl
            .uniform4f(Some(&self.u_dst), rect.x, rect.y, rect.w, rect.h);
        self.gl.uniform4f(Some(&self.u_uv), 0.0, 0.0, 1.0, 1.0);
        self.gl.uniform2f(Some(&self.u_pivot), 0.0, 0.0);
        self.gl.uniform2f(Some(&self.u_rot), 1.0, 0.0);
        self.gl.uniform1f(Some(&self.u_use_tex), 0.0);
        self.gl.uniform4f(
            Some(&self.u_color),
            f32::from(color.r) / 255.0,
            f32::from(color.g) / 255.0,
            f32::from(color.b) / 255.0,
            f32::from(color.a) / 255.0,
        );
        self.gl.draw_arrays(Gl::TRIANGLE_STRIP, 0, 4);
    }

    fn blit(
        &mut self,
        tex: &Self::Tex,
        src: Option<Rect>,
        dst: Rect,
        alpha: u8,
        color_mod: [u8; 3],
        blend: Blend,
    ) {
        self.blit_flipped(tex, src, dst, alpha, color_mod, blend, false, false);
    }

    fn blit_flipped(
        &mut self,
        tex: &Self::Tex,
        src: Option<Rect>,
        dst: Rect,
        alpha: u8,
        color_mod: [u8; 3],
        blend: Blend,
        flip_h: bool,
        flip_v: bool,
    ) {
        self.blit_handle(
            &tex.handle,
            tex.width,
            tex.height,
            src,
            dst,
            alpha,
            color_mod,
            blend,
            flip_h,
            flip_v,
            0.0,
            [0.0, 0.0],
        );
    }

    fn blit_transformed(
        &mut self,
        tex: &Self::Tex,
        src: Option<Rect>,
        dst: Rect,
        alpha: u8,
        color_mod: [u8; 3],
        blend: Blend,
        flip_h: bool,
        flip_v: bool,
        angle_rad: f32,
        pivot_xy: [f32; 2],
    ) {
        self.blit_handle(
            &tex.handle,
            tex.width,
            tex.height,
            src,
            dst,
            alpha,
            color_mod,
            blend,
            flip_h,
            flip_v,
            angle_rad,
            pivot_xy,
        );
    }

    fn blit_external_video(
        &mut self,
        id: u32,
        dst: Rect,
        alpha: u8,
        color_mod: [u8; 3],
        blend: Blend,
        flip_h: bool,
        flip_v: bool,
    ) -> bool {
        let Some(tex) = self.external_videos.get(&id) else {
            return false;
        };
        self.blit_handle(
            &tex.handle,
            tex.width,
            tex.height,
            None,
            dst,
            alpha,
            color_mod,
            blend,
            flip_h,
            flip_v,
            0.0,
            [0.0, 0.0],
        );
        true
    }

    fn destroy_external_video(&mut self, id: u32) {
        if let Some(tex) = self.external_videos.remove(&id)
            && !self.is_context_lost()
        {
            self.gl.delete_texture(Some(&tex.handle));
        }
    }

    fn destroy_all_external_videos(&mut self) {
        let lost = self.is_context_lost();
        for (_, tex) in self.external_videos.drain() {
            if !lost {
                self.gl.delete_texture(Some(&tex.handle));
            }
        }
    }

    fn set_clip(&mut self, rect: Option<Rect>) {
        if self.is_context_lost() {
            return;
        }
        match rect {
            Some(r) => {
                let x = r.x.floor() as i32;
                let y_top = r.y.floor() as i32;
                let x2 = (r.x + r.w).ceil() as i32;
                let y2 = (r.y + r.h).ceil() as i32;
                let w = (x2 - x).max(0);
                let h = (y2 - y_top).max(0);
                let gl_y = (self.height as i32) - y2;
                self.gl.enable(Gl::SCISSOR_TEST);
                self.gl.scissor(x, gl_y, w, h);
            }
            None => {
                self.gl.disable(Gl::SCISSOR_TEST);
            }
        }
    }

    fn set_brightness(&mut self, brightness: f32) {
        self.brightness = if brightness.is_finite() {
            brightness.clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }

    fn read_pixels(&mut self, w: u32, h: u32) -> Option<Vec<u8>> {
        if self.is_context_lost() {
            return None;
        }
        let w = w.min(self.width);
        let h = h.min(self.height);
        if w == 0 || h == 0 {
            return None;
        }
        let row_bytes = (w as usize).checked_mul(4)?;
        let total = row_bytes.checked_mul(h as usize)?;
        let mut flipped = vec![0u8; total];
        self.gl
            .read_pixels_with_opt_u8_array(
                0,
                0,
                w as i32,
                h as i32,
                Gl::RGBA,
                Gl::UNSIGNED_BYTE,
                Some(&mut flipped),
            )
            .ok()?;
        let mut top_down = vec![0u8; total];
        for y in 0..h as usize {
            let src_y = h as usize - 1 - y;
            top_down[y * row_bytes..(y + 1) * row_bytes]
                .copy_from_slice(&flipped[src_y * row_bytes..(src_y + 1) * row_bytes]);
        }
        Some(top_down)
    }
}

fn compile_shader(gl: &Gl, kind: u32, src: &str) -> Result<WebGlShader, String> {
    let shader = gl
        .create_shader(kind)
        .ok_or_else(|| "create_shader failed".to_string())?;
    gl.shader_source(&shader, src);
    gl.compile_shader(&shader);
    if !gl
        .get_shader_parameter(&shader, Gl::COMPILE_STATUS)
        .as_bool()
        .unwrap_or(false)
    {
        let log = gl.get_shader_info_log(&shader).unwrap_or_default();
        gl.delete_shader(Some(&shader));
        return Err(format!("shader compile error: {log}"));
    }
    Ok(shader)
}
