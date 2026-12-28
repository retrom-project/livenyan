use super::{
    Blend, Color, Filter, GfxState, IMAGE_TEXTURE_CACHE_LIMIT_BYTES, ImageTextureCacheEntry, Rect,
    RenderBackend,
};
use crate::assets::{Asset, Assets, IMAGE_EXTS};
use crate::config::Config;
use crate::lsb::{Prop, expr::Value};
use crate::scene::{Kind, Obj, TextItem, brightness_uniform};
use crate::slider::{SliderPart, slider_size};
use crate::text::{FontCacheKey, TextRenderer, tcolor};
use crate::vm::Vm;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

fn touch_image_texture_source<T>(gfx: &mut GfxState<T>, key: &str) {
    gfx.image_texture_cache_clock = gfx.image_texture_cache_clock.saturating_add(1);
    let clock = gfx.image_texture_cache_clock;
    if let Some(entry) = gfx.image_texture_cache.get_mut(key) {
        entry.last_used = clock;
    }
    gfx.image_texture_used_this_frame.insert(key.to_string());
}

fn evict_image_source<B: RenderBackend>(
    backend: &mut B,
    gfx: &mut GfxState<B::Tex>,
    key: &str,
) {
    gfx.image_texture_cache.remove(key);
    gfx.animation_delays.remove(key);
    let prefix = format!("{key}#");
    let to_remove: Vec<String> = gfx
        .images
        .keys()
        .filter(|k| k.as_str() == key || k.starts_with(&prefix))
        .cloned()
        .collect();
    for k in to_remove {
        if let Some((tex, _, _)) = gfx.images.remove(&k) {
            backend.destroy_texture(tex);
        }
    }
}

fn make_image_texture_cache_room<B: RenderBackend>(
    backend: &mut B,
    gfx: &mut GfxState<B::Tex>,
    incoming_bytes: usize,
    incoming_key: &str,
) {
    let mut total: usize = gfx.image_texture_cache.values().map(|e| e.bytes).sum();
    if total.saturating_add(incoming_bytes) <= IMAGE_TEXTURE_CACHE_LIMIT_BYTES {
        return;
    }
    let mut victims: Vec<(u64, String, usize)> = gfx
        .image_texture_cache
        .iter()
        .filter(|(k, _)| {
            k.as_str() != incoming_key && !gfx.image_texture_used_this_frame.contains(k.as_str())
        })
        .map(|(k, e)| (e.last_used, k.clone(), e.bytes))
        .collect();
    victims.sort_by_key(|(last_used, _, _)| *last_used);
    for (_, key, bytes) in victims {
        if total.saturating_add(incoming_bytes) <= IMAGE_TEXTURE_CACHE_LIMIT_BYTES {
            break;
        }
        evict_image_source(backend, gfx, &key);
        total = total.saturating_sub(bytes);
    }
}

pub(crate) fn image_for<B: RenderBackend>(
    backend: &mut B,
    assets: &Assets,
    vm: &Vm,
    gfx: &mut GfxState<B::Tex>,
    src: &str,
    filter: Filter,
) -> Option<String> {
    // mem:/save: (SaveScreen / CopyFile) — detect overwrites via Arc pointer identity.
    if let Some(img) = vm.vfs_image(src) {
        let name = src.to_string();
        let ptr = Arc::as_ptr(&img) as usize;
        if gfx.images.contains_key(&name)
            && gfx
                .image_texture_cache
                .get(&name)
                .is_some_and(|e| e.vfs_ptr == ptr)
        {
            touch_image_texture_source(gfx, &name);
            return Some(name);
        }
        if gfx.images.contains_key(&name) {
            evict_image_source(backend, gfx, &name);
        }
        return upload_decoded_image(backend, gfx, &name, &img, filter, ptr);
    }
    let name = assets.data().resolve(src, IMAGE_EXTS)?;
    if gfx.images.contains_key(&name) {
        touch_image_texture_source(gfx, &name);
        return Some(name);
    }
    let Some(Asset::Image(img)) = assets.try_get(&name) else {
        return None;
    };
    upload_decoded_image(backend, gfx, &name, &img, filter, 0)
}

fn upload_decoded_image<B: RenderBackend>(
    backend: &mut B,
    gfx: &mut GfxState<B::Tex>,
    name: &str,
    img: &crate::gal::Image,
    filter: Filter,
    vfs_ptr: usize,
) -> Option<String> {
    let key = name.to_string();
    let pixels_per_frame = (img.w as usize)
        .saturating_mul(img.h as usize)
        .saturating_mul(4);
    let estimated_bytes = pixels_per_frame.saturating_mul(img.frames.len().saturating_add(1));
    make_image_texture_cache_room(backend, gfx, estimated_bytes, &key);
    gfx.animation_delays.insert(key.clone(), img.delays.clone());
    let tex = backend.create_texture(img.w, img.h, &img.rgba, filter).ok()?;
    let mut uploaded_bytes = pixels_per_frame;
    gfx.images.insert(key.clone(), (tex, img.w, img.h));
    for (i, frame) in img.frames.iter().enumerate() {
        match backend.create_texture(img.w, img.h, frame, filter) {
            Ok(texture) => {
                gfx.images
                    .insert(format!("{key}#{}", i + 1), (texture, img.w, img.h));
                uploaded_bytes = uploaded_bytes.saturating_add(pixels_per_frame);
            }
            Err(error) => {
                log::warn!("cannot cache GAL texture {key} frame {}: {error}", i + 1);
            }
        }
    }
    gfx.image_texture_cache_clock = gfx.image_texture_cache_clock.saturating_add(1);
    let last_used = gfx.image_texture_cache_clock;
    gfx.image_texture_cache.insert(
        key.clone(),
        ImageTextureCacheEntry {
            bytes: uploaded_bytes,
            last_used,
            vfs_ptr,
        },
    );
    gfx.image_texture_used_this_frame.insert(key.clone());
    Some(key)
}

pub(crate) fn gal_animation_frame(delays: &[u32], elapsed_ms: f64) -> Option<usize> {
    if delays.len() < 2 {
        return None;
    }
    let total: f64 = delays.iter().map(|delay| *delay as f64).sum();
    if total <= 0.0 {
        return None;
    }
    let position = elapsed_ms.max(0.0).rem_euclid(total);
    let mut elapsed = 0.0;
    delays.iter().position(|delay| {
        elapsed += *delay as f64;
        position < elapsed
    })
}

