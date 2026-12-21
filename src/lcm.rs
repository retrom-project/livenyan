//! Lector y muestreo de pistas de imagen y texto de LiveCinema 108-113.

use encoding_rs::SHIFT_JIS;

const MAX_BYTES: usize = 1024 * 1024;
const MAX_CLIPS: usize = 4096;
const MAX_FRAMES: u32 = 216_000;
const MAX_FONT_HEIGHT: i32 = 8192;

#[derive(Debug, Clone)]
pub struct Movie {
    pub width: u32,
    pub height: u32,
    pub duration_frames: u32,
    pub clips: Vec<Track>,
}

#[derive(Debug, Clone)]
pub struct Track {
    pub name: String,
    pub previous: Option<usize>,
    pub start: u32,
    pub duration: u32,
    pub order: i32,
    /// Punto de anclaje en píxeles de la fuente (centro de escala/rotación).
    /// Posición del track = dónde cae este pivot en el lienzo del cinema.
    pub pivot: [i32; 2],
    pub position_start: [i32; 2],
    pub position_end: [i32; 2],
    pub position_curve: [u8; 2],
    pub scale_x: [f64; 2],
    pub scale_y: [f64; 2],
    pub scale_curve: [u8; 2],
    pub opacity_start: i32,
    pub opacity_end: i32,
    /// Campo de tiempo del clip, leído del LCM y aún no usado por el reloj.
    pub period: u32,
    pub flags: [bool; 3],
    pub content: TrackContent,
}

#[derive(Debug, Clone)]
pub enum TrackContent {
    Image(String),
    Text {
        value: String,
        font_height: u32,
        font_style: i32,
        color: i32,
    },
    Opaque,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sprite {
    pub media: String,
    pub x: f32,
    pub y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub alpha: u8,
    /// Tiempo dentro de este clip, en ms. El GAL usa sus propias duraciones
    /// a partir de aquí, no el reloj del menú ni el del resto de la escena.
    pub shown_ms: f64,
}

struct ActiveTrack<'a> {
    index: usize,
    track: &'a Track,
    x: i32,
    y: i32,
    alpha: u8,
    scale_x: f64,
    scale_y: f64,
    shown_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextSprite {
    pub value: String,
    pub x: f32,
    pub y: f32,
    pub alpha: u8,
    pub font_height: u32,
    pub font_style: i32,
    pub color: i32,
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self.offset.checked_add(len).ok_or("LCM offset overflow")?;
        let bytes = self.bytes.get(self.offset..end).ok_or_else(|| {
            format!(
                "truncated LCM at byte {} (need {len}, file has {})",
                self.offset,
                self.bytes.len()
            )
        })?;
        self.offset = end;
        Ok(bytes)
    }

    fn int(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn real(&mut self) -> Result<f64, String> {
        let value = f64::from_le_bytes(self.take(8)?.try_into().unwrap());
        if !value.is_finite() || value.abs() > 65_536.0 {
            return Err("invalid LCM transform value".into());
        }
        Ok(value)
    }

    fn point(&mut self) -> Result<[i32; 2], String> {
        Ok([self.int()?, self.int()?])
    }

    fn flag(&mut self) -> Result<bool, String> {
        match self.take(1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("invalid LCM flag".into()),
        }
    }

    fn curve(&mut self) -> Result<u8, String> {
        let offset = self.offset;
        let value = self.take(1)?[0];
        if value > 2 {
            return Err(format!(
                "unsupported LCM interpolation curve {value} at byte {offset}"
            ));
        }
        Ok(value)
    }

    fn media(&mut self) -> Result<String, String> {
        let value = self.string()?;
        if value.contains(':') || value.starts_with(['/', '\\']) {
            return Err("invalid LCM media path".into());
        }
        Ok(value.replace('/', "\\"))
    }

    fn string(&mut self) -> Result<String, String> {
        let offset = self.offset;
        let len = self.int()?;
        if !(0..=4096).contains(&len) {
            return Err(format!(
                "invalid LCM string length {len} at offset {offset}"
            ));
        }
        let (value, errors) = SHIFT_JIS.decode_without_bom_handling(self.take(len as usize)?);
        if errors || value.contains('\0') {
            return Err("invalid LCM text encoding".into());
        }
        Ok(value.into_owned())
    }
}

fn common_header(bytes: &[u8], at: usize, index: usize, count: usize, version: u32) -> bool {
    let Some(header) = bytes.get(at..at + 28) else {
        return false;
    };
    let kind = header[0];
    if !matches!(kind, 0 | 1 | 2 | 4) {
        return false;
    }
    let int_at = |offset: usize| i32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
    let previous = int_at(1);
    let duration = int_at(5);
    let start = int_at(13);
    let period = int_at(17);
    if previous < -1
        || previous >= count as i32
        || previous == index as i32
        || !(0..=MAX_FRAMES as i32).contains(&duration)
        || !(0..=MAX_FRAMES as i32).contains(&period)
        || header[25..28].iter().any(|flag| *flag > 1)
    {
        return false;
    }
    if previous == -1 && start < 0 && duration > 0 {
        return false;
    }
    if start > MAX_FRAMES as i32 {
        return false;
    }
    let mut cursor = at + 28;
    if version >= 113 {
        let Some(name_len_bytes) = bytes.get(cursor..cursor + 4) else {
            return false;
        };
        let name_len = i32::from_le_bytes(name_len_bytes.try_into().unwrap());
        if !(0..=4096).contains(&name_len) {
            return false;
        }
        let Some(after_name) = cursor.checked_add(4 + name_len as usize) else {
            return false;
        };
        if after_name > bytes.len() {
            return false;
        }
        cursor = after_name;
    }
    match kind {
        0 | 1 => {
            let transform_size = match version {
                108 => 111,
                109..=110 => 127,
                _ => 135,
            };
            let Some(payload) = cursor.checked_add(transform_size) else {
                return false;
            };
            let Some(length_bytes) = bytes.get(payload..payload + 4) else {
                return false;
            };
            let length = i32::from_le_bytes(length_bytes.try_into().unwrap());
            if !(0..=4096).contains(&length) {
                return false;
            }
            let content_start = payload + 4;
            let Some(content_end) = content_start.checked_add(length as usize) else {
                return false;
            };
            let Some(content_bytes) = bytes.get(content_start..content_end) else {
                return false;
            };
            let (content, errors) = SHIFT_JIS.decode_without_bom_handling(content_bytes);
            if errors || content.contains('\0') {
                return false;
            }
            if kind == 0 {
                if content.contains(':') || content.starts_with(['/', '\\']) {
                    return false;
                }
            } else {
                let Some(font_len_bytes) = bytes.get(content_end + 1..content_end + 5) else {
                    return false;
                };
                let font_len = i32::from_le_bytes(font_len_bytes.try_into().unwrap());
                if !(0..=4096).contains(&font_len) {
                    return false;
                }
                let Some(style_at) = content_end.checked_add(5 + font_len as usize) else {
                    return false;
                };
                let Some(style) = bytes.get(style_at..style_at + 14) else {
                    return false;
                };
                let font_height = i32::from_le_bytes(style[0..4].try_into().unwrap());
                if !(1..=MAX_FONT_HEIGHT).contains(&font_height) {
                    return false;
                }
            }
            true
        }
        2 => {
            let payload_size = if version < 109 { 100 } else { 116 };
            let Some(payload) = bytes.get(cursor..cursor + payload_size) else {
                return false;
            };
            if payload[16] > 2 || payload[17] > 2 {
                return false;
            }
            let op_start = i32::from_le_bytes(payload[18..22].try_into().unwrap());
            let op_end = i32::from_le_bytes(payload[22..26].try_into().unwrap());
            (0..=255).contains(&op_start) && (0..=255).contains(&op_end)
        }
        4 => {
            let Some(length_bytes) = bytes.get(cursor..cursor + 4) else {
                return false;
            };
            let length = i32::from_le_bytes(length_bytes.try_into().unwrap());
            if !(0..=4096).contains(&length) {
                return false;
            }
            let content_start = cursor + 4;
            let Some(content_end) = content_start.checked_add(length as usize) else {
                return false;
            };
            let Some(content_bytes) = bytes.get(content_start..content_end) else {
                return false;
            };
            let (content, errors) = SHIFT_JIS.decode_without_bom_handling(content_bytes);
            if errors
                || content.contains('\0')
                || content.contains(':')
                || content.starts_with(['/', '\\'])
            {
                return false;
            }
            let Some(tail) = bytes.get(content_end..content_end + 18) else {
                return false;
            };
            tail[16] <= 2 && tail[17] <= 2
        }
        _ => false,
    }
}

fn resolve_clip_start(
    index: usize,
    raw_previous: &[Option<usize>],
    authored_starts: &[i32],
    durations: &[u32],
    states: &mut [u8],
    resolved: &mut [u32],
) -> Result<u32, String> {
    match states[index] {
        2 => return Ok(resolved[index]),
        1 => return Err("invalid LCM predecessor reference".into()),
        _ => {}
    }
    states[index] = 1;
    let start = if let Some(prev) = raw_previous[index] {
        let prev_start = resolve_clip_start(
            prev,
            raw_previous,
            authored_starts,
            durations,
            states,
            resolved,
        )?;
        prev_start
            .checked_add(durations[prev])
            .ok_or("LCM timeline overflow")?
    } else if authored_starts[index] >= 0 {
        authored_starts[index] as u32
    } else if durations[index] == 0 {
        0
    } else {
        return Err("negative LCM clip start".into());
    };
    let end = start
        .checked_add(durations[index])
        .ok_or("LCM timeline overflow")?;
    if end > MAX_FRAMES {
        return Err("LCM timeline exceeds frame limit".into());
    }
    resolved[index] = start;
    states[index] = 2;
    Ok(start)
}

pub fn parse(bytes: &[u8]) -> Result<Movie, String> {
    if bytes.len() > MAX_BYTES {
        return Err("LCM exceeds 1 MiB limit".into());
    }
    let mut r = Reader { bytes, offset: 0 };
    let signature = r.take(10)?;
    let version_bytes = r.take(3)?;
    let version = std::str::from_utf8(version_bytes)
        .ok()
        .and_then(|text| text.parse::<u32>().ok())
        .ok_or("invalid LCM version")?;
    if !matches!(signature, b"LiveCinema" | b"LiveMotion") || !(108..=113).contains(&version) {
        return Err(format!(
            "unsupported LCM version {version} (supported: 108-113)"
        ));
    }
    let width = r.int()?;
    let height = r.int()?;
    if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
        return Err("invalid LCM dimensions".into());
    }
    let background = r.int()?;
    if !(-1..=0x00ff_ffff).contains(&background) {
        return Err("invalid LCM background color".into());
    }
    let anchored = r.flag()?;
    let anchor = r.point()?;
    let _parameter = r.int()?;
    // Ancla de cinema: aún no aplicada al layout del lienzo; no bloquear el parseo.
    let _ = (anchored, anchor);

