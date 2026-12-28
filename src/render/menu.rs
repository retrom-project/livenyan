use super::{Blend, Color, Filter, GfxState, MenuCache, Rect, RenderBackend};
use super::scene::image_for;
use crate::assets::Assets;
use crate::lsb::{Prop, expr::Value};
use crate::scene::{Obj, TextItem, menu_line_height, menu_visible_range, native_menu_size};
use crate::text::{FontCacheKey, TextRenderer, tcolor};
use crate::vm::Vm;

pub(crate) fn menu_geometry(
    choices: &[String],
    menu: Option<&Obj>,
    lw: u32,
    lh: u32,
) -> (Rect, Vec<Rect>) {
    menu_geometry_with_width(choices, menu, lw, lh, None)
}

pub(crate) fn menu_geometry_with_width(
    choices: &[String],
    menu: Option<&Obj>,
    lw: u32,
    lh: u32,
    measured_width: Option<f32>,
) -> (Rect, Vec<Rect>) {
    menu_geometry_with_insets(choices, menu, lw, lh, measured_width, 0.0, 0.0)
}

pub(crate) fn menu_geometry_with_insets(
    choices: &[String],
    menu: Option<&Obj>,
    lw: u32,
    lh: u32,
    measured_width: Option<f32>,
    top_inset: f32,
    bottom_inset: f32,
) -> (Rect, Vec<Rect>) {
    let font_height = menu
        .and_then(|o| o.get(Prop::FONTHEIGHT))
        .map(|v| v.as_f64())
        .filter(|v| *v > 0.0)
        .unwrap_or(24.0);
    let line_space = menu
        .and_then(|o| o.get(Prop::LINESPACE))
        .map(|v| v.as_f64())
        .unwrap_or(0.0);
    let margin_y = menu.map(|o| o.int(Prop::MARGINY, 0)).unwrap_or(0).max(0) as f32;
    let border_v = (top_inset.max(0.0) + bottom_inset.max(0.0)).round() as i64;
    let (default_w, default_h) = native_menu_size(
        choices.len(),
        lw,
        font_height,
        line_space,
        margin_y as i64,
        border_v,
    );
    let width = menu
        .and_then(|o| o.get(Prop::WIDTH).map(Value::as_int))
        .filter(|width| *width > 0)
        .map(|width| width as f32)
        .or_else(|| measured_width.map(|width| width.min(lw as f32)))
        .unwrap_or(default_w as f32)
        .max(0.0);
    let height = menu
        .map(|o| o.int(Prop::HEIGHT, default_h))
        .unwrap_or(default_h)
        .max(0) as f32;
    let default_x = (lw as f64 - width as f64) / 2.0;
    let default_y = (lh as f64 - height as f64) / 2.0;
    let x = menu
        .map(|o| o.get(Prop::LEFT).map(|v| v.as_f64()).unwrap_or(default_x))
        .unwrap_or(default_x) as f32;
    let y = menu
        .map(|o| o.get(Prop::TOP).map(|v| v.as_f64()).unwrap_or(default_y))
        .unwrap_or(default_y) as f32;
    let frame = Rect::new(x, y, width, height);
    let row_height = menu_line_height(font_height, line_space) as f32;
    let row_top = y + top_inset.max(0.0) + margin_y;
    let rows = (0..choices.len())
        .map(|i| Rect::new(x, row_top + i as f32 * row_height, width, row_height))
        .collect();
    (frame, rows)
}

pub(crate) fn menu_row_text_bounds(row: Rect, margin_x: u32, check_width: f32) -> (f32, f32) {
    let margin = margin_x as f32;
    let check = check_width.max(0.0);
    let text_x = row.x + margin + check;
    let text_w = (row.w - margin * 2.0 - check).max(0.0);
    (text_x, text_w)
}

pub(crate) fn menu_row_check_pos(row: Rect, margin_x: u32, cell_height: u32) -> (f32, f32) {
    let check_x = row.x + margin_x as f32;
    let check_y = row.y + (row.h - cell_height as f32) / 2.0;
    (check_x, check_y)
}

pub(crate) fn menu_item_text_height(font_height: f64, outline: bool, row_h: f32) -> u32 {
    let base = font_height.ceil().max(1.0) as u32;
    let ideal = if outline { base.saturating_add(2) } else { base };
    let cap = (row_h.ceil() as u32).max(1);
    ideal.min(cap).max(1)
}

pub(crate) fn menu_row_text_y(row: Rect, draw_h: f32) -> f32 {
    row.y + ((row.h - draw_h) / 2.0).max(0.0)
}