fn replace_text_texture<B: RenderBackend>(
    backend: &mut B,
    gfx: &mut GfxState<B::Tex>,
    key: String,
    rev: u64,
    extra: usize,
    tex: B::Tex,
) {
    if let Some((_, _, old)) = gfx.texts.insert(key, (rev, extra, tex)) {
        backend.destroy_texture(old);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_edit_text<B: RenderBackend>(
    backend: &mut B,
    gfx: &mut GfxState<B::Tex>,
    font: Option<&mut TextRenderer>,
    o: &Obj,
    alpha: u8,
    (x, y): (f64, f64),
    focused: bool,
    cfg: &Config,
    filter: Filter,
) {
    let Some(font) = font else {
        return;
    };
    let width = o.int(Prop::WIDTH, 0).max(1) as u32;
    let height = o.int(Prop::HEIGHT, 0).max(1) as u32;
    if let Some(bg) = o.get(Prop::COLOR).map(Value::as_int).filter(|c| *c >= 0) {
        let [r, g, b, _] = tcolor(bg, 255);
        backend.fill_rect(
            Rect::new(x as f32, y as f32, width as f32, height as f32),
            Color::rgba(r, g, b, alpha),
            Blend::Blend,
        );
    }
    let text = o.str(Prop::TEXT);
    let px = o
        .get(Prop::FONTHEIGHT)
        .map(Value::as_f64)
        .filter(|v| *v > 0.0)
        .unwrap_or(cfg.text.size as f64) as f32;
    let color = o
        .get(Prop::FONTCOLOR)
        .map(|v| tcolor(v.as_int(), 255))
        .unwrap_or(cfg.text.color);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (text.as_str(), px.to_bits(), color, width, height).hash(&mut hasher);
    let style = hasher.finish() as usize;
    let stale = gfx
        .texts
        .get(&o.name)
        .is_none_or(|(rev, extra, _)| *rev != 0 || *extra != style);
    if stale {
        let items: Vec<TextItem> = text
            .chars()
            .filter(|c| *c != '\r')
            .map(|c| {
                if c == '\n' {
                    TextItem::Newline
                } else {
                    TextItem::Char(c.to_string())
                }
            })
            .collect();
        let img = font.render(&items, width, height, px, color, false);
        if let Ok(texture) = backend.create_texture(img.w, img.h, &img.rgba, filter) {
            replace_text_texture(backend, gfx, o.name.clone(), 0, style, texture);
        }
    }
    if let Some((_, _, texture)) = gfx.texts.get(&o.name) {
        backend.blit(
            texture,
            None,
            Rect::new(x as f32, y as f32, width as f32, height as f32),
            alpha,
            [255, 255, 255],
            Blend::Blend,
        );
    }
    if focused {
        let caret_x = x as f32 + o.int(Prop::CARETX, 0).clamp(0, width as i64) as f32;
        let caret_h = (px * 1.2).min(height as f32).max(1.0);
        backend.fill_rect(
            Rect::new(caret_x, y as f32, 1.0, caret_h),
            Color::rgba(color[0], color[1], color[2], alpha),
            Blend::Blend,
        );
    }
}

/// Looks up a glyph's `(col, row)` cell in a `CGCaption` bitmap-font sprite sheet.
/// Supports both newline-delimited multi-row `MAPTEXT` tables and flat linear `MAPTEXT`
/// tables wrapping across `cols = sheet_w / glyph_w`.
fn cg_caption_glyph_cell(maptext: &str, ch: char, cols: u32) -> Option<(u32, u32)> {
    let norm = maptext.replace("\r\n", "\n").replace('\r', "\n");
    if norm.contains('\n') {
        for (row, line) in norm.split('\n').enumerate() {
            if let Some(col) = line.chars().position(|c| c == ch) {
                return Some((col as u32, row as u32));
            }
        }
        return None;
    }
    let idx = norm.chars().position(|c| c == ch)? as u32;
    let cols = cols.max(1);
    Some((idx % cols, idx / cols))
}

#[allow(clippy::too_many_arguments)]
fn draw_cg_caption<B: RenderBackend>(
    backend: &mut B,
    assets: &Assets,
    vm: &Vm,
    gfx: &mut GfxState<B::Tex>,
    o: &Obj,
    alpha: u8,
    (x, y): (f64, f64),
    filter: Filter,
) -> bool {
    let src = o.str(Prop::SOURCE);
    let gw = o.int(Prop::GLYPHWIDTH, 0).max(0) as u32;
    let gh = o.int(Prop::GLYPHHEIGHT, 0).max(0) as u32;
    let is_cg_caption = o.layer_type == crate::scene::LayerType::CgLabel as u8
        || (!src.is_empty() && gw > 0 && gh > 0);
    if !is_cg_caption || src.is_empty() || gw == 0 || gh == 0 {
        return false;
    }
    let raw_text = o.str(Prop::TEXT);
    if raw_text.is_empty() {
        return true;
    }
    let key = image_for(backend, assets, vm, gfx, &src, filter).or_else(|| {
        let trimmed = src.trim_start_matches(['\\', '/']);
        if !trimmed.starts_with("グラフィック\\") && !trimmed.starts_with("グラフィック/") {
            image_for(
                backend,
                assets,
                vm,
                gfx,
                &format!("グラフィック\\{trimmed}"),
                filter,
            )
        } else {
            None
        }
    });
    let Some(key) = key else {
        return true;
    };
    let Some((texture, sheet_w, sheet_h)) = gfx.images.get(&key) else {
        return true;
    };
    let maptext = o.str(Prop::MAPTEXT);
    let cols = (*sheet_w / gw).max(1);
    let line_space = o.int(Prop::LINESPACE, 0).max(0) as f64;
    let align = o.int(Prop::HALIGN, 0).clamp(0, 2) as u8;
    let explicit_w = o.int(Prop::WIDTH, 0).max(0) as f64;
    let normalized = raw_text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let max_line_w = lines
        .iter()
        .map(|l| l.chars().count() as f64 * f64::from(gw))
        .fold(0.0f64, f64::max);
    let box_w = if explicit_w > 0.0 {
        explicit_w
    } else {
        max_line_w
    };
    let brightness = brightness_uniform(o.int(Prop::BRIGHTNESS, 0));
    backend.set_brightness(brightness);
    for (li, line) in lines.iter().enumerate() {
        let line_w = line.chars().count() as f64 * f64::from(gw);
        let line_x = match align {
            1 => x + (box_w - line_w) * 0.5,
            2 => x + (box_w - line_w),
            _ => x,
        };
        let line_y = y + li as f64 * (f64::from(gh) + line_space);
        for (ci, ch) in line.chars().enumerate() {
            let Some((col, row)) = cg_caption_glyph_cell(&maptext, ch, cols) else {
                continue;
            };
            let sx = col.saturating_mul(gw);
            let sy = row.saturating_mul(gh);
            if sx.saturating_add(gw) > *sheet_w || sy.saturating_add(gh) > *sheet_h {
                continue;
            }
            backend.blit(
                texture,
                Some(Rect::new(sx as f32, sy as f32, gw as f32, gh as f32)),
                Rect::new(
                    (line_x + ci as f64 * f64::from(gw)) as f32,
                    line_y as f32,
                    gw as f32,
                    gh as f32,
                ),
                alpha,
                [255, 255, 255],
                Blend::Blend,
            );
        }
    }
    backend.set_brightness(0.0);
    true
}

#[allow(clippy::too_many_arguments)]
fn draw_caption_text<B: RenderBackend>(
    backend: &mut B,
    assets: &Assets,
    vm: &Vm,
    gfx: &mut GfxState<B::Tex>,
    font: Option<&mut TextRenderer>,
    o: &Obj,
    alpha: u8,
    (x, y): (f64, f64),
    (lw, _lh): (u32, u32),
    filter: Filter,
) {
    if draw_cg_caption(backend, assets, vm, gfx, o, alpha, (x, y), filter) {
        return;
    }
    let raw_text = o.str(Prop::TEXT);
    if raw_text.is_empty() {
        return;
    }
    let text = crate::text::prepare_display_text(&raw_text);
    let family = o.str(Prop::FONTNAME);
    let width = o.int(Prop::WIDTH, 0).max(0) as u32;
    let height = o.int(Prop::HEIGHT, 0).max(0) as u32;
    let font_height = o
        .get(Prop::FONTHEIGHT)
        .map(Value::as_f64)
        .filter(|v| *v > 0.0)
        .unwrap_or(24.0) as f32;
    let line_space = o.int(Prop::LINESPACE, 0).max(0) as f32;
    let line_count = text.lines().count().max(1) as u32;
    // Delphi/LiveMaker TFont.Color defaults to clBlack (0) when FONTCOLOR is omitted.
    let font_color = tcolor(o.int(Prop::FONTCOLOR, 0x0000_0000), 255);
    let font_style = o.int(Prop::FONTSTYLE, 0).clamp(0, 15) as u8;
    let align = o.int(Prop::HALIGN, 0).clamp(0, 2) as u8;
    let shadow = o.get(Prop::FONTSHADOW).is_some_and(Value::truthy);
    let font_key = (!family.is_empty())
        .then(|| FontCacheKey::for_request(&family, font_height, font_style, &gfx.pixel_fonts));
    if let Some(key) = font_key.as_ref()
        && !gfx.menu_fonts.contains_key(key)
    {
        let loaded = TextRenderer::load_family_for_size(
            &family,
            font_height,
            font_style,
            &gfx.pixel_fonts,
            None,
        );
        gfx.menu_fonts.insert(key.clone(), loaded);
    }
    let mut selected = font_key
        .as_ref()
        .and_then(|key| gfx.menu_fonts.get_mut(key).and_then(Option::as_mut))
        .or(font);
    let measured_width = if width == 0 {
        selected.as_deref_mut().map(|renderer| {
            let px = renderer.size_for_cell_height(font_height);
            let italic_pad = if (font_style & 2) != 0 {
                (font_height * 0.25).ceil() as u32
            } else {
                0
            };
            text.lines()
                .map(|line| renderer.measure_text_width_raw_styled(line, px, font_style))
                .fold(0.0f32, f32::max)
                .ceil() as u32
                + italic_pad
        })
    } else {
        None
    };
    let bounds = (
        if width > 0 {
            width
        } else {
            measured_width
                .filter(|w| *w > 0)
                .map(|w| w.saturating_add(4).min(lw.max(1)))
                .unwrap_or_else(|| lw.saturating_sub(x.max(0.0) as u32).max(1))
        },
        if height > 0 {
            height
        } else {
            let step = (font_height + line_space).ceil().max(1.0) as u32;
            line_count.saturating_mul(step).saturating_add(6).max(1)
        },
    );
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (
        text.as_ref(),
        family.as_str(),
        bounds,
        font_height.to_bits(),
        line_space.to_bits(),
        font_color,
        align,
        shadow,
        font_style,
    )
        .hash(&mut hasher);
    let style = hasher.finish() as usize;
    let stale = gfx
        .texts
        .get(&o.name)
        .is_none_or(|(rev, extra, _)| *rev != o.text_rev || *extra != style);
    if stale {
        let items: Vec<TextItem> = text
            .chars()
            .filter(|c| *c != '\r')
            .map(|c| {
                if c == '\n' {
                    TextItem::Newline
                } else {
                    TextItem::Char(c.to_string())
                }
            })
            .collect();
        if let Some(renderer) = selected {
            let px = renderer.size_for_cell_height(font_height);
            let rendered = renderer.render_styled_raw(
                &items,
                bounds.0,
                bounds.1,
                px,
                line_space,
                font_color,
                font_style,
                shadow,
                [0, 0, 0, font_color[3] / 2 + 64],
                false,
                [0, 0, 0, 255],
                align,
                0,
                &std::collections::HashMap::new(),
            );
            if let Ok(texture) =
                backend.create_texture(rendered.w, rendered.h, &rendered.rgba, filter)
            {
                replace_text_texture(backend, gfx, o.name.clone(), o.text_rev, style, texture);
            }
        }
    }
    if let Some((_, _, texture)) = gfx.texts.get(&o.name) {
        backend.blit(
            texture,
            None,
            Rect::new(x as f32, y as f32, bounds.0 as f32, bounds.1 as f32),
            alpha,
            [255, 255, 255],
            Blend::Blend,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_message_text<B: RenderBackend>(
    backend: &mut B,
    assets: &Assets,
    gfx: &mut GfxState<B::Tex>,
    font: Option<&mut TextRenderer>,
    o: &Obj,
    alpha: u8,
    (x, y): (f64, f64),
    (lw, lh): (u32, u32),
    cfg: &Config,
    filter: Filter,
) {
    let Some(font) = font else {
        return;
    };
    let w = if o.int(Prop::WIDTH, 0) > 0 {
        o.int(Prop::WIDTH, 0) as u32
    } else {
        lw.saturating_sub(x.max(0.0) as u32)
    };
    let h = if o.int(Prop::HEIGHT, 0) > 0 {
        o.int(Prop::HEIGHT, 0) as u32
    } else {
        lh.saturating_sub(y.max(0.0) as u32)
    };
    if w == 0 || h == 0 || o.text.is_empty() {
        return;
    }
    let items = o.text.clone();
    let family = o.str(Prop::FONTNAME);
    let font_height = o
        .get(Prop::FONTHEIGHT)
        .map(|v| v.as_f64() as f32)
        .filter(|v| *v > 4.0)
        .unwrap_or(cfg.text.size);
    let line_space = o.int(Prop::LINESPACE, 0).max(0) as f32;
    let color = o
        .get(Prop::FONTCOLOR)
        .map(|v| tcolor(v.as_int(), 255))
        .unwrap_or(cfg.text.color);
    let shadow = o
        .get(Prop::FONTSHADOW)
        .map(Value::truthy)
        .unwrap_or(cfg.text.shadow);
    let shadow_color = o
        .get(Prop::FONTSHADOWCOLOR)
        .map(|v| tcolor(v.as_int(), 255))
        .unwrap_or([0, 0, 0, color[3] / 2 + 64]);
    let border = o.get(Prop::FONTBORDER).is_some_and(Value::truthy);
    let border_color = o
        .get(Prop::FONTBORDERCOLOR)
        .map(|v| tcolor(v.as_int(), 255))
        .unwrap_or([0, 0, 0, 255]);
    let font_style = o.int(Prop::FONTSTYLE, 0).clamp(0, 15) as u8;
    let font_key = (!family.is_empty())
        .then(|| FontCacheKey::for_request(&family, font_height, font_style, &gfx.pixel_fonts));
    if let Some(key) = font_key.as_ref()
        && !gfx.menu_fonts.contains_key(key)
    {
        let loaded = TextRenderer::load_family_for_size(
            &family,
            font_height,
            font_style,
            &gfx.pixel_fonts,
            None,
        );
        gfx.menu_fonts.insert(key.clone(), loaded);
    }
    let scroll_y = o.scroll_y;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (
        family.as_str(),
        font_height.to_bits(),
        line_space.to_bits(),
        color,
        font_style,
        shadow,
        shadow_color,
        border,
        border_color,
        scroll_y,
        w,
        h,
    )
        .hash(&mut hasher);
    let extra = hasher.finish() as usize;
    let stale = gfx
        .texts
        .get(&o.name)
        .is_none_or(|(rev, ex, _)| *rev != o.text_rev || *ex != extra);
    if stale {
        let images = items
            .iter()
            .filter_map(|item| match item {
                TextItem::Image { source, .. } => match assets.try_get(source) {
                    Some(Asset::Image(image)) => Some((source.clone(), image)),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let selected = font_key
            .as_ref()
            .and_then(|key| gfx.menu_fonts.get_mut(key).and_then(Option::as_mut));
        let renderer = selected.unwrap_or(font);
        let px = renderer.size_for_cell_height(font_height);
        let img = renderer.render_styled(
            &items,
            w,
            h,
            px,
            line_space,
            color,
            font_style,
            shadow,
            shadow_color,
            border,
            border_color,
            0,
            scroll_y,
            &images,
        );
        if let Ok(t) = backend.create_texture(img.w, img.h, &img.rgba, filter) {
            replace_text_texture(backend, gfx, o.name.clone(), o.text_rev, extra, t);
        }
    }
    if let Some((_, _, texture)) = gfx.texts.get(&o.name) {
        backend.blit(
            texture,
            None,
            Rect::new(x as f32, y as f32, w as f32, h as f32),
            alpha,
            [255, 255, 255],
            Blend::Blend,
        );
    }
}

fn intersect_rect(a: Rect, b: Rect) -> Rect {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = (a.x + a.w).min(b.x + b.w);
    let y2 = (a.y + a.h).min(b.y + b.h);
    Rect::new(x1, y1, (x2 - x1).max(0.0), (y2 - y1).max(0.0))
}

/// Computes the intersected visual bounding rect of all sized ancestors of `o`.
/// LiveMaker clips child components to their parent component's bounding rectangle.
fn ancestor_clip_rect(vm: &Vm, o: &Obj) -> Option<Rect> {
    let mut clip: Option<Rect> = None;
    let mut parent_name = o.str(Prop::PARENT);
    let mut guard = 0;
    while !parent_name.is_empty() && guard < 32 {
        let Some(po) = vm.scene.get(&parent_name) else {
            break;
        };
        let has_w = po.get(Prop::WIDTH).is_some() || po.get(Prop::ORIGWIDTH).is_some();
        let has_h = po.get(Prop::HEIGHT).is_some() || po.get(Prop::ORIGHEIGHT).is_some();
        if has_w && has_h {
            let pw = po.int(Prop::WIDTH, po.int(Prop::ORIGWIDTH, 0)).max(0) as f64;
            let ph = po.int(Prop::HEIGHT, po.int(Prop::ORIGHEIGHT, 0)).max(0) as f64;
            // Skipped/unprobed Movie or unloaded Image/Cinema parents have 0x0 (or placeholder 1x1)
            // size and must never scissor away their children (e.g. Title Screen over skipped WMV).
            // Only Box parents legitimately animate WIDTH/HEIGHT to 0 to collapse children.
            let unprobed_movie = po.kind == Kind::Movie && (pw <= 1.0 || ph <= 1.0);
            if unprobed_movie || (po.kind != Kind::Box && (pw <= 0.0 || ph <= 0.0)) {
                parent_name = po.str(Prop::PARENT);
                guard += 1;
                continue;
            }
            let (px, py, rw, rh) = vm.scene.placed_rect(po, pw, ph);
            let (qx, qy) = vm.quake_draw_offset(&po.name);
            let r = Rect::new((px + qx) as f32, (py + qy) as f32, rw as f32, rh as f32);
            clip = Some(match clip {
                Some(prev) => intersect_rect(prev, r),
                None => r,
            });
        }
        parent_name = po.str(Prop::PARENT);
        guard += 1;
    }
    clip
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_scene<B: RenderBackend>(
    backend: &mut B,
    assets: &Assets,
    vm: &mut Vm,
    ordered_objects: &[Obj],
    gfx: &mut GfxState<B::Tex>,
    mut font: Option<&mut TextRenderer>,
    cfg: &Config,
    filter: Filter,
    (lw, lh): (u32, u32),
    modal_menu: Option<(&str, &[String], usize)>,
) {
    gfx.image_texture_used_this_frame.clear();
    let mut sizes: Vec<(String, u32, u32)> = Vec::new();
    let mut active_menu_animations = HashSet::new();
    let mut drew_modal_menu = false;

    for o in ordered_objects {
        let (x0, y0) = vm.scene.abs_pos(o);
        let (qx, qy) = vm.quake_draw_offset(&o.name);
        let (x, y) = (x0 + qx, y0 + qy);
        let mut alpha = if o.is_cinema_component {
            255u8
        } else {
            o.int(Prop::ALPHA, 255).clamp(0, 255) as u8
        };
        if let Some(factor) = vm.wipe_alpha_factor(&o.name) {
            alpha = (f64::from(alpha) * factor).round().clamp(0.0, 255.0) as u8;
        }
        let (ow, oh) = (o.int(Prop::WIDTH, 0), o.int(Prop::HEIGHT, 0));
        let active_edit =
            o.kind == Kind::Edit && vm.active_edit_name().is_some_and(|name| name == o.name);
        if !vm.scene.effective_visible(o) && !active_edit {
            continue;
        }
        if alpha == 0 {
            continue;
        }
        let clip = ancestor_clip_rect(vm, o);
        if let Some(c) = clip
            && (c.w <= 0.0 || c.h <= 0.0)
        {
            continue;
        }
        backend.set_clip(clip);

        // LiveCinema (.lcm) playback
        if let Some((sprites, texts, movie_w, movie_h)) = vm.cinema(&o.name).map(|playback| {
            (
                playback.sprites_at(vm.now),
                playback.texts_at(vm.now),
                playback.movie.width,
                playback.movie.height,
            )
        }) {
            for sprite in sprites {
                let Some(key) = image_for(backend, assets, vm, gfx, &sprite.media, filter) else {
                    continue;
                };
                let frame = match assets.try_get(&key) {
                    Some(Asset::Image(image)) => {
                        gal_animation_frame(&image.delays, sprite.shown_ms)
                    }
                    _ => None,
                };
                let frame_key = frame
                    .filter(|frame| *frame > 0)
                    .map(|frame| format!("{key}#{frame}"))
                    .filter(|key| gfx.images.contains_key(key))
                    .unwrap_or(key);
                let Some((texture, iw, ih)) = gfx.images.get(&frame_key) else {
                    continue;
                };
                let width = *iw as f32 * sprite.scale_x;
                let height = *ih as f32 * sprite.scale_y;
                if width > 0.0 && height > 0.0 {
                    let sprite_alpha = ((u16::from(alpha) * u16::from(sprite.alpha)) / 255) as u8;
                    backend.blit(
                        texture,
                        None,
                        Rect::new(x as f32 + sprite.x, y as f32 + sprite.y, width, height),
                        sprite_alpha,
                        [255, 255, 255],
                        Blend::Blend,
                    );
                }
            }
            for (index, text) in texts.into_iter().enumerate() {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                (
                    text.value.as_str(),
                    text.font_height,
                    text.font_style,
                    text.color,
                    movie_w,
                    movie_h,
                )
                    .hash(&mut hasher);
                let style = hasher.finish() as usize;
                let key = format!("{}::lcm-text-{index}", o.name);
                let width = (movie_w as f32 - text.x.max(0.0)).ceil().max(1.0) as u32;
                let height = (movie_h as f32 - text.y.max(0.0))
                    .ceil()
                    .max(text.font_height as f32) as u32;
                let stale = gfx
                    .texts
                    .get(&key)
                    .is_none_or(|(revision, old_style, _)| *revision != 0 || *old_style != style);
                if stale
                    && let Some(renderer) = font.as_deref_mut()
                {
                    let px = renderer.size_for_cell_height(text.font_height as f32);
                    let items: Vec<TextItem> = text
                        .value
                        .chars()
                        .map(|c| TextItem::Char(c.to_string()))
                        .collect();
                    let rendered = renderer.render_styled(
                        &items,
                        width,
                        height,
                        px,
                        0.0,
                        tcolor(text.color as i64, 255),
                        text.font_style.clamp(0, 15) as u8,
                        false,
                        [0, 0, 0, 0],
                        false,
                        [0, 0, 0, 255],
                        0,
                        0,
                        &std::collections::HashMap::new(),
                    );
                    if let Ok(texture) =
                        backend.create_texture(rendered.w, rendered.h, &rendered.rgba, filter)
                    {
                        replace_text_texture(backend, gfx, key.clone(), 0, style, texture);
                    }
                }
                if let Some((_, _, texture)) = gfx.texts.get(&key) {
                    let text_alpha = ((u16::from(alpha) * u16::from(text.alpha)) / 255) as u8;
                    backend.blit(
                        texture,
                        None,
                        Rect::new(
                            x as f32 + text.x,
                            y as f32 + text.y,
                            width as f32,
                            height as f32,
                        ),
                        text_alpha,
                        [255, 255, 255],
                        Blend::Blend,
                    );
                }
            }
            continue;
        }

        match o.kind {
            Kind::Image | Kind::Button | Kind::Tile => {
                let src = if matches!(o.kind, Kind::Button | Kind::Image) {
                    let hover = o
                        .get(Prop::HOVERSOURCE)
                        .map(Value::as_str)
                        .unwrap_or_default();
                    if !hover.is_empty() && vm.is_hovered(&o.name) {
                        hover
                    } else {
                        o.str(Prop::SOURCE)
                    }
                } else {
                    o.str(Prop::SOURCE)
                };
                if src.is_empty() {
                    continue;
                }
                let Some(key) = image_for(backend, assets, vm, gfx, &src, filter) else {
                    continue;
                };
                let fkey = format!("{key}#{}", o.frame);
                let current_key = if o.frame > 0 && gfx.images.contains_key(&fkey) {
                    fkey
                } else {
                    key.clone()
                };
                let Some((_, iw, ih)) = gfx.images.get(&current_key) else {
                    continue;
                };
                let (iw, ih) = (*iw, *ih);
                if ow <= 0 || oh <= 0 {
                    sizes.push((o.name.clone(), iw, ih));
                }
                let clip_src = if o.kind != Kind::Tile {
                    o.clip_rect(iw, ih)
                } else {
                    None
                };
                let base_w = if let Some((_, _, cw, _)) = clip_src {
                    f64::from(cw)
                } else if ow > 0 {
                    ow as f64
                } else {
                    f64::from(iw)
                };
                let base_h = if let Some((_, _, _, ch)) = clip_src {
                    f64::from(ch)
                } else if oh > 0 {
                    oh as f64
                } else {
                    f64::from(ih)
                };
                let (x, y, dw, dh) = if o.kind == Kind::Tile {
                    (
                        x - o.int(Prop::OFFSETX, 0) as f64,
                        y - o.int(Prop::OFFSETY, 0) as f64,
                        base_w as f32,
                        base_h as f32,
                    )
                } else {
                    let (vx, vy, vw, vh) = vm.scene.placed_rect(o, base_w, base_h);
                    (vx + qx, vy + qy, vw as f32, vh as f32)
                };
                let flip_h = o.get(Prop::FLIPH).is_some_and(Value::truthy);
                let flip_v = o.get(Prop::FLIPV).is_some_and(Value::truthy);
                let angle_rad = if o.kind != Kind::Tile {
                    o.angle_rad() as f32
                } else {
                    0.0
                };
                let brightness = brightness_uniform(o.int(Prop::BRIGHTNESS, 0));
                if let Some((texture, _, _)) = gfx.images.get(&current_key) {
                    let color_mod = [255, 255, 255];
                    backend.set_brightness(brightness);
                    if o.kind == Kind::Tile {
                        let mut ty = 0.0;
                        while ty < dh {
                            let mut tx = 0.0;
                            while tx < dw {
                                let cw = (iw as f32).min(dw - tx);
                                let ch = (ih as f32).min(dh - ty);
                                backend.blit_flipped(
                                    texture,
                                    Some(Rect::new(0.0, 0.0, cw, ch)),
                                    Rect::new(x as f32 + tx, y as f32 + ty, cw, ch),
                                    alpha,
                                    color_mod,
                                    Blend::Blend,
                                    flip_h,
                                    flip_v,
                                );
                                tx += iw as f32;
                            }
                            ty += ih as f32;
                        }
                    } else {
                        let src_rect = clip_src.map(|(cl, ct, cw, ch)| Rect::new(cl, ct, cw, ch));
                        if angle_rad.abs() > 1e-6 {
                            // Pivot is XY中心座標 (OFFSETX/Y) which placed_rect aligns to abs_pos.
                            let (mut ax, mut ay) = vm.scene.abs_pos(o);
                            if o.get(Prop::POSZOOMED).is_some_and(Value::truthy) {
                                let (zx, zy) = o.zoom_xy();
                                ax *= zx;
                                ay *= zy;
                            }
                            backend.blit_transformed(
                                texture,
                                src_rect,
                                Rect::new(x as f32, y as f32, dw, dh),
                                alpha,
                                color_mod,
                                Blend::Blend,
                                flip_h,
                                flip_v,
                                angle_rad,
                                [(ax + qx) as f32, (ay + qy) as f32],
                            );
                        } else {
                            backend.blit_flipped(
                                texture,
                                src_rect,
                                Rect::new(x as f32, y as f32, dw, dh),
                                alpha,
                                color_mod,
                                Blend::Blend,
                                flip_h,
                                flip_v,
                            );
                        }
                    }
                    backend.set_brightness(0.0);
                }
                if o.kind == Kind::Button {
                    let raw_text = o.str(Prop::TEXT);
                    if !raw_text.is_empty()
                        && let Some(font) = font.as_deref_mut()
                    {
                        let text = crate::text::prepare_display_text(&raw_text);
                        let px = o
                            .get(Prop::FONTHEIGHT)
                            .map(Value::as_f64)
                            .filter(|v| *v > 0.0)
                            .unwrap_or(cfg.text.size as f64) as f32;
                        let color = o
                            .get(Prop::FONTCOLOR)
                            .map(|v| tcolor(v.as_int(), 255))
                            .unwrap_or(cfg.text.color);
                        let items: Vec<TextItem> = text
                            .chars()
                            .filter(|c| *c != '\r')
                            .map(|c| {
                                if c == '\n' {
                                    TextItem::Newline
                                } else {
                                    TextItem::Char(c.to_string())
                                }
                            })
                            .collect();
                        let text_width = font.measure_text_width_raw_styled(&text, px, 0).ceil().max(1.0);
                        let text_height = (px * 1.5).ceil().max(1.0);
                        let box_w = text_width.min(dw).max(1.0) as u32;
                        let box_h = text_height.min(dh).max(1.0) as u32;
                        let img = font.render_styled_raw(
                            &items,
                            box_w,
                            box_h,
                            px,
                            0.0,
                            color,
                            0,
                            false,
                            [0, 0, 0, color[3] / 2 + 64],
                            false,
                            [0, 0, 0, 255],
                            1,
                            0,
                            &std::collections::HashMap::new(),
                        );
                        if img.w > 0
                            && img.h > 0
                            && let Ok(texture) =
                                backend.create_texture(img.w, img.h, &img.rgba, filter)
                        {
                            let tx = x as f32 + (dw - box_w as f32) / 2.0;
                            let ty = y as f32 + (dh - box_h as f32) / 2.0;
                            backend.blit(
                                &texture,
                                None,
                                Rect::new(tx, ty, box_w as f32, box_h as f32),
                                alpha,
                                [255, 255, 255],
                                Blend::Blend,
                            );
                            backend.destroy_texture(texture);
                        }
                    }
                }
            }
            Kind::Slider => {
                let horizontal = o.int(Prop::ORIENTATION, 0) == 0;
                let bar_src = o.str(Prop::SOURCE);
                let thumb_src = o.str(Prop::THUMBSOURCE);
                let button_src = o.str(Prop::BUTTONSOURCE);
                let bar = (!bar_src.is_empty())
                    .then(|| image_for(backend, assets, vm, gfx, &bar_src, filter))
                    .flatten();
                let thumb = (!thumb_src.is_empty())
                    .then(|| image_for(backend, assets, vm, gfx, &thumb_src, filter))
                    .flatten();
                let buttons = (!button_src.is_empty())
                    .then(|| image_for(backend, assets, vm, gfx, &button_src, filter))
                    .flatten();
                let bar_size = bar
                    .as_ref()
                    .and_then(|key| gfx.images.get(key))
                    .map(|(_, w, h)| (*w, *h));
                let thumb_size = thumb
                    .as_ref()
                    .and_then(|key| gfx.images.get(key))
                    .map(|(_, w, h)| (*w, *h));
                let button_size = buttons
                    .as_ref()
                    .and_then(|key| gfx.images.get(key))
                    .map(|(_, w, h)| (*w, *h));
                let (bar_part, thumb_part, button_part) =
                    SliderPart::parts(bar_size, thumb_size, button_size, horizontal);
                let size = slider_size(ow, oh, horizontal, bar_part, thumb_part, button_part);
                let (width, height) = (size.width, size.height);
                if width == 0 || height == 0 {
                    continue;
                }
                let state = vm.slider_visual_state(&o.name);
                let min = o.int(Prop::MIN, 0) as f64;
                let max = o.int(Prop::MAX, 100) as f64;
                let value = o.int(Prop::VALUE, min as i64) as f64;
                let fraction = if max != min {
                    ((value - min) / (max - min)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if let Some(key) = &bar
                    && let Some((texture, _, _)) = gfx.images.get(key)
                    && let Some(part) = bar_part
                {
                    let (bar_w, bar_h) = part.cell_size;
                    let src = part.source_rect(0);
                    let destination = if horizontal {
                        Rect::new(
                            x as f32,
                            y as f32 + (height.saturating_sub(bar_h) / 2) as f32,
                            width as f32,
                            bar_h.min(height) as f32,
                        )
                    } else {
                        Rect::new(
                            x as f32 + (width.saturating_sub(bar_w) / 2) as f32,
                            y as f32,
                            bar_w.min(width) as f32,
                            height as f32,
                        )
                    };
                    backend.blit(
                        texture,
                        Some(Rect::new(src.0 as f32, src.1 as f32, src.2 as f32, src.3 as f32)),
                        destination,
                        alpha,
                        [255, 255, 255],
                        Blend::Blend,
                    );
                    if part.frames > 1 && fraction > 0.0 {
                        let filled = part.source_rect(1);
                        let fill_destination = if horizontal {
                            Rect::new(
                                x as f32,
                                destination.y,
                                width as f32 * fraction as f32,
                                destination.h,
                            )
                        } else {
                            let fill_height = height as f32 * fraction as f32;
                            Rect::new(
                                destination.x,
                                y as f32 + height as f32 - fill_height,
                                destination.w,
                                fill_height,
                            )
                        };
                        backend.blit(
                            texture,
                            Some(Rect::new(
                                filled.0 as f32,
                                filled.1 as f32,
                                filled.2 as f32,
                                filled.3 as f32,
                            )),
                            fill_destination,
                            alpha,
                            [255, 255, 255],
                            Blend::Blend,
                        );
                    }
                }
                if let Some(key) = &buttons
                    && let Some((texture, _, _)) = gfx.images.get(key)
                    && let Some(part) = button_part
                {
                    let states = (part.frames / 2).max(1);
                    let state = state.min(states - 1);
                    let second_state = if part.frames >= 2 {
                        states + state
                    } else {
                        state
                    };
                    let first_src = part.source_rect(state);
                    let second_src = part.source_rect(second_state);
                    let (cell_w, cell_h) = part.cell_size;
                    let (first_rect, second_rect) = if horizontal {
                        let by = y as f32 + (height.saturating_sub(cell_h) / 2) as f32;
                        (
                            Rect::new(x as f32, by, cell_w as f32, cell_h as f32),
                            Rect::new(
                                x as f32 + width.saturating_sub(cell_w) as f32,
                                by,
                                cell_w as f32,
                                cell_h as f32,
                            ),
                        )
                    } else {
                        let bx = x as f32 + (width.saturating_sub(cell_w) / 2) as f32;
                        (
                            Rect::new(bx, y as f32, cell_w as f32, cell_h as f32),
                            Rect::new(
                                bx,
                                y as f32 + height.saturating_sub(cell_h) as f32,
                                cell_w as f32,
                                cell_h as f32,
                            ),
                        )
                    };
                    backend.blit(
                        texture,
                        Some(Rect::new(
                            first_src.0 as f32,
                            first_src.1 as f32,
                            first_src.2 as f32,
                            first_src.3 as f32,
                        )),
                        first_rect,
                        alpha,
                        [255, 255, 255],
                        Blend::Blend,
                    );
                    backend.blit(
                        texture,
                        Some(Rect::new(
                            second_src.0 as f32,
                            second_src.1 as f32,
                            second_src.2 as f32,
                            second_src.3 as f32,
                        )),
                        second_rect,
                        alpha,
                        [255, 255, 255],
                        Blend::Blend,
                    );
                }
                if let Some(key) = &thumb
                    && let Some((texture, _, _)) = gfx.images.get(key)
                    && let Some(part) = thumb_part
                {
                    let source = part.source_rect(state.min(part.frames - 1));
                    let (tw, th) = part.cell_size;
                    let dst = if horizontal {
                        let button_extent = button_part.map(|part| part.cell_size.0).unwrap_or(0);
                        let travel = width
                            .saturating_sub(button_extent.saturating_mul(2).saturating_add(tw));
                        let thumb_x =
                            x as f32 + button_extent as f32 + (fraction * travel as f64) as f32;
                        let thumb_y = y as f32 + (height.saturating_sub(th) / 2) as f32;
                        Rect::new(thumb_x, thumb_y, tw as f32, th as f32)
                    } else {
                        let button_extent = button_part.map(|part| part.cell_size.1).unwrap_or(0);
                        let travel = height
                            .saturating_sub(button_extent.saturating_mul(2).saturating_add(th));
                        let thumb_x = x as f32 + (width.saturating_sub(tw) / 2) as f32;
                        let thumb_y =
                            y as f32 + button_extent as f32 + (fraction * travel as f64) as f32;
                        Rect::new(thumb_x, thumb_y, tw as f32, th as f32)
                    };
                    backend.blit(
                        texture,
                        Some(Rect::new(
                            source.0 as f32,
                            source.1 as f32,
                            source.2 as f32,
                            source.3 as f32,
                        )),
                        dst,
                        alpha,
                        [255, 255, 255],
                        Blend::Blend,
                    );
                }
                if ow <= 0 || oh <= 0 {
                    sizes.push((o.name.clone(), width, height));
                }
            }
            Kind::Box => {
                if ow <= 0 || oh <= 0 {
                    continue;
                }
                let bx = (x - o.int(Prop::OFFSETX, 0) as f64) as f32;
                let by = (y - o.int(Prop::OFFSETY, 0) as f64) as f32;
                let bw_rect = ow as f32;
                let bh_rect = oh as f32;
                let col = o.get(Prop::COLOR).map(|v| v.as_int());
                let fill = matches!(col, Some(c) if c >= 0 && c != 0x1FFF_FFFF);
                let border_w = o.int(Prop::BORDERWIDTH, 0).max(0) as f32;
                let border_col = o.get(Prop::BORDERCOLOR).map(|v| v.as_int());
                let has_border = border_w > 0.0
                    && !matches!(border_col, Some(c) if c < 0 || c == 0x1FFF_FFFF);
                let eff_bw = if has_border {
                    border_w.min(bw_rect / 2.0).min(bh_rect / 2.0)
                } else {
                    0.0
                };
                if fill {
                    let c = tcolor(col.unwrap(), alpha);
                    let iw = (bw_rect - eff_bw * 2.0).max(0.0);
                    let ih = (bh_rect - eff_bw * 2.0).max(0.0);
                    if iw > 0.0 && ih > 0.0 {
                        backend.fill_rect(
                            Rect::new(bx + eff_bw, by + eff_bw, iw, ih),
                            Color::rgba(c[0], c[1], c[2], c[3]),
                            Blend::Blend,
                        );
                    }
                }
                if eff_bw > 0.0 {
                    let bc = tcolor(border_col.unwrap_or(0), alpha);
                    let color = Color::rgba(bc[0], bc[1], bc[2], bc[3]);
                    // Top & bottom strips cover full width
                    backend.fill_rect(Rect::new(bx, by, bw_rect, eff_bw), color, Blend::Blend);
                    let bottom_h = eff_bw.min((bh_rect - eff_bw).max(0.0));
                    if bottom_h > 0.0 {
                        backend.fill_rect(
                            Rect::new(bx, by + bh_rect - bottom_h, bw_rect, bottom_h),
                            color,
                            Blend::Blend,
                        );
                    }
                    // Left & right strips cover inner height (no corner double-blending)
                    let side_h = (bh_rect - eff_bw - bottom_h).max(0.0);
                    if side_h > 0.0 {
                        backend.fill_rect(
                            Rect::new(bx, by + eff_bw, eff_bw, side_h),
                            color,
                            Blend::Blend,
                        );
                        let right_w = eff_bw.min((bw_rect - eff_bw).max(0.0));
                        if right_w > 0.0 {
                            backend.fill_rect(
                                Rect::new(bx + bw_rect - right_w, by + eff_bw, right_w, side_h),
                                color,
                                Blend::Blend,
                            );
                        }
                    }
                }
            }
            Kind::Menu if !vm.prevmenus.contains_key(&o.name) => {
                if let Some((menu_name, choices, hover)) = modal_menu
                    && menu_name == o.name
                {
                    super::menu::draw_menu(
                        backend,
                        assets,
                        vm,
                        gfx,
                        font.as_deref_mut(),
                        choices,
                        Some(o),
                        hover,
                        (lw, lh),
                        filter,
                    );
                    drew_modal_menu = true;
                }
            }
            Kind::Menu if vm.prevmenus.contains_key(&o.name) => {
                let pm = vm.prevmenus[&o.name].clone();
                for (i, b) in pm.buttons.iter().enumerate() {
                    if !vm.prevmenu_item_visible(&o.name, i, &b.name) {
                        continue;
                    }
                    let src = vm.prevmenu_button_image(&o.name, i, b, pm.hover == Some(i));
                    let Some(key) = image_for(backend, assets, vm, gfx, src, filter) else {
                        continue;
                    };
                    let animation_id = format!("{}:{i}", o.name);
                    let started = *gfx
                        .menu_animation_starts
                        .entry(animation_id.clone())
                        .or_insert(vm.now);
                    active_menu_animations.insert(animation_id);
                    let frame = match assets.try_get(&key) {
                        Some(Asset::Image(image)) => {
                            gal_animation_frame(&image.delays, vm.now - started)
                        }
                        _ => None,
                    };
                    let frame_key = frame
                        .filter(|frame| *frame > 0)
                        .map(|frame| format!("{key}#{frame}"))
                        .filter(|key| gfx.images.contains_key(key))
                        .unwrap_or(key);
                    if let Some((texture, iw, ih)) = gfx.images.get(&frame_key) {
                        backend.blit(
                            texture,
                            None,
                            Rect::new(
                                (x + b.x as f64) as f32,
                                (y + b.y as f64) as f32,
                                *iw as f32,
                                *ih as f32,
                            ),
                            alpha,
                            [255, 255, 255],
                            Blend::Blend,
                        );
                    }
                }
            }
            Kind::Message => {
                draw_message_text(
                    backend,
                    assets,
                    gfx,
                    font.as_deref_mut(),
                    o,
                    alpha,
                    (x, y),
                    (lw, lh),
                    cfg,
                    filter,
                );
            }
            Kind::Caption => {
                let cx = x - o.int(Prop::OFFSETX, 0) as f64;
                let cy = y - o.int(Prop::OFFSETY, 0) as f64;
                draw_caption_text(
                    backend,
                    assets,
                    vm,
                    gfx,
                    font.as_deref_mut(),
                    o,
                    alpha,
                    (cx, cy),
                    (lw, lh),
                    filter,
                );
            }
            Kind::Edit => {
                draw_edit_text(
                    backend,
                    gfx,
                    font.as_deref_mut(),
                    o,
                    alpha,
                    (x, y),
                    vm.active_edit_name() == Some(o.name.as_str()),
                    cfg,
                    filter,
                );
            }
            Kind::Movie => {
                if let Some((video_id, video_width, video_height)) =
                    vm.external_video_info(&o.name)
                {
                    let base_w = if ow > 0 {
                        ow as f64
                    } else {
                        f64::from(video_width)
                    };
                    let base_h = if oh > 0 {
                        oh as f64
                    } else {
                        f64::from(video_height)
                    };
                    let (vx, vy, vw, vh) = vm.scene.placed_rect(o, base_w, base_h);
                    let dst = Rect::new((vx + qx) as f32, (vy + qy) as f32, vw as f32, vh as f32);
                    let flip_h = o.get(Prop::FLIPH).is_some_and(Value::truthy);
                    let flip_v = o.get(Prop::FLIPV).is_some_and(Value::truthy);
                    let brightness = brightness_uniform(o.int(Prop::BRIGHTNESS, 0));
                    backend.set_brightness(brightness);
                    let _ = backend.blit_external_video(
                        video_id,
                        dst,
                        alpha,
                        [255, 255, 255],
                        Blend::Blend,
                        flip_h,
                        flip_v,
                    );
                    backend.set_brightness(0.0);
                    continue;
                }
                let Some(video_frame) = vm.video_frame_pair(&o.name, vm.now) else {
                    continue;
                };
                let generation = video_frame.generation;
                let sequence = video_frame.sequence;
                let pixels = video_frame.current;
                let video_width = video_frame.width;
                let video_height = video_frame.height;
                let recreate = gfx
                    .video_textures
                    .get(&o.name)
                    .is_none_or(|(_, old_generation, _, w, h)| {
                        *old_generation != generation || *w != video_width || *h != video_height
                    });
                if recreate {
                    if let Some((old, _, _, _, _)) = gfx.video_textures.remove(&o.name) {
                        backend.destroy_texture(old);
                    }
                    let Ok(texture) =
                        backend.create_texture(video_width, video_height, pixels, filter)
                    else {
                        continue;
                    };
                    gfx.video_textures.insert(
                        o.name.clone(),
                        (texture, generation, sequence, video_width, video_height),
                    );
                }
                if let Some((texture, _, current_sequence, _, _)) =
                    gfx.video_textures.get_mut(&o.name)
                {
                    if *current_sequence != sequence {
                        if backend
                            .update_texture(texture, video_width, video_height, pixels)
                            .is_err()
                        {
                            continue;
                        }
                        *current_sequence = sequence;
                    }
                    let base_w = if ow > 0 {
                        ow as f64
                    } else {
                        f64::from(video_width)
                    };
                    let base_h = if oh > 0 {
                        oh as f64
                    } else {
                        f64::from(video_height)
                    };
                    let (vx, vy, vw, vh) = vm.scene.placed_rect(o, base_w, base_h);
                    let brightness = brightness_uniform(o.int(Prop::BRIGHTNESS, 0));
                    backend.set_brightness(brightness);
                    backend.blit(
                        texture,
                        None,
                        Rect::new(vx as f32, vy as f32, vw as f32, vh as f32),
                        alpha,
                        [255, 255, 255],
                        Blend::Blend,
                    );
                    backend.set_brightness(0.0);
                }
            }
            _ => {}
        }
    }
    backend.set_clip(None);

    for (n, w, h) in sizes {
        if let Some(o) = vm.scene.get_mut(&n) {
            o.props.insert(Prop::WIDTH, Value::Int(w as i64));
            o.props.insert(Prop::HEIGHT, Value::Int(h as i64));
        }
    }

    // Reclaim obsolete text and video textures cleanly so GPU memory stays bounded.
    let stale_texts: Vec<String> = gfx
        .texts
        .keys()
        .filter(|k| {
            !vm.scene.contains(k)
                && !vm
                    .cinema_named()
                    .any(|(name, _)| k.starts_with(&format!("{name}::lcm-text-")))
        })
        .cloned()
        .collect();
    for k in stale_texts {
        if let Some((_, _, tex)) = gfx.texts.remove(&k) {
            backend.destroy_texture(tex);
        }
    }
    let stale_videos: Vec<String> = gfx
        .video_textures
        .keys()
        .filter(|name| !vm.scene.get(name).is_some_and(|o| o.kind == Kind::Movie))
        .cloned()
        .collect();
    for k in stale_videos {
        if let Some((tex, _, _, _, _)) = gfx.video_textures.remove(&k) {
            backend.destroy_texture(tex);
        }
    }
    gfx.menu_animation_starts
        .retain(|key, _| active_menu_animations.contains(key));

    if let Some((menu_name, choices, hover)) = modal_menu
        && !drew_modal_menu
    {
        super::menu::draw_menu(
            backend,
            assets,
            vm,
            gfx,
            font.as_deref_mut(),
            choices,
            vm.scene.get(menu_name),
            hover,
            (lw, lh),
            filter,
        );
    }

    // Wipe flash overlay (WP_WHITE / WP_BLACK / WP_FLASH).
    if let Some((r, g, b, a)) = vm.wipe_flash_rgba()
        && a > 0
    {
        backend.fill_rect(
            Rect::new(0.0, 0.0, lw as f32, lh as f32),
            Color::rgba(r, g, b, a),
            Blend::Blend,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::GameData;
    use crate::vm::Options;
    use std::collections::HashMap;
    use std::sync::Arc;

    #[test]
    fn ancestor_clip_rect_skips_zero_sized_movie_but_clips_sized_button_and_box() {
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
                screen: (960, 540),
                cinema_ms: 0.0,
                text_cps: 0.0,
                lookahead: 50,
                trace: false,
                show_text: false,
            },
        )
        .unwrap();
        // Skipped WMV movie parent with 0x0 or placeholder 1x1 size must NOT clip children
        vm.scene.create(
            "タイトルループ",
            Kind::Movie,
            HashMap::from([
                (Prop::ORIGWIDTH, Value::Int(1)),
                (Prop::ORIGHEIGHT, Value::Int(1)),
                (Prop::WIDTH, Value::Int(1)),
                (Prop::HEIGHT, Value::Int(1)),
                (Prop::VISIBLE, Value::Bool(true)),
            ]),
        );
        vm.scene.create(
            "開始",
            Kind::Button,
            HashMap::from([
                (Prop::PARENT, Value::Str("タイトルループ".into())),
                (Prop::LEFT, Value::Int(100)),
                (Prop::TOP, Value::Int(200)),
                (Prop::WIDTH, Value::Int(260)),
                (Prop::HEIGHT, Value::Int(40)),
                (Prop::VISIBLE, Value::Bool(true)),
            ]),
        );
        vm.scene.create(
            "ノイズ",
            Kind::Image,
            HashMap::from([
                (Prop::PARENT, Value::Str("開始".into())),
                (Prop::VISIBLE, Value::Bool(true)),
            ]),
        );
        let btn = vm.scene.get("開始").unwrap();
        assert!(
            ancestor_clip_rect(&vm, btn).is_none(),
            "0x0 skipped Movie parent must not clip child buttons"
        );
        let noise = vm.scene.get("ノイズ").unwrap();
        let clip = ancestor_clip_rect(&vm, noise).expect("sized Button parent must clip child");
        assert_eq!((clip.x, clip.y, clip.w, clip.h), (100.0, 200.0, 260.0, 40.0));
    }

    #[test]
    fn cg_caption_glyph_cell_supports_flat_and_multiline_maptext() {
        // 1-row horizontal strip: 144x17 with glyph_w=12 -> 12 cols
        assert_eq!(cg_caption_glyph_cell("0123456789+-", '0', 12), Some((0, 0)));
        assert_eq!(cg_caption_glyph_cell("0123456789+-", '9', 12), Some((9, 0)));
        assert_eq!(cg_caption_glyph_cell("0123456789+-", '-', 12), Some((11, 0)));
        assert_eq!(cg_caption_glyph_cell("0123456789+-", ' ', 12), None);
        // Flat wrapping multi-row grid (cols=4)
        assert_eq!(cg_caption_glyph_cell("0123456789", '5', 4), Some((1, 1)));
        // Explicit newline-delimited multi-row maptext
        assert_eq!(cg_caption_glyph_cell("0123\r\n4567", '6', 10), Some((2, 1)));
    }
}