    let count = r.int()?;
    if !(0..=MAX_CLIPS as i32).contains(&count) {
        return Err("invalid LCM clip count".into());
    }
    let count_usize = count as usize;
    let mut clips: Vec<Track> = Vec::with_capacity(count_usize);
    let mut raw_previous_list: Vec<Option<usize>> = Vec::with_capacity(count_usize);
    let mut authored_starts: Vec<i32> = Vec::with_capacity(count_usize);
    let mut durations: Vec<u32> = Vec::with_capacity(count_usize);
    for index in 0..count_usize {
        let kind = r.take(1)?[0];
        let previous_raw = r.int()?;
        if previous_raw < -1 || previous_raw >= count || previous_raw == index as i32 {
            return Err("invalid LCM predecessor reference".into());
        }
        let raw_previous = (previous_raw >= 0).then_some(previous_raw as usize);
        let duration = r.int()?;
        let order = r.int()?;
        let authored_start = r.int()?;
        let period = r.int()?;
        let _clip_parameter = r.int()?;
        // Flags de clip: leídos. La semántica no está en el manual que tenemos.
        let flags = [r.flag()?, r.flag()?, r.flag()?];
        if !(0..=MAX_FRAMES as i32).contains(&duration)
            || !(0..=MAX_FRAMES as i32).contains(&period)
        {
            return Err("invalid LCM clip timing".into());
        }
        raw_previous_list.push(raw_previous);
        authored_starts.push(authored_start);
        durations.push(duration as u32);

        // Kind 0 = imagen, 1 = texto, 2 = figura/rectángulo, 4 = sonido.
        // Otros tipos desconocidos se saltan como opacos buscando el siguiente clip.
        if !matches!(kind, 0 | 1 | 2 | 4) {
            clips.push(Track {
                name: String::new(),
                previous: None,
                start: 0,
                duration: duration as u32,
                order,
                pivot: [0, 0],
                position_start: [0, 0],
                position_end: [0, 0],
                position_curve: [0, 0],
                scale_x: [1.0, 1.0],
                scale_y: [1.0, 1.0],
                scale_curve: [0, 0],
                opacity_start: 255,
                opacity_end: 255,
                period: period as u32,
                flags,
                content: TrackContent::Opaque,
            });
            if index + 1 < count_usize {
                let next = (r.offset..bytes.len())
                    .find(|at| common_header(bytes, *at, index + 1, count_usize, version))
                    .ok_or_else(|| {
                        format!(
                            "could not locate next LCM clip after opaque clip {index} (kind {kind})"
                        )
                    })?;
                r.offset = next;
            } else {
                r.offset = bytes.len();
            }
            continue;
        }

        let clip_name = if version >= 113 {
            r.string()?
        } else {
            String::new()
        };

        if kind == 2 {
            // Clip de figura/rectángulo: posición, opacidad, tamaño, color, borde,
            // campos de recorte/estilo (34 B) y extra de v109+ (16 B).
            let position_start = r.point()?;
            let position_end = r.point()?;
            let position_curve = [r.curve()?, r.curve()?];
            let opacity_start = r.int()?;
            let opacity_end = r.int()?;
            if !(-255..=255).contains(&opacity_start) || !(-255..=255).contains(&opacity_end) {
                return Err(format!(
                    "invalid LCM opacity in clip {index}: ({opacity_start}, {opacity_end})"
                ));
            }
            let _size_start = r.point()?;
            let _size_end = r.point()?;
            let _fill_color = [r.int()?, r.int()?];
            let _border_width = [r.int()?, r.int()?];
            let _border_color = [r.int()?, r.int()?];
            let _figure_tail = r.take(34)?;
            if version >= 109 {
                let _extra = [r.int()?, r.int()?, r.int()?, r.int()?];
            }
            clips.push(Track {
                name: clip_name,
                previous: None,
                start: 0,
                duration: duration as u32,
                order,
                pivot: [0, 0],
                position_start,
                position_end,
                position_curve,
                scale_x: [1.0, 1.0],
                scale_y: [1.0, 1.0],
                scale_curve: [0, 0],
                opacity_start,
                opacity_end,
                period: period as u32,
                flags,
                content: TrackContent::Opaque,
            });
            continue;
        }

        if kind == 4 {
            // Clip de sonido: ruta de audio + volumen inicial/final, paneo inicial/final y curvas.
            let _media = r.media()?;
            let _volume = [r.int()?, r.int()?];
            let _pan = [r.int()?, r.int()?];
            let _curves = [r.curve()?, r.curve()?];
            clips.push(Track {
                name: clip_name,
                previous: None,
                start: 0,
                duration: duration as u32,
                order,
                pivot: [0, 0],
                position_start: [0, 0],
                position_end: [0, 0],
                position_curve: [0, 0],
                scale_x: [1.0, 1.0],
                scale_y: [1.0, 1.0],
                scale_curve: [0, 0],
                opacity_start: 255,
                opacity_end: 255,
                period: period as u32,
                flags,
                content: TrackContent::Opaque,
            });
            continue;
        }

        let is_text = kind == 1;
        let pivot = r.point()?;
        let position_start = r.point()?;
        let position_end = r.point()?;
        let position_curve = [r.curve()?, r.curve()?];
        let angle = if version < 111 {
            [r.real()?, 0.0]
        } else {
            [r.real()?, r.real()?]
        };
        let scale_x = [r.real()?, r.real()?];
        let scale_x_curve = r.curve()?;
        let opacity_start = r.int()?;
        let opacity_end = r.int()?;
        let _angle_curve = r.curve()?;
        let clip_start = [r.point()?, r.point()?];
        let clip_end = [r.point()?, r.point()?];
        let _clip_curve = [r.curve()?, r.curve()?];
        let scale_y = [r.real()?, r.real()?];
        let scale_y_curve = r.curve()?;
        let extra = if version < 109 {
            [0; 4]
        } else {
            [r.int()?, r.int()?, r.int()?, r.int()?]
        };
        let content = if !is_text {
            TrackContent::Image(r.media()?)
        } else {
            let value = r.string()?;
            let _flag0 = r.take(1)?[0];
            let _font_name = r.string()?;
            let font_height = r.int()?;
            let _char_space = r.int()?;
            let font_style_byte = r.take(1)?[0];
            let color = r.int()?;
            let _flag2 = r.take(1)?[0];
            if !(1..=MAX_FONT_HEIGHT).contains(&font_height) {
                return Err(format!("invalid LCM text font height at clip {index}"));
            }
            TrackContent::Text {
                value,
                font_height: font_height as u32,
                font_style: i32::from(font_style_byte),
                color,
            }
        };

        // Escala negativa no tiene sentido de dibujo actual. Ángulo/clip/extra: se
        // aceptan en el parseo; rotación y clip de fuente aún no se aplican al render
        // (pivot + scale sí). **inventado en livenyan** omitir ángulo/clip vs fallar todo el LCM.
        if scale_x
            .iter()
            .chain(scale_y.iter())
            .any(|scale| *scale < 0.0)
        {
            return Err(format!(
                "unsupported negative scale in LCM image clip {index}: scale=({scale_x:?}, {scale_y:?})"
            ));
        }
        if !(-255..=255).contains(&opacity_start) || !(-255..=255).contains(&opacity_end) {
            return Err(format!(
                "invalid LCM opacity in clip {index}: ({opacity_start}, {opacity_end})"
            ));
        }
        let _ = (angle, clip_start, clip_end, extra);
        clips.push(Track {
            name: clip_name,
            previous: None,
            start: 0,
            duration: duration as u32,
            order,
            pivot,
            position_start,
            position_end,
            position_curve,
            scale_x,
            scale_y,
            scale_curve: [scale_x_curve, scale_y_curve],
            opacity_start,
            opacity_end,
            period: period as u32,
            flags,
            content,
        });
    }
    if r.offset != bytes.len() {
        return Err("unexpected trailing data in LCM".into());
    }