pub(crate) fn menu_content_rows(
    mut frame: Rect,
    rows: &[Rect],
    left_inset: f32,
    right_inset: f32,
    top_inset: f32,
    bottom_inset: f32,
    min_row_height: f32,
) -> (Rect, Vec<Rect>) {
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return (frame, Vec::new());
    };
    let top = first.y.max(frame.y + top_inset.max(0.0));
    let original_bottom = (last.y + last.h).min(frame.y + frame.h - bottom_inset.max(0.0));
    let available_height = original_bottom - top;
    if !available_height.is_finite() {
        return (frame, rows.to_vec());
    }
    let min_content_height = min_row_height.max(1.0) * rows.len() as f32;
    let content_height = if available_height < min_content_height {
        frame.h = (top - frame.y + min_content_height + bottom_inset.max(0.0)).max(frame.h);
        min_content_height
    } else {
        available_height
    };
    let row_height = content_height / rows.len() as f32;
    let content_x = frame.x + left_inset.max(0.0);
    let content_width = (frame.w - left_inset.max(0.0) - right_inset.max(0.0)).max(0.0);
    let content_rows = rows
        .iter()
        .enumerate()
        .map(|(index, _)| {
            Rect::new(
                content_x,
                top + index as f32 * row_height,
                content_width,
                row_height,
            )
        })
        .collect();
    (frame, content_rows)
}

struct MenuScrollbarGeometry {
    x: f32,
    top: f32,
    button_size: f32,
    track_height: f32,
    thumb_offset: f32,
    thumb_height: f32,
}

fn menu_scrollbar_geometry(
    frame: Rect,
    track_top: f32,
    track_bottom: f32,
    right_inset: f32,
    source_cell: (u32, u32),
    choice_count: usize,
    row_count: i64,
    top_index: i64,
) -> Option<MenuScrollbarGeometry> {
    let visible = menu_visible_range(choice_count, row_count, top_index);
    if visible.len() >= choice_count || source_cell.0 == 0 || source_cell.1 == 0 {
        return None;
    }
    let button_size = source_cell.1 as f32;
    let track_height = (track_bottom - track_top - button_size * 2.0).max(0.0);
    if button_size > track_bottom - track_top || track_height <= 0.0 {
        return None;
    }
    let max_top = choice_count.saturating_sub(visible.len());
    let thumb_height = (track_height * visible.len() as f32 / choice_count as f32)
        .max(button_size.min(track_height));
    let max_offset = track_height - thumb_height;
    let progress = if max_top == 0 {
        0.0
    } else {
        visible.start as f32 / max_top as f32
    };
    Some(MenuScrollbarGeometry {
        x: frame.x + frame.w - right_inset - source_cell.0 as f32,
        top: track_top,
        button_size,
        track_height,
        thumb_offset: max_offset * progress,
        thumb_height,
    })
}

pub(crate) fn menu_hit_rows(rows: &[Rect], x: f32, y: f32) -> Option<usize> {
    rows.iter()
        .position(|r| x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h)
}

pub(crate) fn menu_hit(
    choices: &[String],
    menu: Option<&Obj>,
    lw: u32,
    lh: u32,
    x: f32,
    y: f32,
) -> Option<usize> {
    let range = menu_visible_range(
        choices.len(),
        menu.map(|object| object.int(Prop::ROWCOUNT, 0))
            .unwrap_or(0),
        menu.map(|object| object.int(Prop::TOPINDEX, 0))
            .unwrap_or(0),
    );
    let rows = menu_geometry(&choices[range.clone()], menu, lw, lh).1;
    menu_hit_rows(&rows, x, y).map(|index| range.start + index)
}

pub(crate) fn menu_hit_cached<T>(
    gfx: &GfxState<T>,
    name: &str,
    choices: &[String],
    lw: u32,
    lh: u32,
    x: f32,
    y: f32,
    menu: Option<&Obj>,
) -> Option<usize> {
    let range = menu_visible_range(
        choices.len(),
        menu.map(|object| object.int(Prop::ROWCOUNT, 0))
            .unwrap_or(0),
        menu.map(|object| object.int(Prop::TOPINDEX, 0))
            .unwrap_or(0),
    );
    let visible_choices = &choices[range.clone()];
    if let Some(cache) = gfx
        .menu
        .as_ref()
        .filter(|cache| cache.name == name && cache.choices == visible_choices)
    {
        menu_hit_rows(&cache.rows, x, y).map(|index| range.start + index)
    } else {
        menu_hit(choices, menu, lw, lh, x, y)
    }
}

pub(crate) fn keep_menu_selection_visible(
    vm: &mut Vm,
    name: &str,
    choice_count: usize,
    selection: usize,
) {
    let Some(menu) = vm.scene.get(name) else {
        return;
    };
    let row_count = menu.int(Prop::ROWCOUNT, 0);
    if row_count <= 0 || choice_count == 0 {
        return;
    }
    let current_top = menu.int(Prop::TOPINDEX, 0);
    let range = menu_visible_range(choice_count, row_count, current_top);
    let next_top = if selection < range.start {
        selection
    } else if selection >= range.end {
        selection.saturating_add(1).saturating_sub(range.len())
    } else {
        range.start
    };
    if i64::try_from(next_top).unwrap_or(i64::MAX) != current_top {
        vm.scene.set(
            name,
            Prop::TOPINDEX,
            Value::Int(i64::try_from(next_top).unwrap_or(i64::MAX)),
        );
    }
}

