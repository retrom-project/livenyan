//! Backend-agnostic 2D LiveMaker scene/menu renderer and host-driven session controller.

mod menu;
mod scene;
pub mod session;

pub use session::{HostEvent, InputEvent, WebSession};

use crate::lft::PixelFontCatalog;
use crate::text::{FontCacheKey, TextRenderer};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 2D floating-point rectangle in logical game coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

/// 8-bit RGBA color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const BLACK: Self = Self::rgb(0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// Alpha blending mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blend {
    Blend,
    None,
}

/// Texture sampling filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Linear,
    Nearest,
}

/// Minimal 2D rendering surface implemented by WebGL2 (browser) or mock/software (tests).
pub trait RenderBackend {
    type Tex;

    fn create_texture(
        &mut self,
        w: u32,
        h: u32,
        rgba: &[u8],
        filter: Filter,
    ) -> Result<Self::Tex, String>;

    fn update_texture(
        &mut self,
        tex: &mut Self::Tex,
        w: u32,
        h: u32,
        rgba: &[u8],
    ) -> Result<(), String>;

    fn texture_size(&self, tex: &Self::Tex) -> (u32, u32);

    fn destroy_texture(&mut self, tex: Self::Tex);

    fn clear(&mut self, color: Color);

    fn fill_rect(&mut self, rect: Rect, color: Color, blend: Blend);

    fn blit(
        &mut self,
        tex: &Self::Tex,
        src: Option<Rect>,
        dst: Rect,
        alpha: u8,
        color_mod: [u8; 3],
        blend: Blend,
    );

    /// Blits a texture with optional horizontal/vertical mirroring.
    #[allow(clippy::too_many_arguments)]
    fn blit_flipped(
        &mut self,
        tex: &Self::Tex,
        src: Option<Rect>,
        dst: Rect,
        alpha: u8,
        color_mod: [u8; 3],
        blend: Blend,
        _flip_h: bool,
        _flip_v: bool,
    ) {
        self.blit(tex, src, dst, alpha, color_mod, blend);
    }

    /// Blits a texture with optional mirroring and rotation (`angle_rad` clockwise around `pivot_xy`).
    #[allow(clippy::too_many_arguments)]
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
        _angle_rad: f32,
        _pivot_xy: [f32; 2],
    ) {
        self.blit_flipped(tex, src, dst, alpha, color_mod, blend, flip_h, flip_v);
    }

    /// Sets or clears the active scissor clip rectangle in logical coordinates.
    fn set_clip(&mut self, _rect: Option<Rect>) {}

    /// Sets the subtractive/additive brightness offset (`[-1.0, +1.0]`, mapping LiveMaker
    /// `Prop::BRIGHTNESS` in `[-255, +255]`) applied to subsequent textured blits.
    fn set_brightness(&mut self, _brightness: f32) {}

    /// Blits a host-uploaded external video texture (browser `<video>` frame) at scene layer order.
    #[allow(clippy::too_many_arguments)]
    fn blit_external_video(
        &mut self,
        _id: u32,
        _dst: Rect,
        _alpha: u8,
        _color_mod: [u8; 3],
        _blend: Blend,
        _flip_h: bool,
        _flip_v: bool,
    ) -> bool {
        false
    }

    /// Destroys a single host-uploaded external video texture if present.
    fn destroy_external_video(&mut self, _id: u32) {}

    /// Destroys all host-uploaded external video textures.
    fn destroy_all_external_videos(&mut self) {}

    /// Reports whether the underlying GPU context is currently lost and cannot draw or read back.
    fn is_context_lost(&self) -> bool {
        false
    }

    /// Captures the current rendered logical frame as top-down RGBA8 (`w * h * 4` bytes).
    fn read_pixels(&mut self, w: u32, h: u32) -> Option<Vec<u8>>;
}

pub(crate) const IMAGE_TEXTURE_CACHE_LIMIT_BYTES: usize = 128 * 1024 * 1024;

pub(crate) struct ImageTextureCacheEntry {
    pub(crate) bytes: usize,
    pub(crate) last_used: u64,
    /// Pointer identity for `mem:`/`save:` VFS images so overwrites invalidate stale textures.
    pub(crate) vfs_ptr: usize,
}

pub(crate) struct MenuCache<T> {
    pub(crate) name: String,
    pub(crate) choices: Vec<String>,
    pub(crate) font_family: String,
    pub(crate) style: Vec<i64>,
    pub(crate) textures: Vec<Option<T>>,
    pub(crate) rows: Vec<Rect>,
}

pub(crate) struct GfxState<T> {
    pub(crate) images: HashMap<String, (T, u32, u32)>,
    pub(crate) image_texture_cache: HashMap<String, ImageTextureCacheEntry>,
    pub(crate) image_texture_cache_clock: u64,
    pub(crate) image_texture_used_this_frame: HashSet<String>,
    pub(crate) video_textures: HashMap<String, (T, u64, u64, u32, u32)>,
    pub(crate) texts: HashMap<String, (u64, usize, T)>,
    pub(crate) menu_animation_starts: HashMap<String, f64>,
    pub(crate) menu_fonts: HashMap<FontCacheKey, Option<TextRenderer>>,
    pub(crate) pixel_fonts: Arc<PixelFontCatalog>,
    pub(crate) animation_delays: HashMap<String, Vec<u32>>,
    pub(crate) menu: Option<MenuCache<T>>,
}

impl<T> GfxState<T> {
    pub(crate) fn new(pixel_fonts: Arc<PixelFontCatalog>) -> Self {
        Self {
            images: HashMap::new(),
            image_texture_cache: HashMap::new(),
            image_texture_cache_clock: 0,
            image_texture_used_this_frame: HashSet::new(),
            video_textures: HashMap::new(),
            texts: HashMap::new(),
            menu_animation_starts: HashMap::new(),
            menu_fonts: HashMap::new(),
            pixel_fonts,
            animation_delays: HashMap::new(),
            menu: None,
        }
    }

    pub(crate) fn destroy_all<B: RenderBackend<Tex = T>>(&mut self, backend: &mut B) {
        for (_, (tex, _, _)) in self.images.drain() {
            backend.destroy_texture(tex);
        }
        self.image_texture_cache.clear();
        self.image_texture_used_this_frame.clear();
        self.animation_delays.clear();
        for (_, (tex, _, _, _, _)) in self.video_textures.drain() {
            backend.destroy_texture(tex);
        }
        for (_, (_, _, tex)) in self.texts.drain() {
            backend.destroy_texture(tex);
        }
        if let Some(menu) = self.menu.take() {
            for tex in menu.textures.into_iter().flatten() {
                backend.destroy_texture(tex);
            }
        }
    }
}