    let mut states = vec![0u8; count_usize];
    let mut resolved_starts = vec![0u32; count_usize];
    let mut duration_frames = 0u32;
    for index in 0..count_usize {
        let start = resolve_clip_start(
            index,
            &raw_previous_list,
            &authored_starts,
            &durations,
            &mut states,
            &mut resolved_starts,
        )?;
        let end = start + durations[index];
        duration_frames = duration_frames.max(end);
    }
    for index in 0..count_usize {
        clips[index].start = resolved_starts[index];
        clips[index].previous = raw_previous_list[index].filter(|&prev| {
            matches!(
                (&clips[prev].content, &clips[index].content),
                (TrackContent::Image(_), TrackContent::Image(_))
                    | (TrackContent::Text { .. }, TrackContent::Text { .. })
            )
        });
    }

    Ok(Movie {
        width: width as u32,
        height: height as u32,
        duration_frames,
        clips,
    })
}

impl Movie {
    /// Updates a named clip's property (`SetCinemaProp`).
    /// Returns `Some(new_media)` when an image clip's media path changed so the VM can
    /// prefetch the replacement asset, or `None` when no clip matched / non-media prop updated.
    pub fn set_clip_prop(
        &mut self,
        clip_name: &str,
        prop_str: &str,
        prop_id: Option<i64>,
        value: &str,
    ) -> (bool, Option<String>) {
        let key = prop_str.trim().to_ascii_uppercase();
        let mut matched = false;
        let mut new_media = None;
        for clip in &mut self.clips {
            if !clip.name.eq_ignore_ascii_case(clip_name) {
                continue;
            }
            matched = true;
            match key.as_str() {
                "COP_SOURCE" | "SOURCE" => {
                    if let TrackContent::Image(ref mut media) = clip.content {
                        *media = value.to_string();
                        new_media = Some(value.to_string());
                    }
                }
                "COP_TEXT" | "TEXT" => {
                    if let TrackContent::Text {
                        value: ref mut t, ..
                    } = clip.content
                    {
                        *t = value.to_string();
                    }
                }
                "COP_ALPHA" | "ALPHA" | "OPACITY" => {
                    if let Ok(v) = value.trim().parse::<i32>() {
                        let v = v.clamp(-255, 255);
                        clip.opacity_start = v;
                        clip.opacity_end = v;
                    }
                }
                "COP_LEFT" | "LEFT" | "X" => {
                    if let Ok(v) = value.trim().parse::<i32>() {
                        clip.position_start[0] = v;
                        clip.position_end[0] = v;
                    }
                }
                "COP_TOP" | "TOP" | "Y" => {
                    if let Ok(v) = value.trim().parse::<i32>() {
                        clip.position_start[1] = v;
                        clip.position_end[1] = v;
                    }
                }
                "COP_ZOOMX" | "ZOOMX" | "SCALEX" => {
                    if let Ok(v) = value.trim().parse::<f64>()
                        && v >= 0.0
                    {
                        clip.scale_x = [v, v];
                    }
                }
                "COP_ZOOMY" | "ZOOMY" | "SCALEY" => {
                    if let Ok(v) = value.trim().parse::<f64>()
                        && v >= 0.0
                    {
                        clip.scale_y = [v, v];
                    }
                }
                "COP_COLOR" | "COLOR" => {
                    if let Ok(v) = value.trim().parse::<i32>()
                        && let TrackContent::Text {
                            color: ref mut c, ..
                        } = clip.content
                    {
                        *c = v;
                    }
                }
                _ => match prop_id {
                    // COP_SOURCE (0/1) or PR_SOURCE (3)
                    Some(0 | 1 | 3) => {
                        if let TrackContent::Image(ref mut media) = clip.content {
                            *media = value.to_string();
                            new_media = Some(value.to_string());
                        } else if let TrackContent::Text {
                            value: ref mut t, ..
                        } = clip.content
                        {
                            *t = value.to_string();
                        }
                    }
                    // PR_TEXT (50) or COP_TEXT (2)
                    Some(2 | 50) => {
                        if let TrackContent::Text {
                            value: ref mut t, ..
                        } = clip.content
                        {
                            *t = value.to_string();
                        }
                    }
                    // PR_ALPHA (12)
                    Some(12) => {
                        if let Ok(v) = value.trim().parse::<i32>() {
                            let v = v.clamp(-255, 255);
                            clip.opacity_start = v;
                            clip.opacity_end = v;
                        }
                    }
                    _ => {}
                },
            }
        }
        (matched, new_media)
    }