pub(crate) fn scroll_menu(
    vm: &mut Vm,
    name: &str,
    choice_count: usize,
    amount: i64,
    selection: &mut usize,
) {
    let Some(menu) = vm.scene.get(name) else {
        return;
    };
    let row_count = menu.int(Prop::ROWCOUNT, 0);
    if row_count <= 0 || choice_count == 0 {
        return;
    }
    let current = menu_visible_range(choice_count, row_count, menu.int(Prop::TOPINDEX, 0));
    if current.len() >= choice_count {
        return;
    }
    let max_top = choice_count.saturating_sub(current.len());
    let current_top = i64::try_from(current.start).unwrap_or(i64::MAX);
    let max_top = i64::try_from(max_top).unwrap_or(i64::MAX);
    let next_top = usize::try_from((current_top - amount).clamp(0, max_top)).unwrap_or(usize::MAX);
    if next_top == current.start {
        return;
    }
    if next_top > current.start {
        *selection = selection.saturating_add(next_top - current.start);
    } else {
        *selection = selection.saturating_sub(current.start - next_top);
    }
    vm.scene.set(
        name,
        Prop::TOPINDEX,
        Value::Int(i64::try_from(next_top).unwrap_or(i64::MAX)),
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_menu<B: RenderBackend>(
    backend: &mut B,
    assets: &Assets,
    vm: &Vm,
    gfx: &mut GfxState<B::Tex>,
    mut font: Option<&mut TextRenderer>,
    choices: &[String],
    menu: Option<&Obj>,
    sel: usize,
    (lw, lh): (u32, u32),
    filter: Filter,
) {
    let visible_range = menu_visible_range(
        choices.len(),
        menu.map(|object| object.int(Prop::ROWCOUNT, 0))
            .unwrap_or(0),
        menu.map(|object| object.int(Prop::TOPINDEX, 0))
            .unwrap_or(0),
    );
    let visible_choices = &choices[visible_range.clone()];
    let visible_sel = sel
        .checked_sub(visible_range.start)
        .filter(|index| *index < visible_choices.len())
        .unwrap_or(usize::MAX);
    let (border_left, right_inset, top_inset, bottom_inset) =
        menu_border_insets(backend, assets, vm, gfx, menu, filter);
    let check_source = menu
        .map(|object| object.str(Prop::CHECKSOURCE))
        .unwrap_or_default();
    let check_key = (!check_source.is_empty())
        .then(|| image_for(backend, assets, vm, gfx, &check_source, filter))
        .flatten();
    let check_cell = check_key.as_ref().and_then(|key| {
        gfx.images.get(key).and_then(|(_, width, height)| {
            (*height > 0 && *width >= 2).then_some((*width / 2, *height))
        })
    });
    let check_width = check_cell.map(|(width, _)| width as f32).unwrap_or(0.0);
    let left_inset = border_left;
    let scrollbar_key = if visible_choices.len() < choices.len() {
        menu.map(|object| object.str(Prop::SCROLLSOURCE))
            .filter(|source| !source.is_empty())
            .and_then(|source| image_for(backend, assets, vm, gfx, &source, filter))
    } else {
        None
    };
    let scrollbar_size = scrollbar_key
        .as_ref()
        .and_then(|key| gfx.images.get(key))
        .map(|(_, width, height)| (*width, *height));
    let scrollbar_cell = scrollbar_size
        .and_then(|(width, height)| (width >= 7 && height > 0).then_some((width / 7, height)));
    let scrollbar_width = scrollbar_cell.map(|(width, _)| width as f32).unwrap_or(0.0);
    let scrollbar_gap = if scrollbar_width > 0.0 { 4.0 } else { 0.0 };
    let alpha = menu
        .map(|o| o.int(Prop::ALPHA, 255).clamp(0, 255) as u8)
        .unwrap_or(255);
    let font_height = menu
        .and_then(|o| o.get(Prop::FONTHEIGHT))
        .map(|v| v.as_f64())
        .filter(|v| *v > 0.0)
        .unwrap_or(24.0);
    let line_space = menu
        .and_then(|o| o.get(Prop::LINESPACE))
        .map(|v| v.as_f64())
        .unwrap_or(0.0);
    let margin_x = menu.map(|o| o.int(Prop::MARGINX, 0)).unwrap_or(0).max(0) as u32;
    let halign = menu
        .map(|o| o.int(Prop::HALIGN, 0).clamp(0, 2) as u8)
        .unwrap_or(0);
    let font_family = menu.map(|o| o.str(Prop::FONTNAME)).unwrap_or_default();
    let normal = menu
        .map(|o| o.int(Prop::FONTCOLOR, 0x00FF_FFFF))
        .unwrap_or(0x00FF_FFFF);
    let hover = menu
        .map(|o| o.int(Prop::FONTHOVERCOLOR, normal))
        .unwrap_or(normal);
    let border = menu.is_some_and(|object| object.get(Prop::FONTBORDER).is_some_and(Value::truthy));
    let border_color = menu
        .map(|object| object.int(Prop::FONTBORDERCOLOR, 0))
        .unwrap_or(0);
    let hover_border = menu
        .and_then(|object| object.get(Prop::FONTHOVERBORDER))
        .map(Value::truthy)
        .unwrap_or(border);
    let hover_border_color = menu
        .map(|object| object.int(Prop::FONTHOVERBORDERCOLOR, border_color))
        .unwrap_or(border_color);
    let hover_bg = menu.map(|o| o.int(Prop::HOVERCOLOR, -1)).unwrap_or(-1);
    let fill = menu.map(|o| o.int(Prop::COLOR, -1)).unwrap_or(-1);
    let font_style = menu
        .map(|o| o.int(Prop::FONTSTYLE, 0).clamp(0, 15) as u8)
        .unwrap_or(0);
    let use_named = !font_family.is_empty();
    let font_key = use_named.then(|| {
        FontCacheKey::for_request(&font_family, font_height as f32, font_style, &gfx.pixel_fonts)
    });
    if let Some(key) = font_key.as_ref()
        && !gfx.menu_fonts.contains_key(key)
    {
        let loaded = TextRenderer::load_family_for_size(
            &font_family,
            font_height as f32,
            font_style,
            &gfx.pixel_fonts,
            None,
        );
        gfx.menu_fonts.insert(key.clone(), loaded);
    }
    let font_size = if let Some(renderer) = font_key
        .as_ref()
        .and_then(|key| gfx.menu_fonts.get_mut(key).and_then(Option::as_mut))
    {
        Some(renderer.size_for_cell_height(font_height as f32))
    } else {
        font.as_deref_mut()
            .map(|renderer| renderer.size_for_cell_height(font_height as f32))
    };
    let border_pad = if border { 2.0 } else { 0.0 };
    let measured_text_width = font_size.and_then(|font_size| {
        let renderer = font_key
            .as_ref()
            .and_then(|key| gfx.menu_fonts.get_mut(key).and_then(Option::as_mut))
            .or(font.as_deref_mut())?;
        choices
            .iter()
            .map(|choice| renderer.measure_text_width_styled(choice, font_size, font_style))
            .reduce(f32::max)
    });
    let natural_width = measured_text_width.map(|text_width| {
        (text_width
            + 2.0 * margin_x as f32
            + left_inset
            + right_inset
            + scrollbar_width
            + scrollbar_gap
            + check_width
            + border_pad
            + font_height as f32 * 0.5)
            .min((lw as f32 - left_inset - right_inset).max(1.0))
    });
    let (frame, rows) = menu_geometry_with_insets(
        visible_choices,
        menu,
        lw,
        lh,
        natural_width,
        top_inset,
        bottom_inset,
    );
    let (frame, content_rows) = menu_content_rows(
        frame,
        &rows,
        left_inset,
        right_inset + scrollbar_width + scrollbar_gap,
        top_inset,
        bottom_inset,
        menu_line_height(font_height, line_space) as f32,
    );
    let style = vec![
        frame.w as i64,
        frame.h as i64,
        (left_inset * 100.0).round() as i64,
        (right_inset * 100.0).round() as i64,
        (top_inset * 100.0).round() as i64,
        (bottom_inset * 100.0).round() as i64,
        (check_width * 100.0).round() as i64,
        (font_height * 100.0).round() as i64,
        font_style as i64,
        margin_x as i64,
        halign as i64,
        normal,
        hover,
        visible_sel as i64,
        border as i64,
        border_color,
        hover_border as i64,
        hover_border_color,
    ];
    if gfx.menu.as_ref().is_none_or(|cache| {
        cache.name != menu.map_or("", |object| object.name.as_str())
            || cache.choices != visible_choices
            || cache.font_family != font_family
            || cache.style != style
            || cache.textures.len() != visible_choices.len()
    }) {
        if let Some(old) = gfx.menu.take() {
            for tex in old.textures.into_iter().flatten() {
                backend.destroy_texture(tex);
            }
        }
        let selected_font = font_key
            .as_ref()
            .and_then(|key| gfx.menu_fonts.get_mut(key).and_then(Option::as_mut));
        let textures = if let Some(f) = selected_font.or(font) {
            render_menu_textures(
                f,
                backend,
                visible_choices,
                &content_rows,
                margin_x,
                check_width,
                font_height,
                font_style,
                normal,
                hover,
                visible_sel,
                border,
                border_color,
                hover_border,
                hover_border_color,
                halign,
                filter,
            )
        } else {
            Vec::new()
        };
        gfx.menu = Some(MenuCache {
            name: menu.map_or_else(String::new, |object| object.name.clone()),
            choices: visible_choices.to_vec(),
            font_family,
            style,
            textures,
            rows: content_rows.clone(),
        });
    } else if let Some(cache) = &mut gfx.menu {
        cache.rows.clone_from(&content_rows);
    }

    let scrollbar_geometry = scrollbar_cell.and_then(|(cell_width, cell_height)| {
        menu_scrollbar_geometry(
            frame,
            content_rows
                .first()
                .map(|row| row.y)
                .unwrap_or(frame.y + top_inset),
            content_rows
                .last()
                .map(|row| row.y + row.h)
                .unwrap_or(frame.y + frame.h - bottom_inset),
            right_inset,
            (cell_width, cell_height),
            choices.len(),
            menu.map(|object| object.int(Prop::ROWCOUNT, 0))
                .unwrap_or(0),
            menu.map(|object| object.int(Prop::TOPINDEX, 0))
                .unwrap_or(0),
        )
    });
    // When the scrollbar sprite carries its own opaque/translucent fill (no
    // transparent pixels, e.g. matching `BORDERSOURCECC`'s alpha), exclude its
    // footprint from `BORDERSOURCECC` so the track doesn't double-blend darker.
    let scrollbar_cutout = match (&scrollbar_key, scrollbar_cell, &scrollbar_geometry) {
        (Some(key), Some((cell_width, _)), Some(geometry)) => {
            let fills_bg = matches!(
                assets.try_get(key),
                Some(crate::assets::Asset::Image(img))
                    if !img.rgba.is_empty() && img.rgba.chunks_exact(4).all(|px| px[3] > 0)
            );
            fills_bg.then(|| {
                Rect::new(
                    geometry.x,
                    geometry.top,
                    cell_width as f32,
                    geometry.track_height + geometry.button_size * 2.0,
                )
            })
        }
        _ => None,
    };

    if fill >= 0 {
        let c = tcolor(fill, alpha);
        backend.fill_rect(frame, Color::rgba(c[0], c[1], c[2], c[3]), Blend::Blend);
    }
    draw_menu_border(
        backend,
        assets,
        vm,
        gfx,
        menu,
        frame,
        scrollbar_cutout,
        alpha,
        filter,
    );
    if hover_bg >= 0
        && let Some(row) = content_rows.get(visible_sel)
    {
        let c = tcolor(hover_bg, alpha);
        backend.fill_rect(*row, Color::rgba(c[0], c[1], c[2], c[3]), Blend::Blend);
    }
    if let Some(cache) = &gfx.menu {
        for (row, texture) in content_rows.iter().zip(&cache.textures) {
            if let Some(texture) = texture {
                let (tw, th) = backend.texture_size(texture);
                let (text_x, text_w) = menu_row_text_bounds(*row, margin_x, check_width);
                let draw_h = (th as f32).min(row.h);
                let draw_y = menu_row_text_y(*row, draw_h);
                backend.blit(
                    texture,
                    None,
                    Rect::new(text_x, draw_y, text_w.min(tw as f32), draw_h),
                    alpha,
                    [255, 255, 255],
                    Blend::Blend,
                );
            }
        }
    }
    if let (Some(key), Some((cell_width, cell_height))) = (check_key, check_cell)
        && let Some(menu_name) = menu.map(|object| object.name.as_str())
        && let Some((texture, _, _)) = gfx.images.get(&key)
    {
        for (index, row) in content_rows.iter().enumerate() {
            let choice = visible_range.start + index;
            if !vm.menu_item_checked(menu_name, choice) {
                continue;
            }
            let frame_idx = u32::from(index == visible_sel);
            let (check_x, check_y) = menu_row_check_pos(*row, margin_x, cell_height);
            backend.blit(
                texture,
                Some(Rect::new(
                    (frame_idx * cell_width) as f32,
                    0.0,
                    cell_width as f32,
                    cell_height as f32,
                )),
                Rect::new(check_x, check_y, cell_width as f32, cell_height as f32),
                alpha,
                [255, 255, 255],
                Blend::Blend,
            );
        }
    }
    if let (Some(key), Some((cell_width, cell_height)), Some(geometry)) =
        (scrollbar_key, scrollbar_cell, scrollbar_geometry)
        && let Some((texture, _, _)) = gfx.images.get(&key)
    {
        let cell_source = |index: u32| {
            Rect::new(
                (index * cell_width) as f32,
                0.0,
                cell_width as f32,
                cell_height as f32,
            )
        };
        let cw = cell_width as f32;
        let button = geometry.button_size;
        let track_top = geometry.top + button;
        let track_bottom = track_top + geometry.track_height;
        // Draw thumb at native cell height (centered in thumb slot) and split
        // track above/below the thumb so cell 4 and cell 6 never double-blend.
        let thumb_h = (cell_height as f32).min(geometry.track_height);
        let thumb_top = (track_top
            + geometry.thumb_offset
            + ((geometry.thumb_height - thumb_h).max(0.0)) / 2.0)
            .clamp(track_top, (track_bottom - thumb_h).max(track_top));
        let thumb_bottom = thumb_top + thumb_h;
        if thumb_top > track_top {
            backend.blit(
                texture,
                Some(cell_source(4)),
                Rect::new(geometry.x, track_top, cw, thumb_top - track_top),
                alpha,
                [255, 255, 255],
                Blend::Blend,
            );
        }
        if track_bottom > thumb_bottom {
            backend.blit(
                texture,
                Some(cell_source(4)),
                Rect::new(geometry.x, thumb_bottom, cw, track_bottom - thumb_bottom),
                alpha,
                [255, 255, 255],
                Blend::Blend,
            );
        }
        backend.blit(
            texture,
            Some(cell_source(0)),
            Rect::new(geometry.x, geometry.top, cw, button),
            alpha,
            [255, 255, 255],
            Blend::Blend,
        );
        backend.blit(
            texture,
            Some(cell_source(2)),
            Rect::new(geometry.x, track_bottom, cw, button),
            alpha,
            [255, 255, 255],
            Blend::Blend,
        );
        backend.blit(
            texture,
            Some(cell_source(6)),
            Rect::new(geometry.x, thumb_top, cw, thumb_h),
            alpha,
            [255, 255, 255],
            Blend::Blend,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_menu_textures<B: RenderBackend>(
    font: &mut TextRenderer,
    backend: &mut B,
    choices: &[String],
    rows: &[Rect],
    margin_x: u32,
    check_width: f32,
    font_height: f64,
    font_style: u8,
    normal: i64,
    hover: i64,
    sel: usize,
    border: bool,
    border_color: i64,
    hover_border: bool,
    hover_border_color: i64,
    halign: u8,
    filter: Filter,
) -> Vec<Option<B::Tex>> {
    choices
        .iter()
        .zip(rows)
        .enumerate()
        .map(|(i, (choice, row))| {
            let items: Vec<TextItem> = choice
                .chars()
                .map(|ch| TextItem::Char(ch.to_string()))
                .collect();
            let hovered = i == sel;
            let color = tcolor(if hovered { hover } else { normal }, 255);
            let (_, raw_text_w) = menu_row_text_bounds(*row, margin_x, check_width);
            let text_w = (raw_text_w.floor() as u32).max(1);
            let outline = if hovered { hover_border } else { border };
            let text_h = menu_item_text_height(font_height, outline, row.h);
            let font_size = font.size_for_cell_height(font_height as f32);
            let outline_color = tcolor(
                if hovered {
                    hover_border_color
                } else {
                    border_color
                },
                255,
            );
            let img = font.render_styled(
                &items,
                text_w,
                text_h,
                font_size,
                0.0,
                color,
                font_style,
                false,
                [0, 0, 0, 0],
                outline,
                outline_color,
                halign,
                0,
                &std::collections::HashMap::new(),
            );
            backend.create_texture(img.w, img.h, &img.rgba, filter).ok()
        })
        .collect()
}

fn menu_border_insets<B: RenderBackend>(
    backend: &mut B,
    assets: &Assets,
    vm: &Vm,
    gfx: &mut GfxState<B::Tex>,
    menu: Option<&Obj>,
    filter: Filter,
) -> (f32, f32, f32, f32) {
    let Some(menu) = menu else {
        return (0.0, 0.0, 0.0, 0.0);
    };
    let props = [
        Prop::BORDERSOURCETL,
        Prop::BORDERSOURCETC,
        Prop::BORDERSOURCETR,
        Prop::BORDERSOURCECL,
        Prop::BORDERSOURCECC,
        Prop::BORDERSOURCECR,
        Prop::BORDERSOURCEBL,
        Prop::BORDERSOURCEBC,
        Prop::BORDERSOURCEBR,
    ];
    let keys: Vec<_> = props
        .iter()
        .map(|prop| {
            let src = menu.str(*prop);
            (!src.is_empty())
                .then(|| image_for(backend, assets, vm, gfx, &src, filter))
                .flatten()
        })
        .collect();
    let size = |i: usize| {
        keys.get(i)
            .and_then(Option::as_ref)
            .and_then(|key| gfx.images.get(key))
            .map(|(_, w, h)| (*w as f32, *h as f32))
            .unwrap_or((0.0, 0.0))
    };
    (
        size(0).0.max(size(3).0).max(size(6).0),
        size(2).0.max(size(5).0).max(size(8).0),
        size(0).1.max(size(1).1).max(size(2).1),
        size(6).1.max(size(7).1).max(size(8).1),
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_menu_border<B: RenderBackend>(
    backend: &mut B,
    assets: &Assets,
    vm: &Vm,
    gfx: &mut GfxState<B::Tex>,
    menu: Option<&Obj>,
    frame: Rect,
    center_cutout: Option<Rect>,
    alpha: u8,
    filter: Filter,
) {
    let Some(menu) = menu else { return };
    let props = [
        Prop::BORDERSOURCETL,
        Prop::BORDERSOURCETC,
        Prop::BORDERSOURCETR,
        Prop::BORDERSOURCECL,
        Prop::BORDERSOURCECC,
        Prop::BORDERSOURCECR,
        Prop::BORDERSOURCEBL,
        Prop::BORDERSOURCEBC,
        Prop::BORDERSOURCEBR,
    ];
    let mut keys = Vec::with_capacity(props.len());
    for prop in props {
        let src = menu.str(prop);
        keys.push(if src.is_empty() {
            None
        } else {
            image_for(backend, assets, vm, gfx, &src, filter)
        });
    }
    let size = |i: usize| {
        keys.get(i)
            .and_then(Option::as_ref)
            .and_then(|key| gfx.images.get(key))
            .map(|(_, w, h)| (*w as f32, *h as f32))
            .unwrap_or((0.0, 0.0))
    };
    let (left, right, top, bottom) = (
        size(0).0.max(size(3).0).max(size(6).0),
        size(2).0.max(size(5).0).max(size(8).0),
        size(0).1.max(size(1).1).max(size(2).1),
        size(6).1.max(size(7).1).max(size(8).1),
    );
    let xmid = (frame.w - left - right).max(0.0);
    let ymid = (frame.h - top - bottom).max(0.0);
    let rects = [
        Rect::new(frame.x, frame.y, left, top),
        Rect::new(frame.x + left, frame.y, xmid, top),
        Rect::new(frame.x + frame.w - right, frame.y, right, top),
        Rect::new(frame.x, frame.y + top, left, ymid),
        Rect::new(frame.x + left, frame.y + top, xmid, ymid),
        Rect::new(frame.x + frame.w - right, frame.y + top, right, ymid),
        Rect::new(frame.x, frame.y + frame.h - bottom, left, bottom),
        Rect::new(frame.x + left, frame.y + frame.h - bottom, xmid, bottom),
        Rect::new(
            frame.x + frame.w - right,
            frame.y + frame.h - bottom,
            right,
            bottom,
        ),
    ];
    for (idx, (key, rect)) in keys.into_iter().zip(rects).enumerate() {
        if rect.w <= 0.0 || rect.h <= 0.0 {
            continue;
        }
        if let Some(key) = key
            && let Some((texture, _, _)) = gfx.images.get(&key)
        {
            if idx == 4
                && let Some(cut) = center_cutout
            {
                // Draw BORDERSOURCECC around the scrollbar footprint (left strip,
                // plus top/bottom margin strips in the scrollbar column).
                let left_w = (cut.x - rect.x).clamp(0.0, rect.w);
                if left_w > 0.0 {
                    backend.blit(
                        texture,
                        None,
                        Rect::new(rect.x, rect.y, left_w, rect.h),
                        alpha,
                        [255, 255, 255],
                        Blend::Blend,
                    );
                }
                let col_x = rect.x + left_w;
                let col_w = (rect.x + rect.w - col_x).max(0.0);
                if col_w > 0.0 {
                    let top_h = (cut.y - rect.y).clamp(0.0, rect.h);
                    if top_h > 0.0 {
                        backend.blit(
                            texture,
                            None,
                            Rect::new(col_x, rect.y, col_w, top_h),
                            alpha,
                            [255, 255, 255],
                            Blend::Blend,
                        );
                    }
                    let bot_y = (cut.y + cut.h).max(rect.y);
                    let bot_h = (rect.y + rect.h - bot_y).max(0.0);
                    if bot_h > 0.0 {
                        backend.blit(
                            texture,
                            None,
                            Rect::new(col_x, bot_y, col_w, bot_h),
                            alpha,
                            [255, 255, 255],
                            Blend::Blend,
                        );
                    }
                }
            } else {
                backend.blit(texture, None, rect, alpha, [255, 255, 255], Blend::Blend);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        menu_content_rows, menu_geometry_with_insets, menu_item_text_height, menu_row_check_pos,
        menu_row_text_bounds, menu_row_text_y,
    };
    use crate::lsb::{Prop, expr::Value};
    use crate::render::Rect;
    use crate::scene::{Kind, Scene, menu_line_height, native_menu_size};
    use std::collections::HashMap;

    #[test]
    fn native_menu_size_includes_vertical_border_insets_without_squashing_or_shifting() {
        // Large 73+73=146px border Save menu (10 rows, font 18, line_space 8, margin_y 8):
        let (_, save_h) = native_menu_size(10, 950, 18.0, 8.0, 8, 146);
        assert_eq!(save_h, 422, "10 * (18+8) + 2*8 + 146 == 422");

        let save_choices: Vec<String> = (1..=10).map(|i| format!("{i:02}. ----")).collect();
        let mut scene = Scene::default();
        scene.create(
            "save",
            Kind::Menu,
            HashMap::from([
                (Prop::FONTHEIGHT, Value::Int(18)),
                (Prop::LINESPACE, Value::Int(8)),
                (Prop::MARGINY, Value::Int(8)),
                (Prop::HEIGHT, Value::Int(save_h)),
            ]),
        );
        let (frame, rows) =
            menu_geometry_with_insets(&save_choices, scene.get("save"), 950, 720, None, 73.0, 73.0);
        let (frame, content_rows) = menu_content_rows(
            frame,
            &rows,
            73.0,
            73.0,
            73.0,
            73.0,
            menu_line_height(18.0, 8.0) as f32,
        );
        assert_eq!(frame.h, 422.0);
        assert_eq!(content_rows.len(), 10);
        assert_eq!(content_rows[0].y, frame.y + 73.0 + 8.0);
        assert_eq!(content_rows[0].h, 26.0, "LINESPACE=8 must not be squashed");
        assert!(content_rows[9].y + content_rows[9].h <= frame.y + frame.h - 73.0);

        // 2-choice popup with 30+30=60px border centered vertically on 720p screen:
        let (_, choice_h) = native_menu_size(2, 1280, 26.0, 6.0, 0, 60);
        assert_eq!(choice_h, 124, "2 * (26+6) + 0 + 60 == 124");
        let centered_top = (720 - choice_h) / 2;
        assert_eq!(centered_top, 298);
        scene.create(
            "choice",
            Kind::Menu,
            HashMap::from([
                (Prop::FONTHEIGHT, Value::Int(26)),
                (Prop::LINESPACE, Value::Int(6)),
                (Prop::MARGINY, Value::Int(0)),
                (Prop::TOP, Value::Int(centered_top)),
                (Prop::HEIGHT, Value::Int(choice_h)),
            ]),
        );
        let two = vec!["Option A".into(), "Option B".into()];
        let (c_frame, c_rows) =
            menu_geometry_with_insets(&two, scene.get("choice"), 1280, 720, None, 30.0, 30.0);
        let (c_frame, c_content) = menu_content_rows(
            c_frame,
            &c_rows,
            32.0,
            32.0,
            30.0,
            30.0,
            menu_line_height(26.0, 6.0) as f32,
        );
        assert_eq!(c_frame.y, 298.0);
        assert_eq!(c_frame.h, 124.0, "choice frame must not expand downward");
        assert_eq!(c_content[0].y, 328.0);
        assert_eq!(c_content[0].h, 32.0);
        assert_eq!(c_content[1].y + c_content[1].h, 392.0);
    }

    #[test]
    fn checksource_inset_places_badge_inside_margin_x_immediately_before_text() {
        let frame = Rect::new(100.0, 50.0, 500.0, 200.0);
        let border_left = 20.0;
        let margin_x = 16u32;
        let check_width = 25.0;
        let row = Rect::new(frame.x + border_left, 70.0, frame.w - border_left * 2.0, 26.0);

        let (check_x, check_y) = menu_row_check_pos(row, margin_x, 9);
        let (text_x, text_w) = menu_row_text_bounds(row, margin_x, check_width);

        assert_eq!(
            check_x,
            frame.x + border_left + margin_x as f32,
            "New/check icon must sit inside margin_x, not flush on border_left"
        );
        assert_eq!(
            text_x,
            check_x + check_width,
            "item text must start immediately after the check badge"
        );
        assert_eq!(
            text_w,
            row.w - margin_x as f32 * 2.0 - check_width,
            "check_width must be deducted once from available text width"
        );
        assert!((check_y - (70.0 + (26.0 - 9.0) / 2.0)).abs() < 0.01);
    }

    #[test]
    fn menu_text_is_vertically_centered_in_row_aligned_with_check_icon() {
        // System/Config menu: font_height=18, line_space=30 => row.h=48, checkmark=22x20.
        let row = Rect::new(100.0, 309.0, 300.0, 48.0);
        let text_h = menu_item_text_height(18.0, false, row.h);
        assert_eq!(text_h, 18);
        let text_y = menu_row_text_y(row, text_h as f32);
        let (_, check_y) = menu_row_check_pos(row, 16, 20);
        assert_eq!(text_y, 309.0 + 15.0, "text must center vertically in row.h");
        assert_eq!(check_y, 309.0 + 14.0, "checkmark centers vertically in row.h");
        assert!(
            (text_y + text_h as f32 / 2.0 - (check_y + 10.0)).abs() < 0.01,
            "text vertical center must match checkmark vertical center"
        );

        // Outline enabled adds +2px room when line_space permits, clamped to row.h when tight.
        assert_eq!(menu_item_text_height(18.0, true, 48.0), 20);
        assert_eq!(menu_item_text_height(18.0, true, 18.0), 18);
    }
}