    pub fn get_clip_prop(
        &self,
        clip_name: &str,
        prop_str: &str,
        prop_id: Option<i64>,
    ) -> Option<String> {
        let clip = self
            .clips
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(clip_name))?;
        let key = prop_str.trim().to_ascii_uppercase();
        match key.as_str() {
            "COP_SOURCE" | "SOURCE" => match &clip.content {
                TrackContent::Image(m) => Some(m.clone()),
                _ => None,
            },
            "COP_TEXT" | "TEXT" => match &clip.content {
                TrackContent::Text { value, .. } => Some(value.clone()),
                _ => None,
            },
            "COP_ALPHA" | "ALPHA" | "OPACITY" => Some(clip.opacity_start.to_string()),
            "COP_LEFT" | "LEFT" | "X" => Some(clip.position_start[0].to_string()),
            "COP_TOP" | "TOP" | "Y" => Some(clip.position_start[1].to_string()),
            "COP_COLOR" | "COLOR" => match &clip.content {
                TrackContent::Text { color, .. } => Some(color.to_string()),
                _ => None,
            },
            _ => match prop_id {
                Some(0 | 1 | 3) => match &clip.content {
                    TrackContent::Image(m) => Some(m.clone()),
                    TrackContent::Text { value, .. } => Some(value.clone()),
                    _ => None,
                },
                Some(2 | 50) => match &clip.content {
                    TrackContent::Text { value, .. } => Some(value.clone()),
                    _ => None,
                },
                Some(12) => Some(clip.opacity_start.to_string()),
                _ => None,
            },
        }
    }

    /// Último clip de imagen que llega al final de la línea, si lo hay.
    /// `REPEAT` repite ese tramo; los clips anteriores no vuelven.
    /// Un cine solo de texto no entra aquí y la línea se repite entera.
    pub fn image_tail_loop(&self) -> Option<(u32, u32)> {
        let clip = self.clips.iter().rev().find(|clip| {
            matches!(clip.content, TrackContent::Image(_))
                && clip.duration > 0
                && clip.start.saturating_add(clip.duration) >= self.duration_frames
        })?;
        let len = if clip.period > 0 {
            clip.period
        } else {
            clip.duration
        };
        (len > 0).then_some((clip.start, len))
    }

    pub fn sprites_at(&self, elapsed_ms: f64) -> Vec<Sprite> {
        let mut sprites: Vec<_> = self
            .active_tracks(elapsed_ms)
            .into_iter()
            .filter_map(|active| {
                let TrackContent::Image(media) = &self.clips[active.index].content else {
                    return None;
                };
                Some((
                    active.track.order,
                    active.index,
                    Sprite {
                        media: media.clone(),
                        x: active.x as f32,
                        y: active.y as f32,
                        scale_x: active.scale_x as f32,
                        scale_y: active.scale_y as f32,
                        alpha: active.alpha,
                        shown_ms: active.shown_ms,
                    },
                ))
            })
            .collect();
        sprites.sort_by_key(|(order, index, _)| (*order, *index));
        sprites.into_iter().map(|(_, _, sprite)| sprite).collect()
    }

    pub fn texts_at(&self, elapsed_ms: f64) -> Vec<TextSprite> {
        let mut texts: Vec<_> = self
            .active_tracks(elapsed_ms)
            .into_iter()
            .filter_map(|active| {
                let TrackContent::Text {
                    value,
                    font_height,
                    font_style,
                    color,
                } = &self.clips[active.index].content
                else {
                    return None;
                };
                if value.is_empty() {
                    return None;
                }
                Some((
                    self.clips[active.index].order,
                    active.index,
                    TextSprite {
                        value: value.clone(),
                        x: active.x as f32,
                        y: active.y as f32,
                        alpha: active.alpha,
                        font_height: ((*font_height as f64) * active.scale_y)
                            .round()
                            .max(1.0) as u32,
                        font_style: *font_style,
                        color: *color,
                    },
                ))
            })
            .collect();
        texts.sort_by_key(|(order, index, _)| (*order, *index));
        texts.into_iter().map(|(_, _, text)| text).collect()
    }

    fn active_tracks(&self, elapsed_ms: f64) -> Vec<ActiveTrack<'_>> {
        let frame = ((elapsed_ms.max(0.0) * 60.0 / 1000.0).round() as u32)
            .min(self.duration_frames.saturating_sub(1));
        let mut superseded = vec![false; self.clips.len()];
        for clip in &self.clips {
            if frame >= clip.start
                && let Some(previous) = clip.previous
            {
                superseded[previous] = true;
            }
        }
        self.clips
            .iter()
            .enumerate()
            .filter_map(|(index, clip)| {
                if frame < clip.start
                    || frame >= clip.start.saturating_add(clip.duration)
                    || superseded[index]
                {
                    return None;
                }
                let t = frame
                    .saturating_sub(clip.start)
                    .min(clip.duration.saturating_sub(1));
                let from = clip
                    .previous
                    .map_or(clip.position_start, |prev| self.clips[prev].position_end);
                let x = interpolate(
                    from[0],
                    clip.position_end[0],
                    clip.position_curve[0],
                    t,
                    clip.duration,
                );
                let y = interpolate(
                    from[1],
                    clip.position_end[1],
                    clip.position_curve[1],
                    t,
                    clip.duration,
                );
                let alpha_from = clip
                    .previous
                    .map_or(clip.opacity_start, |prev| self.clips[prev].opacity_end);
                let alpha = interpolate(
                    opaque(alpha_from),
                    opaque(clip.opacity_end),
                    0,
                    t,
                    clip.duration,
                )
                .clamp(0, 255) as u8;
                let scale_x_from = clip
                    .previous
                    .map_or(clip.scale_x[0], |prev| self.clips[prev].scale_x[1]);
                let scale_y_from = clip
                    .previous
                    .map_or(clip.scale_y[0], |prev| self.clips[prev].scale_y[1]);
                let scale_x = interpolate_real(
                    scale_x_from,
                    clip.scale_x[1],
                    clip.scale_curve[0],
                    t,
                    clip.duration,
                );
                let scale_y = interpolate_real(
                    scale_y_from,
                    clip.scale_y[1],
                    clip.scale_curve[1],
                    t,
                    clip.duration,
                );
                // Posición del track = dónde cae el pivot; el draw usa esquina superior-izquierda.
                let x = (x as f64 - clip.pivot[0] as f64 * scale_x).round() as i32;
                let y = (y as f64 - clip.pivot[1] as f64 * scale_y).round() as i32;
                let shown_ms = f64::from(t) * (1000.0 / 60.0);
                Some(ActiveTrack {
                    index,
                    track: clip,
                    x,
                    y,
                    alpha,
                    scale_x,
                    scale_y,
                    shown_ms,
                })
            })
            .collect()
    }
}

fn opaque(alpha: i32) -> i32 {
    if alpha == 0 { 255 } else { alpha }
}

fn interpolate(from: i32, to: i32, curve: u8, t: u32, duration: u32) -> i32 {
    if t == 0 {
        return from;
    }
    if duration <= 1 || t >= duration - 1 {
        return to;
    }
    let n = duration as f64;
    let t = t as f64;
    let progress = match curve {
        0 => t / (n - 1.0),
        1 => 1.0 - ((n - t - 1.0) * std::f64::consts::FRAC_PI_2 / n).sin(),
        _ => (t * std::f64::consts::FRAC_PI_2 / n).sin(),
    };
    (from as f64 + (to - from) as f64 * progress).round() as i32
}

fn interpolate_real(from: f64, to: f64, curve: u8, t: u32, duration: u32) -> f64 {
    if t == 0 {
        return from;
    }
    if duration <= 1 || t >= duration - 1 {
        return to;
    }
    let n = duration as f64;
    let t = t as f64;
    let progress = match curve {
        0 => t / (n - 1.0),
        1 => 1.0 - ((n - t - 1.0) * std::f64::consts::FRAC_PI_2 / n).sin(),
        _ => (t * std::f64::consts::FRAC_PI_2 / n).sin(),
    };
    from + (to - from) * progress
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_i32(out: &mut Vec<u8>, value: i32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_point(out: &mut Vec<u8>, point: [i32; 2]) {
        push_i32(out, point[0]);
        push_i32(out, point[1]);
    }

    fn push_real(out: &mut Vec<u8>, value: f64) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn simple_movie() -> Vec<u8> {
        let mut out = b"LiveCinema112".to_vec();
        push_point(&mut out, [320, 240]);
        push_i32(&mut out, -1);
        out.push(0);
        push_point(&mut out, [0, 0]);
        push_i32(&mut out, 0);
        push_i32(&mut out, 1);
        out.push(0);
        push_i32(&mut out, -1);
        push_i32(&mut out, 2);
        push_i32(&mut out, 0);
        push_i32(&mut out, 0);
        push_i32(&mut out, 1);
        push_i32(&mut out, 0);
        out.extend_from_slice(&[0, 0, 0]);
        push_point(&mut out, [0, 0]);
        push_point(&mut out, [10, 20]);
        push_point(&mut out, [30, 40]);
        out.extend_from_slice(&[0, 0]);
        push_real(&mut out, 0.0);
        push_real(&mut out, 0.0);
        push_real(&mut out, 1.0);
        push_real(&mut out, 1.0);
        out.push(0);
        push_i32(&mut out, 1);
        push_i32(&mut out, 0);
        out.push(0);
        for _ in 0..4 {
            push_point(&mut out, [0, 0]);
        }
        out.extend_from_slice(&[0, 0]);
        push_real(&mut out, 1.0);
        push_real(&mut out, 1.0);
        out.push(0);
        for _ in 0..4 {
            push_i32(&mut out, 0);
        }
        let media = "image.gal".as_bytes();
        push_i32(&mut out, media.len() as i32);
        out.extend_from_slice(media);
        out
    }

    fn text_movie() -> Vec<u8> {
        text_movie_version(112)
    }

    fn text_movie_version(version: u32) -> Vec<u8> {
        let signature = format!("LiveCinema{version}");
        let mut out = signature.into_bytes();
        push_point(&mut out, [80, 24]);
        push_i32(&mut out, -1);
        out.push(0);
        push_point(&mut out, [0, 0]);
        push_i32(&mut out, 0);
        push_i32(&mut out, 2);
        for (text, start) in [("scene A", 0), ("scene B", 2)] {
            out.push(1);
            for value in [-1, 2, 1, start, 0, 0] {
                push_i32(&mut out, value);
            }
            out.extend_from_slice(&[0; 3]);
            if version >= 113 {
                push_i32(&mut out, 0);
            }
            push_point(&mut out, [0, 0]);
            push_point(&mut out, [16, 0]);
            push_point(&mut out, [16, 0]);
            out.extend_from_slice(&[0; 2]);
            push_real(&mut out, 0.0);
            if version >= 111 {
                push_real(&mut out, 0.0);
            }
            push_real(&mut out, 1.0);
            push_real(&mut out, 1.0);
            out.push(0);
            push_i32(&mut out, 255);
            push_i32(&mut out, 255);
            out.push(0);
            for _ in 0..4 {
                push_point(&mut out, [0, 0]);
            }
            out.extend_from_slice(&[0; 2]);
            push_real(&mut out, 1.0);
            push_real(&mut out, 1.0);
            out.push(0);
            if version >= 109 {
                for _ in 0..4 {
                    push_i32(&mut out, 0);
                }
            }
            push_i32(&mut out, text.len() as i32);
            out.extend_from_slice(text.as_bytes());
            out.extend_from_slice(&[0; 5]);
            push_i32(&mut out, 24);
            push_i32(&mut out, 0);
            out.push(0);
            push_i32(&mut out, 0x00FF_FFFF);
            out.push(0);
        }
        out
    }

    fn legacy_opaque_movie() -> Vec<u8> {
        let mut out = b"LiveCinema108".to_vec();
        push_point(&mut out, [80, 24]);
        push_i32(&mut out, -1);
        out.push(0);
        push_point(&mut out, [0, 0]);
        push_i32(&mut out, 0);
        push_i32(&mut out, 1);
        out.push(2);
        for value in [-1, 1, 0, 0, 0, 0] {
            push_i32(&mut out, value);
        }
        out.extend_from_slice(&[0; 3]);
        // Kind 2 payload in v108 is 100 bytes (no v109+ 16-byte extra).
        out.extend_from_slice(&[0; 100]);
        out
    }

    fn push_header(out: &mut Vec<u8>, version: u32, size: [i32; 2], count: i32) {
        out.extend_from_slice(format!("LiveCinema{version}").as_bytes());
        push_point(out, size);
        push_i32(out, -1);
        out.push(0);
        push_point(out, [0, 0]);
        push_i32(out, 0);
        push_i32(out, count);
    }

    fn push_str(out: &mut Vec<u8>, s: &str) {
        let raw = crate::util::to_cp932(s);
        push_i32(out, raw.len() as i32);
        out.extend_from_slice(&raw);
    }

    fn push_image_clip(
        out: &mut Vec<u8>,
        version: u32,
        prev: i32,
        dur: i32,
        order: i32,
        start: i32,
        pos_start: [i32; 2],
        pos_end: [i32; 2],
        opacity: [i32; 2],
        media: &str,
    ) {
        out.push(0);
        for value in [prev, dur, order, start, 1, 0] {
            push_i32(out, value);
        }
        out.extend_from_slice(&[0; 3]);
        if version >= 113 {
            push_i32(out, 0);
        }
        push_point(out, [0, 0]); // pivot
        push_point(out, pos_start);
        push_point(out, pos_end);
        out.extend_from_slice(&[0, 0]); // position_curve
        push_real(out, 0.0);
        if version >= 111 {
            push_real(out, 0.0);
        }
        push_real(out, 1.0);
        push_real(out, 1.0);
        out.push(0);
        push_i32(out, opacity[0]);
        push_i32(out, opacity[1]);
        out.push(0);
        for _ in 0..4 {
            push_point(out, [0, 0]);
        }
        out.extend_from_slice(&[0, 0]);
        push_real(out, 1.0);
        push_real(out, 1.0);
        out.push(0);
        if version >= 109 {
            for _ in 0..4 {
                push_i32(out, 0);
            }
        }
        push_str(out, media);
    }

    fn push_rect_clip(
        out: &mut Vec<u8>,
        version: u32,
        prev: i32,
        dur: i32,
        order: i32,
        start: i32,
        size: [i32; 2],
        opacity: [i32; 2],
        color: i32,
    ) {
        out.push(2);
        for value in [prev, dur, order, start, 0, 0] {
            push_i32(out, value);
        }
        out.extend_from_slice(&[0; 3]);
        if version >= 113 {
            push_i32(out, 0);
        }
        push_point(out, [0, 0]); // pos_start
        push_point(out, [0, 0]); // pos_end
        out.extend_from_slice(&[0, 0]); // pos_curve
        push_i32(out, opacity[0]);
        push_i32(out, opacity[1]);
        push_point(out, size); // size_start (e.g. 540 = 0x021c -> byte 0x1c = 28)
        push_point(out, size); // size_end
        push_i32(out, color);
        push_i32(out, color);
        push_i32(out, 0); // border_width_start
        push_i32(out, 0); // border_width_end
        push_i32(out, 0); // border_color_start
        push_i32(out, 0); // border_color_end
        out.extend_from_slice(&[0; 34]);
        if version >= 109 {
            for _ in 0..4 {
                push_i32(out, 0);
            }
        }
    }

    fn push_sound_clip(
        out: &mut Vec<u8>,
        version: u32,
        dur: i32,
        order: i32,
        start: i32,
        media: &str,
        vol: [i32; 2],
        curves: [u8; 2],
    ) {
        out.push(4);
        for value in [-1, dur, order, start, dur, 0] {
            push_i32(out, value);
        }
        out.extend_from_slice(&[0; 3]);
        if version >= 113 {
            push_i32(out, 0);
        }
        push_str(out, media);
        push_i32(out, vol[0]);
        push_i32(out, vol[1]);
        push_i32(out, 0);
        push_i32(out, 0);
        out.extend_from_slice(&curves);
    }

    #[test]
    fn parses_and_samples_simple_image_movie() {
        let movie = parse(&simple_movie()).unwrap();
        assert_eq!(
            (movie.width, movie.height, movie.duration_frames),
            (320, 240, 2)
        );
        assert_eq!(movie.sprites_at(0.0).len(), 1);
        let final_sprite = &movie.sprites_at(1000.0 / 60.0)[0];
        assert_eq!(
            (final_sprite.x, final_sprite.y, final_sprite.alpha),
            (30.0, 40.0, 255)
        );
        assert_eq!((final_sprite.scale_x, final_sprite.scale_y), (1.0, 1.0));
        assert_eq!(final_sprite.media, "image.gal");
    }

    #[test]
    fn samples_animated_scale_tracks() {
        let mut movie = parse(&simple_movie()).unwrap();
        movie.clips[0].scale_y = [0.0, 1.0];
        assert_eq!(movie.sprites_at(0.0)[0].scale_y, 0.0);
        assert_eq!(movie.sprites_at(1000.0 / 60.0)[0].scale_y, 1.0);
    }

    #[test]
    fn pivot_offsets_sprite_top_left_by_scaled_anchor() {
        let mut movie = parse(&simple_movie()).unwrap();
        movie.clips[0].pivot = [10, 5];
        movie.clips[0].scale_x = [2.0, 2.0];
        movie.clips[0].scale_y = [2.0, 2.0];
        // position_end en t=end es (30,40); esquina = pos - pivot*scale
        let sprite = &movie.sprites_at(1000.0 / 60.0)[0];
        assert_eq!((sprite.x, sprite.y), (10.0, 30.0));
        assert_eq!((sprite.scale_x, sprite.scale_y), (2.0, 2.0));
    }

    #[test]
    fn accepts_non_zero_pivot_without_rejecting_movie() {
        let mut bytes = simple_movie();
        // En simple_movie el pivot es el primer point tras los 3 flags del clip (ceros).
        // Sustituir [0,0] del pivot por [298,43]: tras flags hay push_point([0,0]) = 8 bytes.
        let marker = b"image.gal";
        let media_at = bytes
            .windows(marker.len())
            .position(|w| w == marker)
            .expect("media name");
        // El pivot queda 8 bytes (point) antes de position_start; se regenera el LCM.
        let _ = (media_at, &mut bytes);
        let movie = parse(&{
            let mut out = simple_movie();
            // Bytes del pivot: inmediatamente después de 3 flags (0,0,0) del primer clip.
            // Cabecera LiveCinema112 (13) + w/h (8) + bg(4) + flag(1) + anchor(8) + param(4) + count(4)
            // = 42; clip: kind(1)+prev(4)+dur(4)+order(4)+start(4)+period(4)+param(4)+flags(3)=28 → offset 70.
            let pivot_off = 13 + 8 + 4 + 1 + 8 + 4 + 4 + 1 + 4 + 4 + 4 + 4 + 4 + 4 + 3;
            assert_eq!(&out[pivot_off..pivot_off + 8], &[0u8; 8]);
            out[pivot_off..pivot_off + 4].copy_from_slice(&298i32.to_le_bytes());
            out[pivot_off + 4..pivot_off + 8].copy_from_slice(&43i32.to_le_bytes());
            out
        })
        .unwrap();
        assert_eq!(movie.clips[0].pivot, [298, 43]);
    }

    #[test]
    fn parses_and_samples_text_tracks() {
        let movie = parse(&text_movie()).unwrap();
        assert!(movie.sprites_at(0.0).is_empty());
        assert_eq!(movie.texts_at(0.0)[0].value, "scene A");
        assert_eq!(movie.texts_at(1000.0 / 60.0)[0].value, "scene A");
        assert_eq!(movie.texts_at(2.0 * 1000.0 / 60.0)[0].value, "scene B");
    }

    #[test]
    fn parses_legacy_108_text_tracks() {
        let movie = parse(&text_movie_version(108)).unwrap();
        assert_eq!(movie.clips.len(), 2);
        assert_eq!(movie.texts_at(0.0)[0].value, "scene A");
        assert_eq!(movie.texts_at(2.0 * 1000.0 / 60.0)[0].value, "scene B");
    }

    #[test]
    fn keeps_opaque_legacy_tracks_without_breaking_movie_parsing() {
        let movie = parse(&legacy_opaque_movie()).unwrap();
        assert_eq!(movie.clips.len(), 1);
        assert!(matches!(movie.clips[0].content, TrackContent::Opaque));
    }

    #[test]
    fn image_playlist_repeat_keeps_the_last_clip() {
        let clip = |start: u32, dur: u32, name: &str| Track {
            name: String::new(),
            previous: None,
            start,
            duration: dur,
            order: 1,
            pivot: [0, 0],
            position_start: [0, 0],
            position_end: [0, 0],
            position_curve: [0, 0],
            scale_x: [1.0, 1.0],
            scale_y: [1.0, 1.0],
            scale_curve: [0, 0],
            opacity_start: 255,
            opacity_end: 255,
            period: dur,
            flags: [false, false, false],
            content: TrackContent::Image(name.into()),
        };
        let movie = Movie {
            width: 8,
            height: 8,
            duration_frames: 160,
            clips: vec![clip(0, 96, "a.gal"), clip(96, 64, "b.gal")],
        };
        assert_eq!(movie.image_tail_loop(), Some((96, 64)));
        assert_eq!(movie.sprites_at(0.0)[0].media, "a.gal");
        assert_eq!(movie.sprites_at(0.0)[0].shown_ms, 0.0);
        let into_b = 96.0 * 1000.0 / 60.0;
        assert_eq!(movie.sprites_at(into_b)[0].media, "b.gal");
        assert!(movie.sprites_at(into_b)[0].shown_ms < 1.0);
    }

    #[test]
    fn parses_legacy_109_and_113_tracks() {
        let m109 = parse(&text_movie_version(109)).unwrap();
        assert_eq!(m109.clips.len(), 2);
        assert_eq!(m109.texts_at(0.0)[0].value, "scene A");

        let m113 = parse(&text_movie_version(113)).unwrap();
        assert_eq!(m113.clips.len(), 2);
        assert_eq!(m113.texts_at(0.0)[0].value, "scene A");
    }

    #[test]
    fn parses_text_tracks_with_explicit_font_name() {
        let mut out = b"LiveCinema113".to_vec();
        push_point(&mut out, [120, 40]);
        push_i32(&mut out, -1);
        out.push(0);
        push_point(&mut out, [0, 0]);
        push_i32(&mut out, 0);
        push_i32(&mut out, 1);
        out.push(1); // text track
        for value in [-1, 10, 0, 0, 10, 0] {
            push_i32(&mut out, value);
        }
        out.extend_from_slice(&[0; 3]);
        push_i32(&mut out, 0); // clip_name (v113)
        push_point(&mut out, [0, 0]);
        push_point(&mut out, [4, 2]);
        push_point(&mut out, [4, 2]);
        out.extend_from_slice(&[0; 2]);
        push_real(&mut out, 0.0);
        push_real(&mut out, 0.0);
        push_real(&mut out, 1.0);
        push_real(&mut out, 1.0);
        out.push(0);
        push_i32(&mut out, 255);
        push_i32(&mut out, 255);
        out.push(0);
        for _ in 0..4 {
            push_point(&mut out, [0, 0]);
        }
        out.extend_from_slice(&[0; 2]);
        push_real(&mut out, 1.0);
        push_real(&mut out, 1.0);
        out.push(0);
        for _ in 0..4 {
            push_i32(&mut out, 0);
        }
        let text = b"NEW";
        push_i32(&mut out, text.len() as i32);
        out.extend_from_slice(text);
        out.push(1); // flag0
        let font_name = crate::util::to_cp932("ＭＳ Ｐ明朝");
        push_i32(&mut out, font_name.len() as i32);
        out.extend_from_slice(&font_name);
        push_i32(&mut out, 40); // font_height
        push_i32(&mut out, 0); // font_style
        out.push(3); // flag1
        push_i32(&mut out, 0x00FF_EE00); // color
        out.push(0); // flag2

        let movie = parse(&out).unwrap();
        let texts = movie.texts_at(0.0);
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].value, "NEW");
        assert_eq!(texts[0].font_height, 40);
        assert_eq!(texts[0].color, 0x00FF_EE00);
    }

    #[test]
    fn rejects_unsupported_lcm_versions() {
        assert!(
            parse(b"LiveCinema107")
                .unwrap_err()
                .contains("unsupported LCM version")
        );
        assert!(
            parse(b"LiveCinema114")
                .unwrap_err()
                .contains("unsupported LCM version")
        );
    }

    #[test]
    fn parses_consecutive_kind2_rects_between_images_without_curve_desync() {
        // Mirrors 呪殺編右クリック.lcm: Image -> chained Rect -> Rect -> Image (960x540, 540=0x021c).
        let mut out = Vec::new();
        push_header(&mut out, 112, [960, 540], 4);
        push_image_clip(&mut out, 112, -1, 289, 2, 10, [0, 0], [0, 0], [0, 0], "blur.gal");
        push_rect_clip(&mut out, 112, -1, 10, 1, 0, [960, 540], [1, 0], 0x80);
        push_rect_clip(&mut out, 112, 1, 10, 1, 0, [960, 540], [0, 1], 0x80);
        push_image_clip(&mut out, 112, -1, 280, 3, 20, [0, 0], [0, 0], [1, 0], "wall.gal");

        let movie = parse(&out).unwrap();
        assert_eq!(movie.clips.len(), 4);
        assert_eq!(movie.duration_frames, 300);
        assert_eq!(movie.clips[2].start, 10);
        assert!(matches!(movie.clips[1].content, TrackContent::Opaque));
        assert!(matches!(movie.clips[2].content, TrackContent::Opaque));
        let mid = movie.sprites_at(500.0);
        assert_eq!(mid.len(), 2);
        assert_eq!(mid[0].media, "blur.gal");
        assert_eq!(mid[1].media, "wall.gal");
    }

    #[test]
    fn parses_trailing_kind2_rects_without_trailing_data_error() {
        // Mirrors セーブ背景.lcm: chained Images followed by two trailing Kind 2 Rect clips.
        let mut out = Vec::new();
        push_header(&mut out, 112, [960, 540], 4);
        push_image_clip(&mut out, 112, -1, 180, 1, 0, [0, 0], [-480, 0], [0, 0], "bg.gal");
        push_image_clip(&mut out, 112, 0, 180, 1, 0, [-480, 0], [-960, 0], [0, 0], "bg.gal");
        push_rect_clip(&mut out, 112, -1, 20, 2, 0, [960, 540], [0, 1], 0);
        push_rect_clip(&mut out, 112, -1, 20, 2, 340, [960, 540], [1, 0], 0);

        let movie = parse(&out).unwrap();
        assert_eq!(movie.clips.len(), 4);
        assert_eq!(movie.duration_frames, 360);
        assert_eq!(movie.clips[1].start, 180);
        assert_eq!(movie.clips[1].previous, Some(0));
        let end_sprites = movie.sprites_at(359.0 * 1000.0 / 60.0);
        assert_eq!(end_sprites.len(), 1);
        assert_eq!(end_sprites[0].media, "bg.gal");
        assert_eq!(end_sprites[0].x, -960.0);
    }

    #[test]
    fn parses_interleaved_v113_kind4_sound_and_image_clips() {
        // Mirrors 時計.lcm and 残酷.lcm: v113 Image and consecutive Sound (kind 4) clips.
        let mut out = Vec::new();
        push_header(&mut out, 113, [960, 540], 5);
        push_image_clip(&mut out, 113, -1, 60, 1, 0, [0, 0], [0, 0], [0, 0], "clock.gal");
        push_sound_clip(&mut out, 113, 60, 5, 0, "se\\tick1.ogg", [0, 250], [0, 0]);
        push_sound_clip(&mut out, 113, 60, 6, 60, "se\\tick2.ogg", [250, 500], [1, 0]);
        push_image_clip(&mut out, 113, -1, 30, 2, 60, [10, 20], [10, 20], [0, 1], "hand.gal");
        push_sound_clip(&mut out, 113, 33, 7, 60, "se\\chime.ogg", [900, 900], [0, 0]);

        let movie = parse(&out).unwrap();
        assert_eq!(movie.clips.len(), 5);
        assert_eq!(movie.duration_frames, 120);
        assert!(matches!(movie.clips[1].content, TrackContent::Opaque));
        assert!(matches!(movie.clips[2].content, TrackContent::Opaque));
        let at_60 = movie.sprites_at(60.0 * 1000.0 / 60.0);
        assert_eq!(at_60.len(), 1);
        assert_eq!(at_60[0].media, "hand.gal");
        assert_eq!((at_60[0].x, at_60[0].y, at_60[0].alpha), (10.0, 20.0, 255));
    }

    #[test]
    fn resolves_forward_predecessor_references_and_rejects_cycles() {
        // Mirrors バースデイエンド.lcm: clip[0] references clip[1] ahead in the table.
        let mut out = Vec::new();
        push_header(&mut out, 112, [320, 240], 2);
        push_image_clip(&mut out, 112, 1, 20, 1, 0, [50, 0], [100, 0], [0, 0], "b.gal");
        push_image_clip(&mut out, 112, -1, 30, 1, 10, [0, 0], [50, 0], [0, 0], "a.gal");

        let movie = parse(&out).unwrap();
        assert_eq!(movie.clips[1].start, 10);
        assert_eq!(movie.clips[0].start, 40);
        assert_eq!(movie.clips[0].previous, Some(1));
        assert_eq!(movie.duration_frames, 60);
        assert_eq!(movie.sprites_at(10.0 * 1000.0 / 60.0)[0].media, "a.gal");
        assert_eq!(movie.sprites_at(40.0 * 1000.0 / 60.0)[0].media, "b.gal");
        assert_eq!(movie.sprites_at(40.0 * 1000.0 / 60.0)[0].x, 50.0);

        // Cyclic predecessors must still be rejected.
        let mut cyclic = Vec::new();
        push_header(&mut cyclic, 112, [320, 240], 2);
        push_image_clip(&mut cyclic, 112, 1, 10, 1, 0, [0, 0], [0, 0], [0, 0], "a.gal");
        push_image_clip(&mut cyclic, 112, 0, 10, 1, 0, [0, 0], [0, 0], [0, 0], "b.gal");
        assert!(
            parse(&cyclic)
                .unwrap_err()
                .contains("invalid LCM predecessor reference")
        );
    }

    #[test]
    fn accepts_zero_duration_clips_and_large_text_font_height() {
        // Mirrors 始動舌.lcm (chained dur=0) and サクラ.lcm (unscheduled dur=0, start=-1).
        let mut out = Vec::new();
        push_header(&mut out, 112, [320, 240], 4);
        push_image_clip(&mut out, 112, -1, 10, 1, 0, [0, 0], [0, 0], [0, 0], "f0.gal");
        push_image_clip(&mut out, 112, 0, 0, 1, 5, [0, 0], [0, 0], [0, 0], "f1.gal");
        push_image_clip(&mut out, 112, 1, 10, 1, 0, [0, 0], [0, 0], [0, 0], "f2.gal");
        push_image_clip(&mut out, 112, -1, 0, 2, -1, [0, 0], [0, 0], [0, 0], "unused.gal");

        let movie = parse(&out).unwrap();
        assert_eq!(movie.duration_frames, 20);
        assert_eq!(movie.clips[1].start, 10);
        assert_eq!(movie.clips[2].start, 10);
        assert_eq!(movie.clips[3].start, 0);
        assert_eq!(movie.sprites_at(0.0).len(), 1);
        assert_eq!(movie.sprites_at(0.0)[0].media, "f0.gal");
        assert_eq!(movie.sprites_at(10.0 * 1000.0 / 60.0)[0].media, "f2.gal");

        // Negative start with positive duration is still rejected.
        let mut bad_start = Vec::new();
        push_header(&mut bad_start, 112, [320, 240], 1);
        push_image_clip(&mut bad_start, 112, -1, 10, 1, -1, [0, 0], [0, 0], [0, 0], "bad.gal");
        assert!(
            parse(&bad_start)
                .unwrap_err()
                .contains("negative LCM clip start")
        );

        // Large text font height (600px, as in 裏ルート決定.lcm) is accepted.
        let mut big_text = text_movie_version(113);
        let text_pos = big_text
            .windows(b"scene A".len())
            .position(|w| w == b"scene A")
            .expect("scene A");
        // After "scene A" (7 bytes): flag0(1) + font_name_len(4) = +5 -> font_height(4).
        let fh_off = text_pos + b"scene A".len() + 5;
        assert_eq!(&big_text[fh_off..fh_off + 4], &24i32.to_le_bytes());
        big_text[fh_off..fh_off + 4].copy_from_slice(&600i32.to_le_bytes());
        let parsed_text = parse(&big_text).unwrap();
        assert_eq!(parsed_text.texts_at(0.0)[0].font_height, 600);

        // Out-of-range font heights are still rejected.
        big_text[fh_off..fh_off + 4].copy_from_slice(&(MAX_FONT_HEIGHT + 1).to_le_bytes());
        assert!(
            parse(&big_text)
                .unwrap_err()
                .contains("invalid LCM text font height")
        );
    }

    #[test]
    fn skips_unknown_opaque_clip_kind_followed_by_image() {
        let mut out = Vec::new();
        push_header(&mut out, 112, [320, 240], 2);
        // Unknown kind 5 with arbitrary payload followed by a valid kind 0 clip.
        out.push(5);
        for value in [-1, 10, 1, 0, 0, 0] {
            push_i32(&mut out, value);
        }
        out.extend_from_slice(&[0; 3]);
        out.extend_from_slice(&[0xAA; 24]);
        push_image_clip(&mut out, 112, -1, 15, 2, 10, [5, 6], [5, 6], [0, 0], "after.gal");

        let movie = parse(&out).unwrap();
        assert_eq!(movie.clips.len(), 2);
        assert!(matches!(movie.clips[0].content, TrackContent::Opaque));
        assert_eq!(movie.sprites_at(10.0 * 1000.0 / 60.0)[0].media, "after.gal");
    }

    #[test]
    fn parses_live_motion_lmt_header_and_clip_props() {
        let mut out = Vec::new();
        push_header(&mut out, 113, [960, 540], 1);
        out[..10].copy_from_slice(b"LiveMotion");
        push_image_clip(&mut out, 113, -1, 30, 1, 0, [10, 20], [10, 20], [0, 0], "face.gal");

        let mut movie = parse(&out).unwrap();
        assert_eq!((movie.width, movie.height, movie.duration_frames), (960, 540, 30));
        assert_eq!(movie.sprites_at(0.0)[0].media, "face.gal");

        // Verify named clip SetCinemaProp / GetCinemaProp roundtrip.
        movie.clips[0].name = "chara".into();
        let (ok, new_media) = movie.set_clip_prop("chara", "COP_SOURCE", None, "face2.gal");
        assert!(ok);
        assert_eq!(new_media.as_deref(), Some("face2.gal"));
        assert_eq!(
            movie.get_clip_prop("chara", "COP_SOURCE", None).as_deref(),
            Some("face2.gal")
        );

        // LiveMotion111 stores two f64 angles ([angle_start, angle_end]), matching v112+.
        let mut lmt111 = Vec::new();
        push_header(&mut lmt111, 111, [960, 540], 1);
        lmt111[..10].copy_from_slice(b"LiveMotion");
        push_image_clip(
            &mut lmt111,
            111,
            -1,
            30,
            1,
            0,
            [480, 270],
            [480, 270],
            [0, 0],
            "akagao.gal",
        );
        let parsed111 = parse(&lmt111).unwrap();
        assert_eq!(
            (parsed111.width, parsed111.height, parsed111.duration_frames),
            (960, 540, 30)
        );
        assert_eq!(parsed111.sprites_at(0.0)[0].media, "akagao.gal");
    }
}
