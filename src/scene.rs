//! Modelo de objetos de pantalla (ImgNew/MesNew/BoxNew/TileNew/Button/…).

use crate::lsb::expr::Value;
use crate::lsb::{CmdType, Prop, names::prop_id};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;

/// Nombre de la capa raíz (pantalla) en LiveMaker: el carácter 0x01.
pub const ROOT: &str = "\u{1}";

/// LiveMaker `TLiveLayerType` (`LT_*`) component type ordinals used by `ListCompo`,
/// `CreateObject`, and `Prop::COMPOTYPE` (primary source: LiveMaker3 runtime RTTI &
/// `docs/livenovel/calc.html`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LayerType {
    None = 0,
    Audio = 1,
    Box = 2,
    Button = 3,
    Cinema = 4,
    Edit = 5,
    Fire = 6,
    Http = 7,
    Images = 8,
    Label = 9,
    Map = 10,
    Memo = 11,
    Menu = 12,
    Mes = 13,
    Particle = 14,
    Timer = 15,
    Video = 16,
    Sound = 17,
    MapImg = 18,
    Wave = 19,
    Tile = 20,
    Slider = 21,
    Scrollbar = 22,
    Gauge = 23,
    CgLabel = 24,
    PrevMenu = 25,
    PropMotion = 26,
    Cabinet = 27,
}

impl LayerType {
    pub fn from_cmd(c: u8) -> u8 {
        match CmdType::from(c) {
            CmdType::BoxNew => Self::Box as u8,
            CmdType::Button => Self::Button as u8,
            CmdType::Cinema => Self::Cinema as u8,
            CmdType::EditNew => Self::Edit as u8,
            CmdType::FireNew => Self::Fire as u8,
            CmdType::ImgNew => Self::Images as u8,
            CmdType::Caption => Self::Label as u8,
            CmdType::MemoNew => Self::Memo as u8,
            CmdType::Menu => Self::Menu as u8,
            CmdType::MesNew => Self::Mes as u8,
            CmdType::ParticleNew => Self::Particle as u8,
            CmdType::Timer => Self::Timer as u8,
            CmdType::Movie => Self::Video as u8,
            CmdType::Sound => Self::Sound as u8,
            CmdType::MapImgNew => Self::MapImg as u8,
            CmdType::WaveNew => Self::Wave as u8,
            CmdType::TileNew => Self::Tile as u8,
            CmdType::SliderNew => Self::Slider as u8,
            CmdType::ScrollbarNew => Self::Scrollbar as u8,
            CmdType::GaugeNew => Self::Gauge as u8,
            CmdType::CGCaption => Self::CgLabel as u8,
            CmdType::PrevMenuNew => Self::PrevMenu as u8,
            CmdType::PropMotion => Self::PropMotion as u8,
            CmdType::SaveCabinet => Self::Cabinet as u8,
            _ => Self::None as u8,
        }
    }

    pub fn from_kind(k: Kind) -> u8 {
        match k {
            Kind::Image => Self::Images as u8,
            Kind::Message => Self::Mes as u8,
            Kind::Box => Self::Box as u8,
            Kind::Tile => Self::Tile as u8,
            Kind::Button => Self::Button as u8,
            Kind::Slider => Self::Slider as u8,
            Kind::Edit => Self::Edit as u8,
            Kind::Caption => Self::Label as u8,
            Kind::Menu => Self::Menu as u8,
            Kind::Movie => Self::Video as u8,
            Kind::Other(c) => Self::from_cmd(c),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Image,
    Message,
    Box,
    Tile,
    Button,
    Slider,
    Edit,
    Caption,
    Menu,
    Movie,
    Other(u8),
}

pub(crate) fn menu_line_height(font_height: f64, line_space: f64) -> i64 {
    (font_height + line_space).round().max(1.0) as i64
}

pub(crate) fn menu_visible_range(
    choice_count: usize,
    row_count: i64,
    top_index: i64,
) -> Range<usize> {
    let visible_count = if row_count > 0 {
        choice_count.min(usize::try_from(row_count).unwrap_or(usize::MAX))
    } else {
        choice_count
    };
    let max_start = choice_count.saturating_sub(visible_count);
    let start = if row_count > 0 {
        usize::try_from(top_index.max(0)).unwrap_or(usize::MAX)
    } else {
        0
    }
    .min(max_start);
    start..start + visible_count
}

pub(crate) fn native_menu_size(
    choice_count: usize,
    screen_width: u32,
    font_height: f64,
    line_space: f64,
    margin_y: i64,
    border_vertical_inset: i64,
) -> (i64, i64) {
    let width = (screen_width as f64 * 0.6).round() as i64;
    let height = choice_count as i64 * menu_line_height(font_height, line_space)
        + 2 * margin_y.max(0)
        + border_vertical_inset.max(0);
    (width, height)
}

impl Kind {
    pub fn from_cmd(c: u8) -> Self {
        match CmdType::from(c) {
            CmdType::ImgNew | CmdType::MapImgNew | CmdType::Cinema => Kind::Image,
            CmdType::Movie => Kind::Movie,
            CmdType::MesNew => Kind::Message,
            CmdType::BoxNew => Kind::Box,
            CmdType::TileNew => Kind::Tile,
            CmdType::Button => Kind::Button,
            CmdType::EditNew | CmdType::MemoNew => Kind::Edit,
            CmdType::Caption | CmdType::CGCaption => Kind::Caption,
            CmdType::SliderNew | CmdType::ScrollbarNew | CmdType::GaugeNew => Kind::Slider,
            CmdType::Menu | CmdType::PrevMenuNew => Kind::Menu,
            _ => Kind::Other(c),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextStyle {
    /// Delphi TColor (`0x00BBGGRR`), `None` inherits the message box `FONTCOLOR`.
    pub color: Option<u32>,
    /// Delphi `TFontStyles` bitmask (`1`=bold, `2`=italic, `4`=underline, `8`=strikeout).
    pub font_style: Option<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TextItem {
    Char(String),
    Newline,
    Image { source: String, align: u8 },
    Style(TextStyle),
    Ruby { base: String, ruby: String },
}

/// Elementos pendientes de la reproducción de texto de un objeto de mensaje.
#[derive(Debug, Clone)]
pub enum Pending {
    Clear,
    /// `already_read`: este TextIns ya se mostró (docs/livenovel/text.html, 再生開始).
    Text {
        items: Vec<TextItem>,
        already_read: bool,
    },
    /// `<PG>` page break: fires `ONPLAYEND` (`終了.lsb`).
    Click,
    /// `<PS>` inline pause: sets `TEXTPAUSED = true` and fires `ONNOTIFY("PAUSE")`.
    Pause,
    /// Evento en línea (TWdOpeEvent) -> ONNOTIFY.
    Notify(String),
    /// Incremental backlog history record emitted when the corresponding text chunk plays.
    History {
        page: String,
        items: Vec<TextItem>,
        new_entry: bool,
    },
}

/// Reproducción de texto del mensaje. Vive en el objeto: al borrarlo, se va con él.
#[derive(Debug, Clone, Default)]
pub struct Playback {
    pub plan: VecDeque<Pending>,
    pub cur: Vec<TextItem>,
    pub pos: usize,
    pub next: f64,
    pub waiting_click: bool,
    /// El TextIns ya se había mostrado (docs/livenovel/text.html, 再生開始).
    pub already_read: bool,
    /// Efecto WAIT: el texto espera a que termine la animación o el fundido.
    pub wait_for: Option<(String, f64)>,
    /// `WAITPLAY … CLICK`: un clic corta la espera.
    pub click_skips_wait: bool,
    /// Última etiqueta procesada (solo depuración).
    pub last_tag: String,
}

/// Animación GAL del objeto.
#[derive(Debug, Clone)]
pub struct Anim {
    pub source: String,
    pub started: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Obj {
    pub name: String,
    pub kind: Kind,
    pub seq: u64,
    pub props: HashMap<u8, Value>,
    /// Texto acumulado (objetos de mensaje).
    pub text: Vec<TextItem>,
    /// Cuántos elementos de `text` están visibles (efecto máquina de escribir).
    pub shown: usize,
    /// Se incrementa al cambiar algo visual del texto (invalidación de caché).
    pub text_rev: u64,
    /// Frame actual de una animación GAL (lo avanza el VM).
    pub frame: usize,
    /// Archivado por Flip: el script lo ve; el dibujo y el clic no.
    archived: bool,
    /// Cohorte de pantalla en que se creó. La usa el cambio de placa.
    born: u64,
    /// Si el objeto ya apareció en una escena presentada por el renderer.
    presented: bool,
    /// Texto en curso. Muere con el objeto.
    pub play: Option<Playback>,
    pub anim: Option<Anim>,
    /// TextIns llegó antes que el MesNew.
    pub placeholder: bool,
    /// El texto terminó y todavía no había ONPLAYEND.
    pub ended_unnotified: bool,
    /// Created by `CmdType::Cinema` (LiveCinema components do not expose `PR_ALPHA`).
    pub is_cinema_component: bool,
    /// Exact LiveMaker `TLiveLayerType` (`LT_*`) ordinal for `ListCompo` and `Prop::COMPOTYPE`.
    pub layer_type: u8,
    /// True when `Menu` width was auto-measured from choices (no explicit `PR_WIDTH`).
    pub menu_auto_width: bool,
    /// True when `Menu` height was auto-measured from choices (no explicit `PR_HEIGHT`).
    pub menu_auto_height: bool,
    /// Vertical scroll offset in pixels for `CallHist` / scrollable message boxes.
    pub scroll_y: i32,
}

impl Obj {
    fn blank(name: String, kind: Kind, seq: u64, props: HashMap<u8, Value>) -> Self {
        Self {
            name,
            kind,
            seq,
            props,
            text: vec![],
            shown: 0,
            text_rev: 0,
            frame: 0,
            archived: false,
            born: 0,
            presented: false,
            play: None,
            anim: None,
            placeholder: false,
            ended_unnotified: false,
            is_cinema_component: false,
            layer_type: LayerType::from_kind(kind),
            menu_auto_width: false,
            menu_auto_height: false,
            scroll_y: 0,
        }
    }

    pub fn get(&self, p: u8) -> Option<&Value> {
        self.props.get(&p)
    }
    pub fn int(&self, p: u8, def: i64) -> i64 {
        self.props.get(&p).map(|v| v.as_int()).unwrap_or(def)
    }
    pub fn str(&self, p: u8) -> String {
        self.props.get(&p).map(|v| v.as_str()).unwrap_or_default()
    }
    pub fn visible(&self) -> bool {
        self.props
            .get(&Prop::VISIBLE)
            .map(|v| v.truthy())
            .unwrap_or(true)
    }

    /// Escala de dibujo. **fuente primaria** (`docs/livenovel/media.html` Movie):
    /// `PR_FLOATZOOM*` 1 = 1×; `PR_ZOOM*` 256 = 1×. Sin prop → 1×.
    pub fn zoom_xy(&self) -> (f64, f64) {
        zoom_xy_from_props(&self.props)
    }

    /// Rotation angle in radians around `(OFFSETX, OFFSETY)`.
    /// Primary source (`docs/livenovel/graphic.html`):
    /// `PR_FLOATANGLE` is in radians (`2π = 360°`); `PR_ANGLE` is `256 = 360°`.
    pub fn angle_rad(&self) -> f64 {
        if let Some(v) = self.props.get(&Prop::FLOATANGLE) {
            let rad = v.as_f64();
            if rad.is_finite() {
                return rad;
            }
        }
        if let Some(v) = self.props.get(&Prop::ANGLE) {
            let a = v.as_f64();
            if a.is_finite() {
                return a * (std::f64::consts::TAU / 256.0);
            }
        }
        0.0
    }

    /// Source clip rectangle `(left, top, width, height)` in source pixels when
    /// `PR_CLIPWIDTH > 0` or `PR_CLIPHEIGHT > 0`; `None` means draw full image.
    pub fn clip_rect(&self, iw: u32, ih: u32) -> Option<(f32, f32, f32, f32)> {
        let cw = self.int(Prop::CLIPWIDTH, 0);
        let ch = self.int(Prop::CLIPHEIGHT, 0);
        if cw <= 0 && ch <= 0 {
            return None;
        }
        let cl = self.int(Prop::CLIPLEFT, 0).max(0) as f32;
        let ct = self.int(Prop::CLIPTOP, 0).max(0) as f32;
        let max_w = (iw as f32 - cl).max(0.0);
        let max_h = (ih as f32 - ct).max(0.0);
        let w = if cw > 0 { (cw as f32).min(max_w) } else { max_w };
        let h = if ch > 0 { (ch as f32).min(max_h) } else { max_h };
        Some((cl, ct, w, h))
    }

    /// `docs/livenovel/graphic.html` (マウス透過) enumera IM_NONE, IM_ALL,
    /// IM_CLICK, IM_LCLICK e IM_RCLICK como modos, no como flags combinables.
    pub fn ignores_mouse(&self, hit: MouseHit) -> bool {
        match self.int(Prop::IGNOREMOUSE, 0) {
            1 => true,
            2 => matches!(hit, MouseHit::Left | MouseHit::Right),
            3 => hit == MouseHit::Left,
            4 => hit == MouseHit::Right,
            _ => false,
        }
    }
}

/// Evento de ratón que se está probando contra `PR_IGNOREMOUSE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseHit {
    Hover,
    Left,
    Right,
}

/// Igual que [`Obj::zoom_xy`], sobre un mapa de props (p. ej. al crear un Movie).
pub fn zoom_xy_from_props(props: &HashMap<u8, Value>) -> (f64, f64) {
    let float = |p| props.get(&p).map(Value::as_f64);
    let fixed = |p| props.get(&p).map(|v| v.as_f64() / 256.0);
    let positive = |z: f64| z.is_finite().then_some(z).filter(|z| *z > 0.0);
    let x = float(Prop::FLOATZOOMX)
        .or_else(|| fixed(Prop::ZOOMX))
        .and_then(positive)
        .unwrap_or(1.0);
    let y = float(Prop::FLOATZOOMY)
        .or_else(|| fixed(Prop::ZOOMY))
        .and_then(positive)
        .unwrap_or(x);
    (x, y)
}

#[cfg(test)]
mod zoom_tests {
    use super::zoom_xy_from_props;
    use crate::lsb::expr::Value;
    use crate::lsb::names::Prop;
    use std::collections::HashMap;

    #[test]
    fn zoom_defaults_to_identity_and_honors_fixed_point_256() {
        assert_eq!(zoom_xy_from_props(&HashMap::new()), (1.0, 1.0));
        let props = HashMap::from([
            (Prop::ZOOMX, Value::Int(128)),
            (Prop::ZOOMY, Value::Int(512)),
        ]);
        let (x, y) = zoom_xy_from_props(&props);
        assert!((x - 0.5).abs() < 1e-9);
        assert!((y - 2.0).abs() < 1e-9);
    }

    #[test]
    fn float_zoom_overrides_fixed_point() {
        let props = HashMap::from([
            (Prop::ZOOMX, Value::Int(256)),
            (Prop::FLOATZOOMX, Value::Float(1.5)),
        ]);
        let (x, y) = zoom_xy_from_props(&props);
        assert!((x - 1.5).abs() < 1e-9);
        assert!((y - 1.5).abs() < 1e-9);
    }
}

/// Properties whose LiveMaker value type is floating-point rather than integer.
pub fn is_float_prop(prop: u8) -> bool {
    matches!(
        prop,
        Prop::FLOATZOOMX | Prop::FLOATZOOMY | Prop::FLOATANGLE
    )
}

fn motion_value(prop: u8, v: f64) -> Value {
    if is_float_prop(prop) {
        Value::Float(v)
    } else {
        Value::Int(v.round() as i64)
    }
}

fn apply_motion_prop(props: &mut HashMap<u8, Value>, prop: u8, v: f64) {
    props.insert(prop, motion_value(prop, v));
    // Primary source (graphic.html): PR_ANGLE (256=360°) and PR_FLOATANGLE (2π=360°) stay synced.
    if prop == Prop::FLOATANGLE {
        props.insert(
            Prop::ANGLE,
            Value::Int((v * 256.0 / std::f64::consts::TAU).round() as i64),
        );
    } else if prop == Prop::ANGLE {
        props.insert(
            Prop::FLOATANGLE,
            Value::Float(v * std::f64::consts::TAU / 256.0),
        );
    }
}

#[derive(Debug, Clone)]
pub struct Motion {
    pub name: Option<String>,
    pub obj: String,
    pub prop: u8,
    pub from: f64,
    pub to: f64,
    pub start: f64,
    pub dur: f64,
    /// Entrada: smoothstep. La lineal sale de negro de golpe.
    pub soft: bool,
    /// LiveMaker `PropMotion` MoveType: 0 = linear, 1 = INC (ease-in), 2 = DEC (ease-out).
    pub move_type: u8,
    /// True for script `CmdType::PropMotion` components (`LT_PROPMOTION`), false for
    /// internal synthetic fades (e.g. `CREATECG` alpha transition).
    pub is_prop_motion: bool,
    /// LiveMaker `PropMotion` `Paused` flag (paused motions hold until unpaused via `SetProp`).
    pub paused: bool,
    /// Timestamp when the motion was paused, so resuming preserves elapsed progress.
    pub paused_at: Option<f64>,
}

#[allow(clippy::large_enum_variant)] // Gone es transitorio; boxear Live añadiría una indirección a cada acceso
enum Slot {
    /// El script lo ve. `Obj::archived` es la placa de atrás.
    Live(Obj),
    /// Borrado. GetProp no lo ve; un TextIns posterior hereda las props.
    Gone {
        kind: Kind,
        props: HashMap<u8, Value>,
    },
}

pub struct Scene {
    slots: HashMap<String, Slot>,
    /// Capa `\x01`. No entra en el orden de dibujo.
    root: Obj,
    /// Frame actual. Los objetos creados ahora nacen con este valor.
    cohort: u64,
    seq: u64,
    pub motions: Vec<Motion>,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            slots: HashMap::new(),
            root: Obj::blank(ROOT.to_string(), Kind::Other(0), 0, HashMap::new()),
            cohort: 0,
            seq: 0,
            motions: Vec::new(),
        }
    }
}

/// `docs/livenovel/graphic.html` (画像/タイル, 明るさ): `-255` crushes to black,
/// `0` leaves pixels unchanged, and `+255` saturates to white via per-channel
/// subtractive/additive clamping `clamp(rgb + b, 0, 255)` while preserving alpha.
pub fn brightness_offset(brightness: i64) -> i16 {
    brightness.clamp(-255, 255) as i16
}

/// Normalized subtractive/additive brightness offset in `[-1.0, +1.0]` for shader uniforms.
pub fn brightness_uniform(brightness: i64) -> f32 {
    f32::from(brightness_offset(brightness)) / 255.0
}

/// Applies LiveMaker subtractive/additive `BRIGHTNESS` (`-255..=255`) to RGBA8 pixels,
/// clamping each RGB channel to `0..=255` while preserving alpha unchanged.
pub fn apply_brightness_rgba(rgba: &[u8], brightness: i16) -> Vec<u8> {
    let b = brightness.clamp(-255, 255);
    let mut out = rgba.to_vec();
    if b == 0 {
        return out;
    }
    for px in out.chunks_exact_mut(4) {
        px[0] = (i16::from(px[0]) + b).clamp(0, 255) as u8;
        px[1] = (i16::from(px[1]) + b).clamp(0, 255) as u8;
        px[2] = (i16::from(px[2]) + b).clamp(0, 255) as u8;
    }
    out
}

/// Tamaño sin zoom para dibujo y clic. Si la propiedad es 0, vale el archivo.
pub fn pointer_box(prop_w: i64, prop_h: i64, intrinsic: Option<(u32, u32)>) -> (f64, f64) {
    let width = if prop_w > 0 {
        prop_w as f64
    } else {
        intrinsic.map(|(width, _)| f64::from(width)).unwrap_or(0.0)
    };
    let height = if prop_h > 0 {
        prop_h as f64
    } else {
        intrinsic
            .map(|(_, height)| f64::from(height))
            .unwrap_or(0.0)
    };
    (width, height)
}

/// Convierte el valor de ObjProp (id numérico o nombre) en PropertyType.
pub fn prop_of(v: &Value) -> Option<u8> {
    match v {
        // Los índices numéricos de propiedad son base 0 (igual que los bits de command_params:
        // bit j -> PropertyType j+1). **experimento** H24: 1=PARENT, 3=LEFT, 4=TOP.
        Value::Int(i) if (0..=254).contains(i) => Some(*i as u8 + 1),
        Value::Float(f) if (0.0..=254.0).contains(f) => Some(*f as u8 + 1),
        Value::Str(s) => s
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|&i| i < 255)
            .map(|i| i + 1)
            .or_else(|| prop_id(s.trim())),
        _ => None,
    }
}

pub(crate) struct ObjSnapshot {
    pub obj: Obj,
    pub archived: bool,
    pub born: u64,
    pub presented: bool,
}

pub(crate) struct SceneSnapshot {
    pub live: Vec<ObjSnapshot>,
    pub gone: Vec<(String, Kind, HashMap<u8, Value>)>,
    pub root_props: HashMap<u8, Value>,
    pub cohort: u64,
    pub seq: u64,
}

impl Scene {
    pub(crate) fn snapshot(&self) -> SceneSnapshot {
        let mut live = Vec::new();
        let mut gone = Vec::new();
        for (name, slot) in &self.slots {
            match slot {
                Slot::Live(o) => live.push(ObjSnapshot {
                    obj: o.clone(),
                    archived: o.archived,
                    born: o.born,
                    presented: o.presented,
                }),
                Slot::Gone { kind, props } => gone.push((name.clone(), *kind, props.clone())),
            }
        }
        SceneSnapshot {
            live,
            gone,
            root_props: self.root.props.clone(),
            cohort: self.cohort,
            seq: self.seq,
        }
    }

    pub(crate) fn restore(&mut self, snap: SceneSnapshot) {
        self.slots.clear();
        self.motions.clear();
        self.root = Obj::blank(ROOT.to_string(), Kind::Other(0), 0, snap.root_props);
        self.cohort = snap.cohort;
        self.seq = snap.seq;
        for item in snap.live {
            let mut o = item.obj;
            o.archived = item.archived;
            o.born = item.born;
            o.presented = item.presented;
            self.slots.insert(o.name.clone(), Slot::Live(o));
        }
        for (name, kind, props) in snap.gone {
            self.slots.insert(name, Slot::Gone { kind, props });
        }
    }

    pub(crate) fn obj_meta(o: &Obj) -> (bool, u64, bool) {
        (o.archived, o.born, o.presented)
    }

    pub(crate) fn obj_with_meta(mut o: Obj, archived: bool, born: u64, presented: bool) -> Obj {
        o.archived = archived;
        o.born = born;
        o.presented = presented;
        o
    }

    pub(crate) fn blank_obj(name: String, kind: Kind, seq: u64, props: HashMap<u8, Value>) -> Obj {
        Obj::blank(name, kind, seq, props)
    }

    fn live_ref(&self, name: &str) -> Option<&Obj> {
        match self.slots.get(name) {
            Some(Slot::Live(obj)) => Some(obj),
            _ => None,
        }
    }

    fn live_mut(&mut self, name: &str) -> Option<&mut Obj> {
        match self.slots.get_mut(name) {
            Some(Slot::Live(obj)) => Some(obj),
            _ => None,
        }
    }

    /// Objetos que el script ve, archivados incluidos. La raíz no entra.
    pub fn live(&self) -> impl Iterator<Item = &Obj> {
        self.slots.values().filter_map(|slot| match slot {
            Slot::Live(obj) => Some(obj),
            Slot::Gone { .. } => None,
        })
    }

    pub fn contains(&self, name: &str) -> bool {
        self.live_ref(name).is_some()
    }

    pub fn is_empty(&self) -> bool {
        !self
            .slots
            .values()
            .any(|slot| matches!(slot, Slot::Live(_)))
    }

    /// Props del último ObjDel, para el stand-in de TextIns.
    pub fn retained(&self, name: &str) -> Option<(Kind, HashMap<u8, Value>)> {
        match self.slots.get(name) {
            Some(Slot::Gone { kind, props }) => Some((*kind, props.clone())),
            _ => None,
        }
    }

    pub fn was_deleted(&self, name: &str) -> bool {
        matches!(self.slots.get(name), Some(Slot::Gone { .. }))
    }

    /// Guarda kind y props de un objeto ya sacado de la escena.
    pub fn retain_deleted(&mut self, object: Obj) {
        self.slots.insert(
            object.name.clone(),
            Slot::Gone {
                kind: object.kind,
                props: object.props,
            },
        );
    }

    pub fn create(&mut self, name: &str, kind: Kind, props: HashMap<u8, Value>) {
        // Recrear un objeto lo actualiza en su sitio: conserva orden de dibujo y estado del texto.
        let (text, shown, text_rev, seq, play, anim, placeholder, ended_unnotified) =
            match self.slots.remove(name) {
                Some(Slot::Live(old)) => {
                    // Recrear cuenta como objeto de este frame: si no, el Flip
                    // lo trata como sobra de la visita anterior y lo borra.
                    (
                        old.text,
                        old.shown,
                        old.text_rev + 1,
                        old.seq,
                        old.play,
                        old.anim,
                        old.placeholder,
                        old.ended_unnotified,
                    )
                }
                _ => {
                    self.seq += 1;
                    (vec![], 0, 0, self.seq, None, None, false, false)
                }
            };
        let mut object = Obj::blank(name.to_string(), kind, seq, props);
        object.text = text;
        object.shown = shown;
        object.text_rev = text_rev;
        object.born = self.cohort;
        object.play = play;
        object.anim = anim;
        object.placeholder = placeholder;
        object.ended_unnotified = ended_unnotified;
        self.slots.insert(name.to_string(), Slot::Live(object));
    }

    pub fn get(&self, name: &str) -> Option<&Obj> {
        if name == ROOT {
            return Some(&self.root);
        }
        self.live_ref(name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Obj> {
        if name == ROOT {
            return Some(&mut self.root);
        }
        self.live_mut(name)
    }

    pub fn set(&mut self, name: &str, prop: u8, v: Value) -> bool {
        match self.get_mut(name) {
            Some(o) => {
                if prop == Prop::TEXT && matches!(o.kind, Kind::Message | Kind::Caption) {
                    if o.kind == Kind::Message {
                        o.text = v
                            .as_str()
                            .chars()
                            .map(|c| {
                                if c == '\n' {
                                    TextItem::Newline
                                } else {
                                    TextItem::Char(c.to_string())
                                }
                            })
                            .collect();
                        o.shown = o.text.len();
                    }
                    o.text_rev += 1;
                }
                o.props.insert(prop, v);
                true
            }
            None => false,
        }
    }

    /// Borra `name` y sus descendientes (por PR_PARENT); devuelve los objetos borrados.
    pub fn delete_names(&mut self, name: &str) -> Vec<Obj> {
        if name.is_empty() {
            return vec![];
        }
        let mut todo = vec![name.to_string()];
        let mut out = vec![];
        while let Some(x) = todo.pop() {
            if matches!(self.slots.get(&x), Some(Slot::Live(_)))
                && let Some(Slot::Live(object)) = self.slots.remove(&x)
            {
                out.push(object);
            }
            self.motions.retain(|m| m.obj != x);
            let kids: Vec<String> = self
                .live()
                .filter(|object| object.str(Prop::PARENT) == x)
                .map(|object| object.name.clone())
                .collect();
            todo.extend(kids);
        }
        out
    }

    /// Borra solo los nombres indicados, sin cascada por PR_PARENT.
    pub fn delete_names_exact(&mut self, names: &[String]) -> Vec<Obj> {
        let mut out = vec![];
        for name in names {
            if matches!(self.slots.get(name), Some(Slot::Live(_)))
                && let Some(Slot::Live(object)) = self.slots.remove(name)
            {
                out.push(object);
            }
            self.motions.retain(|motion| motion.obj != *name);
        }
        out
    }

    /// Hijos (PR_PARENT == name) en orden de creación; `recursive` incluye descendientes.
    pub fn children(&self, name: &str, recursive: bool) -> Vec<String> {
        let mut out = vec![];
        let mut todo = vec![name.to_string()];
        while let Some(p) = todo.pop() {
            let mut v: Vec<&Obj> = self.live().filter(|o| o.str(Prop::PARENT) == p).collect();
            v.sort_by_key(|o| o.seq);
            for o in v {
                out.push(o.name.clone());
                if recursive {
                    todo.push(o.name.clone());
                }
            }
        }
        out
    }

    pub fn message_lineage(&self) -> std::collections::HashSet<String> {
        let mut keep = std::collections::HashSet::new();
        for object in self.live().filter(|object| object.kind == Kind::Message) {
            let mut current = object.name.clone();
            for _ in 0..64 {
                if !keep.insert(current.clone()) {
                    break;
                }
                let Some(parent) = self
                    .get(&current)
                    .map(|object| object.str(Prop::PARENT))
                    .filter(|parent| !parent.is_empty())
                else {
                    break;
                };
                current = parent;
            }
        }
        keep
    }

    pub fn message_ui_names(&self) -> std::collections::HashSet<String> {
        let mut keep = self.message_lineage();
        for object in self.live() {
            let mut current = object.name.as_str();
            for _ in 0..64 {
                if keep.contains(current) {
                    keep.insert(object.name.clone());
                    break;
                }
                let Some(parent) = self.get(current).map(|object| object.str(Prop::PARENT)) else {
                    break;
                };
                if parent.is_empty() {
                    break;
                }
                current = self
                    .live_ref(&parent)
                    .map(|parent| parent.name.as_str())
                    .unwrap_or("");
            }
        }
        keep
    }

    pub fn mark_presented(&mut self, names: &[String]) {
        let protected = self.message_ui_names();
        for name in names {
            if protected.contains(name) {
                continue;
            }
            if let Some(object) = self.live_mut(name) {
                object.presented = true;
            }
        }
    }

    pub fn reset_presented(&mut self) {
        for slot in self.slots.values_mut() {
            if let Slot::Live(object) = slot {
                object.presented = false;
            }
        }
    }

    pub fn was_presented(&self, name: &str) -> bool {
        !self.message_ui_names().contains(name)
            && self.live_ref(name).is_some_and(|object| object.presented)
    }

    /// Saca objetos de la escena (para SaveCabinet). Sale de la placa de atrás.
    pub fn take(&mut self, name: &str) -> Option<Obj> {
        match self.slots.remove(name) {
            Some(Slot::Live(mut object)) => {
                object.archived = false;
                object.presented = false;
                Some(object)
            }
            Some(gone) => {
                self.slots.insert(name.to_string(), gone);
                None
            }
            None => None,
        }
    }

    pub fn put(&mut self, mut object: Obj) {
        object.presented = false;
        self.slots.insert(object.name.clone(), Slot::Live(object));
    }

    pub fn names(&self) -> Vec<String> {
        self.live()
            .filter(|object| !self.on_back(&object.name))
            .map(|object| object.name.clone())
            .collect()
    }

    /// Enumerates component names for LiveMaker `ListCompo(var[, tipo[, padre[, recursivo]]])`.
    ///
    /// - `layer_type == 0` (`LT_NONE`): all component types.
    /// - `layer_type == 26` (`LT_PROPMOTION`): active `PropMotion` animations.
    /// - `parent == None | Some("ALL")`: all front-surface components regardless of parent.
    /// - `parent == Some("")`: front-surface root components (or all front-surface if `recursive`).
    /// - `parent == Some("BACKSURFACE")`: back-surface root components (or all back-surface if `recursive`).
    /// - `parent == Some(name)`: children (or descendants if `recursive`) of `name`.
    pub fn list_components(
        &self,
        layer_type: u8,
        parent: Option<&str>,
        recursive: bool,
    ) -> Vec<String> {
        const LT_NONE: u8 = LayerType::None as u8;
        const LT_PROPMOTION: u8 = LayerType::PropMotion as u8;

        let is_all_or_front_root = match parent {
            None => true,
            Some("") => true,
            Some(p) if p.eq_ignore_ascii_case("ALL") => true,
            Some(_) => false,
        };

        if layer_type == LT_PROPMOTION {
            if !is_all_or_front_root {
                return Vec::new();
            }
            return self
                .motions
                .iter()
                .filter(|m| m.is_prop_motion)
                .map(|m| m.name.clone().unwrap_or_default())
                .collect();
        }

        let mut objs: Vec<&Obj> = match parent {
            None => self.live().filter(|o| !self.on_back(&o.name)).collect(),
            Some(p) if p.eq_ignore_ascii_case("ALL") => {
                self.live().filter(|o| !self.on_back(&o.name)).collect()
            }
            Some(p) if p.eq_ignore_ascii_case("BACKSURFACE") => self
                .live()
                .filter(|o| {
                    if !self.on_back(&o.name) {
                        return false;
                    }
                    if recursive {
                        return true;
                    }
                    let par = o.str(Prop::PARENT);
                    par.is_empty() || !self.on_back(&par)
                })
                .collect(),
            Some("") => self
                .live()
                .filter(|o| {
                    if self.on_back(&o.name) {
                        return false;
                    }
                    recursive || o.str(Prop::PARENT).is_empty()
                })
                .collect(),
            Some(p) => {
                let mut found = Vec::new();
                let mut todo = vec![p.to_string()];
                while let Some(cur) = todo.pop() {
                    let mut kids: Vec<&Obj> = self
                        .live()
                        .filter(|o| o.str(Prop::PARENT) == cur)
                        .collect();
                    kids.sort_by_key(|o| o.seq);
                    for kid in kids {
                        found.push(kid);
                        if recursive {
                            todo.push(kid.name.clone());
                        }
                    }
                }
                found
            }
        };

        if matches!(parent, None | Some(""))
            || parent.is_some_and(|p| {
                p.eq_ignore_ascii_case("ALL") || p.eq_ignore_ascii_case("BACKSURFACE")
            })
        {
            objs.sort_by_key(|o| o.seq);
        }

        let mut out: Vec<String> = objs
            .into_iter()
            .filter(|o| layer_type == LT_NONE || o.layer_type == layer_type)
            .map(|o| o.name.clone())
            .collect();

        if layer_type == LT_NONE && is_all_or_front_root {
            for m in &self.motions {
                if m.is_prop_motion
                    && let Some(name) = m.name.as_deref().filter(|n| !n.is_empty())
                {
                    out.push(name.to_string());
                }
            }
        }
        out
    }

    pub fn on_back(&self, name: &str) -> bool {
        let mut current = name.to_string();
        for _ in 0..64 {
            let Some(object) = self.live_ref(&current) else {
                return false;
            };
            if object.archived {
                return true;
            }
            let parent = object.str(Prop::PARENT);
            if parent.is_empty() {
                return false;
            }
            current = parent;
        }
        false
    }

    pub fn mark_back(&mut self, name: &str) {
        if self.live_mut(name).is_some() {
            self.motions.retain(|motion| motion.obj != name);
            if let Some(object) = self.live_mut(name) {
                object.archived = true;
            }
        }
    }

    pub fn unmark_back(&mut self, name: &str) {
        if let Some(object) = self.live_mut(name) {
            object.archived = false;
        }
        // Flip con targets puede archivar padre e hijo (FACE: 土台+メッセージボックス).
        // 再生中/MESON solo SetProp VISIBLE en el 土台: hay que desarchivar la
        // descendencia o el Message sigue fuera de `draw_order`.
        let mut stack = vec![name.to_string()];
        while let Some(parent) = stack.pop() {
            let children: Vec<String> = self
                .live()
                .filter(|object| object.str(Prop::PARENT) == parent)
                .map(|object| object.name.clone())
                .collect();
            for child in children {
                if let Some(object) = self.live_mut(&child) {
                    object.archived = false;
                }
                stack.push(child);
            }
        }
    }

    pub fn set_cohort(&mut self, cohort: u64) {
        self.cohort = cohort;
    }

    pub fn cohort(&self) -> u64 {
        self.cohort
    }

    pub fn born(&self, name: &str) -> u64 {
        self.live_ref(name).map(|object| object.born).unwrap_or(0)
    }

    pub fn clear_back(&mut self) {
        for slot in self.slots.values_mut() {
            if let Slot::Live(object) = slot {
                object.archived = false;
            }
        }
    }

    pub fn clear_plays(&mut self) {
        for slot in self.slots.values_mut() {
            if let Slot::Live(object) = slot {
                object.play = None;
            }
        }
    }

    pub fn back_names(&self) -> Vec<String> {
        self.live()
            .filter(|object| self.on_back(&object.name))
            .map(|object| object.name.clone())
            .collect()
    }

    pub fn delete(&mut self, name: &str) -> usize {
        if name.is_empty() {
            return 0;
        }
        let mut todo = vec![name.to_string()];
        let mut n = 0;
        while let Some(x) = todo.pop() {
            if matches!(self.slots.get(&x), Some(Slot::Live(_)))
                && matches!(self.slots.remove(&x), Some(Slot::Live(_)))
            {
                n += 1;
            }
            self.motions.retain(|m| m.obj != x);
            let kids: Vec<String> = self
                .live()
                .filter(|object| object.str(Prop::PARENT) == x)
                .map(|object| object.name.clone())
                .collect();
            todo.extend(kids);
        }
        n
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.motions.clear();
    }

    /// Rectángulo visible.
    ///
    /// `docs/livenovel/graphic.html`: zoom 256 = 1×; el ancla (`PR_OFFSETX/Y`)
    /// queda alineada con X/Y. `PR_POSZOOMED`: X/Y reales = X/Y × zoom.
    /// `PR_FLIPH` / `PR_FLIPV` mirror around the anchor (`left - (width - offset_x) * zx`).
    /// `width`/`height` son el tamaño sin zoom (la prop, o el intrínseco).
    pub fn placed_rect(&self, o: &Obj, width: f64, height: f64) -> (f64, f64, f64, f64) {
        let (mut x, mut y) = self.abs_pos(o);
        let (zx, zy) = o.zoom_xy();
        if o.get(Prop::POSZOOMED).is_some_and(Value::truthy) {
            x *= zx;
            y *= zy;
        }
        let (w, h) = (width * zx, height * zy);
        let ox = o.int(Prop::OFFSETX, 0) as f64;
        let oy = o.int(Prop::OFFSETY, 0) as f64;
        let dx = if o.get(Prop::FLIPH).is_some_and(Value::truthy) {
            (width - ox) * zx
        } else {
            ox * zx
        };
        let dy = if o.get(Prop::FLIPV).is_some_and(Value::truthy) {
            (height - oy) * zy
        } else {
            oy * zy
        };
        (x - dx, y - dy, w, h)
    }

    /// Posición absoluta sumando las de los padres (respetando OFFSETX/Y, PLUSX/Y y FLIPH/V).
    pub fn abs_pos(&self, o: &Obj) -> (f64, f64) {
        let mut x = (o.int(Prop::LEFT, 0) + o.int(Prop::PLUSX, 0)) as f64;
        let mut y = (o.int(Prop::TOP, 0) + o.int(Prop::PLUSY, 0)) as f64;
        let mut p = o.str(Prop::PARENT);
        let mut guard = 0;
        while !p.is_empty() && guard < 32 {
            match self.live_ref(&p) {
                Some(po) => {
                    let (pzx, pzy) = po.zoom_xy();
                    let pox = po.int(Prop::OFFSETX, 0) as f64;
                    let poy = po.int(Prop::OFFSETY, 0) as f64;
                    let pdx = if po.get(Prop::FLIPH).is_some_and(Value::truthy) {
                        let pw = po.int(Prop::WIDTH, po.int(Prop::ORIGWIDTH, 0)) as f64;
                        (pw - pox) * pzx
                    } else {
                        pox * pzx
                    };
                    let pdy = if po.get(Prop::FLIPV).is_some_and(Value::truthy) {
                        let ph = po.int(Prop::HEIGHT, po.int(Prop::ORIGHEIGHT, 0)) as f64;
                        (ph - poy) * pzy
                    } else {
                        poy * pzy
                    };
                    x += (po.int(Prop::LEFT, 0) + po.int(Prop::PLUSX, 0)) as f64 - pdx;
                    y += (po.int(Prop::TOP, 0) + po.int(Prop::PLUSY, 0)) as f64 - pdy;
                    p = po.str(Prop::PARENT);
                }
                None => break,
            }
            guard += 1;
        }
        (x, y)
    }

    /// Visibilidad efectiva (el objeto y todos sus padres).
    pub fn effective_visible(&self, o: &Obj) -> bool {
        o.visible() && self.parents_visible(o)
    }

    pub fn parents_visible(&self, o: &Obj) -> bool {
        let mut p = o.str(Prop::PARENT);
        let mut guard = 0;
        while !p.is_empty() && guard < 32 {
            match self.live_ref(&p) {
                Some(po) if !po.visible() => return false,
                Some(po) => p = po.str(Prop::PARENT),
                None => break,
            }
            guard += 1;
        }
        true
    }

    /// Objetos en orden de dibujo (prioridad, luego creación).
    /// Orden de dibujo jerárquico: cada objeto se dibuja después de su padre y sus hijos
    /// justo encima de él; entre hermanos manda PRIORITY y luego el orden de creación.
    pub fn draw_order(&self) -> Vec<&Obj> {
        self.draw_order_inner(false)
    }

    /// Orden de dibujo jerárquico incluyendo los objetos archivados en la superficie trasera.
    pub fn draw_order_with_back(&self) -> Vec<&Obj> {
        self.draw_order_inner(true)
    }

    fn draw_order_inner(&self, include_back: bool) -> Vec<&Obj> {
        let mut kids: HashMap<&str, Vec<&Obj>> = HashMap::new();
        let mut roots = vec![];
        let live: Vec<&Obj> = self.live().collect();
        for o in &live {
            let p = o
                .props
                .get(&Prop::PARENT)
                .map(|v| v.as_str())
                .unwrap_or_default();
            if !p.is_empty() && self.contains(&p) && p != o.name {
                kids.entry(self.live_ref(&p).unwrap().name.as_str())
                    .or_default()
                    .push(*o);
            } else {
                roots.push(*o);
            }
        }
        let key = |o: &&Obj| (o.int(Prop::PRIORITY, 0), o.seq);
        roots.sort_by_key(key);
        for v in kids.values_mut() {
            v.sort_by_key(key);
        }
        let mut out = Vec::with_capacity(live.len());
        let mut stack: Vec<&Obj> = roots.into_iter().rev().collect();
        while let Some(o) = stack.pop() {
            if out.len() > live.len() {
                break; // ciclo de padres
            }
            if !include_back && self.on_back(&o.name) {
                continue;
            }
            out.push(o);
            if let Some(ch) = kids.get(o.name.as_str()) {
                stack.extend(ch.iter().rev());
            }
        }
        out
    }

    pub fn add_motion(&mut self, m: Motion) {
        self.motions.retain(|x| {
            let same_target = x.obj == m.obj && x.prop == m.prop;
            let same_name = m
                .name
                .as_deref()
                .is_some_and(|n| !n.is_empty() && x.name.as_deref() == Some(n));
            !same_target && !same_name
        });
        if m.dur <= 0.0 && !m.paused {
            if let Some(Slot::Live(o)) = self.slots.get_mut(&m.obj) {
                apply_motion_prop(&mut o.props, m.prop, m.to);
            }
            return;
        }
        self.motions.push(m);
    }

    pub fn has_motion(&self, name: &str) -> bool {
        !name.is_empty()
            && self
                .motions
                .iter()
                .any(|m| m.name.as_deref() == Some(name))
    }

    pub fn motion_paused(&self, name: &str) -> Option<bool> {
        if name.is_empty() {
            return None;
        }
        self.motions
            .iter()
            .find(|m| m.name.as_deref() == Some(name))
            .map(|m| m.paused)
    }

    pub fn set_motion_paused(&mut self, name: &str, paused: bool, now: f64) -> bool {
        if name.is_empty() {
            return false;
        }
        let Some(m) = self
            .motions
            .iter_mut()
            .find(|m| m.name.as_deref() == Some(name))
        else {
            return false;
        };
        if paused && !m.paused {
            m.paused = true;
            m.paused_at = Some(now);
        } else if !paused && m.paused {
            if let Some(at) = m.paused_at.take() {
                m.start += (now - at).max(0.0);
            } else {
                m.start = now;
            }
            m.paused = false;
        }
        true
    }

    pub fn cancel_motion(&mut self, name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        let before = self.motions.len();
        self.motions.retain(|m| m.name.as_deref() != Some(name));
        self.motions.len() != before
    }

    /// Avanza las animaciones de propiedades (lineal / INC / DEC).
    pub fn update(&mut self, now: f64) {
        let mut done = vec![];
        for (i, m) in self.motions.iter().enumerate() {
            if m.paused || now < m.start {
                continue;
            }
            let raw_t = if m.dur <= 0.0 {
                1.0
            } else {
                ((now - m.start) / m.dur).clamp(0.0, 1.0)
            };
            let t = if m.soft {
                raw_t * raw_t * (3.0 - 2.0 * raw_t)
            } else {
                match m.move_type {
                    1 => raw_t * raw_t,
                    2 => 1.0 - (1.0 - raw_t) * (1.0 - raw_t),
                    _ => raw_t,
                }
            };
            let v = m.from + (m.to - m.from) * t;
            if let Some(Slot::Live(o)) = self.slots.get_mut(&m.obj) {
                apply_motion_prop(&mut o.props, m.prop, v);
            }
            if raw_t >= 1.0 {
                done.push(i);
            }
        }
        for i in done.into_iter().rev() {
            self.motions.remove(i);
        }
    }

    pub fn finish_motions(&mut self) {
        self.update(f64::INFINITY);
    }

    /// Objeto visible más alto bajo el punto que tenga alguno de los manejadores `props`.
    pub fn hit_handler(&self, x: f64, y: f64, props: &[u8], hit: MouseHit) -> Option<&Obj> {
        self.hit_handler_with(x, y, props, hit, |object| {
            (
                object.int(Prop::WIDTH, 0) as f64,
                object.int(Prop::HEIGHT, 0) as f64,
            )
        })
    }

    pub fn hit_handler_with<F>(
        &self,
        x: f64,
        y: f64,
        props: &[u8],
        hit: MouseHit,
        size: F,
    ) -> Option<&Obj>
    where
        F: Fn(&Obj) -> (f64, f64),
    {
        self.draw_order().into_iter().rev().find(|o| {
            if o.ignores_mouse(hit)
                || !props
                    .iter()
                    .any(|p| o.get(*p).is_some_and(|v| !v.as_str().trim().is_empty()))
                || !self.effective_visible(o)
            {
                return false;
            }
            let (width, height) = size(o);
            let (ox, oy, w, h) = self.placed_rect(o, width, height);
            w > 0.0 && h > 0.0 && x >= ox && y >= oy && x < ox + w && y < oy + h
        })
    }

    /// Objeto clicable (Button) más alto bajo el punto lógico.
    pub fn hit_button(&self, x: f64, y: f64) -> Option<&Obj> {
        self.draw_order().into_iter().rev().find(|o| {
            if o.kind != Kind::Button
                || o.ignores_mouse(MouseHit::Left)
                || !self.effective_visible(o)
            {
                return false;
            }
            let (ox, oy, w, h) = self.placed_rect(
                o,
                o.int(Prop::WIDTH, 0) as f64,
                o.int(Prop::HEIGHT, 0) as f64,
            );
            w > 0.0 && h > 0.0 && x >= ox && y >= oy && x < ox + w && y < oy + h
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_visible_range_respects_row_count_and_top_index() {
        assert_eq!(menu_visible_range(30, 10, 12), 12..22);
        assert_eq!(menu_visible_range(30, 10, 100), 20..30);
        assert_eq!(menu_visible_range(3, 10, 2), 0..3);
        assert_eq!(menu_visible_range(30, 0, 12), 0..30);
    }

    #[test]
    fn caption_commands_create_renderable_caption_objects() {
        assert_eq!(Kind::from_cmd(CmdType::Caption as u8), Kind::Caption);
        assert_eq!(Kind::from_cmd(CmdType::CGCaption as u8), Kind::Caption);
    }

    #[test]
    fn deleting_already_gone_object_preserves_retained_props() {
        let mut scene = Scene::default();
        scene.create(
            "メッセージボックス",
            Kind::Message,
            HashMap::from([(Prop::ONPLAYEND, Value::Str("終了.lsc".into()))]),
        );
        let gone = scene.delete_names("メッセージボックス");
        assert_eq!(gone.len(), 1);
        for o in gone {
            scene.retain_deleted(o);
        }
        assert!(scene.retained("メッセージボックス").is_some());

        // Redundant deletes on an already-deleted object must NOT erase its retained Slot::Gone.
        assert!(scene.delete_names("メッセージボックス").is_empty());
        assert!(scene.delete_names_exact(&["メッセージボックス".to_string()]).is_empty());
        assert_eq!(scene.delete("メッセージボックス"), 0);
        let (_, props) = scene
            .retained("メッセージボックス")
            .expect("retained props must survive duplicate delete calls");
        assert_eq!(
            props.get(&Prop::ONPLAYEND),
            Some(&Value::Str("終了.lsc".into()))
        );
    }

    #[test]
    fn deleting_empty_name_does_not_remove_root_objects() {
        let mut scene = Scene::default();
        scene.create("root", Kind::Box, HashMap::new());
        let mut child_props = HashMap::new();
        child_props.insert(Prop::PARENT, Value::Str("root".into()));
        scene.create("child", Kind::Image, child_props);

        assert_eq!(scene.delete(""), 0);
        assert!(scene.delete_names("").is_empty());
        assert!(scene.get("root").is_some());
        assert!(scene.get("child").is_some());
    }

    #[test]
    fn replacing_an_object_preserves_its_draw_order() {
        let mut scene = Scene::default();
        scene.create("background", Kind::Image, HashMap::new());
        scene.create("logo", Kind::Image, HashMap::new());
        scene.create("background", Kind::Box, HashMap::new());

        let order: Vec<_> = scene
            .draw_order()
            .into_iter()
            .map(|obj| obj.name.as_str())
            .collect();
        assert_eq!(order, ["background", "logo"]);
    }

    fn thumb(zoom: i64) -> Obj {
        let mut props = HashMap::new();
        props.insert(Prop::LEFT, Value::Int(150));
        props.insert(Prop::TOP, Value::Int(80));
        props.insert(Prop::WIDTH, Value::Int(100));
        props.insert(Prop::HEIGHT, Value::Int(60));
        props.insert(Prop::OFFSETX, Value::Int(50));
        props.insert(Prop::OFFSETY, Value::Int(30));
        props.insert(Prop::ZOOMX, Value::Int(zoom));
        props.insert(Prop::ZOOMY, Value::Int(zoom));
        props.insert(Prop::ONLBTNDOWN, Value::Str("click".into()));
        props.insert(Prop::ONRBTNDOWN, Value::Str("right".into()));
        Obj {
            name: "thumb".into(),
            kind: Kind::Image,
            seq: 1,
            props,
            text: vec![],
            shown: 0,
            text_rev: 0,
            frame: 0,
            archived: false,
            born: 0,
            presented: false,
            play: None,
            anim: None,
            placeholder: false,
            ended_unnotified: false,
            is_cinema_component: false,
            layer_type: LayerType::Images as u8,
            menu_auto_width: false,
            menu_auto_height: false,
            scroll_y: 0,
        }
    }

    #[test]
    fn fliph_mirrors_visual_origin_and_propagates_to_children() {
        let mut scene = Scene::default();
        scene.create(
            "hdr2",
            Kind::Image,
            HashMap::from([
                (Prop::LEFT, Value::Int(960)),
                (Prop::TOP, Value::Int(44)),
                (Prop::WIDTH, Value::Int(405)),
                (Prop::HEIGHT, Value::Int(43)),
                (Prop::FLIPH, Value::Bool(true)),
            ]),
        );
        scene.create(
            "hdr2_text",
            Kind::Caption,
            HashMap::from([
                (Prop::PARENT, Value::Str("hdr2".into())),
                (Prop::LEFT, Value::Int(180)),
                (Prop::TOP, Value::Int(7)),
            ]),
        );
        let hdr2 = scene.get("hdr2").unwrap();
        let (x, y, w, h) = scene.placed_rect(hdr2, 405.0, 43.0);
        assert!((x - 555.0).abs() < 1e-9 && (y - 44.0).abs() < 1e-9);
        assert!((w - 405.0).abs() < 1e-9 && (h - 43.0).abs() < 1e-9);
        let child = scene.get("hdr2_text").unwrap();
        let (cx, cy) = scene.abs_pos(child);
        assert!((cx - 735.0).abs() < 1e-9 && (cy - 51.0).abs() < 1e-9);
    }

    #[test]
    fn named_motion_tracks_existence_and_cancellation() {
        let mut scene = Scene::default();
        scene.create(
            "box",
            Kind::Box,
            HashMap::from([(Prop::ALPHA, Value::Int(0))]),
        );
        scene.add_motion(Motion {
            name: Some("fade".into()),
            obj: "box".into(),
            prop: Prop::ALPHA,
            from: 0.0,
            to: 200.0,
            start: 0.0,
            dur: 100.0,
            soft: false,
            move_type: 2,
            is_prop_motion: true,
            paused: false,
            paused_at: None,
        });
        assert!(scene.has_motion("fade"));
        scene.update(50.0);
        assert!(scene.has_motion("fade"));
        assert_eq!(scene.get("box").unwrap().int(Prop::ALPHA, 0), 150);
        assert!(scene.cancel_motion("fade"));
        assert!(!scene.has_motion("fade"));
    }

    #[test]
    fn placed_rect_anchors_the_offset_and_scales_with_zoom() {
        let scene = Scene::default();
        let full = thumb(256);
        let (x, y, w, h) = scene.placed_rect(&full, 100.0, 60.0);
        assert!((x - 100.0).abs() < 1e-9 && (y - 50.0).abs() < 1e-9);
        assert!((w - 100.0).abs() < 1e-9 && (h - 60.0).abs() < 1e-9);

        let half = thumb(128);
        let (x, y, w, h) = scene.placed_rect(&half, 100.0, 60.0);
        assert!((x - 125.0).abs() < 1e-9 && (y - 65.0).abs() < 1e-9);
        assert!((w - 50.0).abs() < 1e-9 && (h - 30.0).abs() < 1e-9);
    }

    #[test]
    fn brightness_subtractive_and_additive_clamps_rgb_and_preserves_alpha() {
        assert_eq!(brightness_offset(0), 0);
        assert_eq!(brightness_offset(-255), -255);
        assert_eq!(brightness_offset(-999), -255);
        assert_eq!(brightness_offset(255), 255);
        assert_eq!(brightness_offset(999), 255);
        assert!((brightness_uniform(-128) - (-128.0 / 255.0)).abs() < 1e-6);
        assert!((brightness_uniform(128) - (128.0 / 255.0)).abs() < 1e-6);

        // Two pixels: opaque midtone (128, 200, 100, 255) and transparent (64, 64, 64, 0).
        let src = [128u8, 200, 100, 255, 64, 64, 64, 0];
        // Subtractive darkening b = -128 crushes values <= 128 to 0 instead of multiplicative gray.
        assert_eq!(
            apply_brightness_rgba(&src, -128),
            vec![0, 72, 0, 255, 0, 0, 0, 0]
        );
        // Subtractive darkening b = -180 crushes values <= 180 to 0.
        assert_eq!(
            apply_brightness_rgba(&src, -180),
            vec![0, 20, 0, 255, 0, 0, 0, 0]
        );
        // Additive brightening b = +128 adds per channel and clamps at 255 while keeping alpha=0.
        assert_eq!(
            apply_brightness_rgba(&src, 128),
            vec![255, 255, 228, 255, 192, 192, 192, 0]
        );
        // Full +255 saturates RGB to 255 without making transparent pixels opaque.
        assert_eq!(
            apply_brightness_rgba(&src, 255),
            vec![255, 255, 255, 255, 255, 255, 255, 0]
        );
    }

    #[test]
    fn pointer_box_uses_the_file_when_width_and_height_are_unset() {
        assert_eq!(pointer_box(0, 0, Some((133, 100))), (133.0, 100.0));
        assert_eq!(pointer_box(40, 0, Some((133, 100))), (40.0, 100.0));
        assert_eq!(pointer_box(0, 0, None), (0.0, 0.0));
    }

    #[test]
    fn ignore_mouse_modes_select_expected_events() {
        let mut scene = Scene::default();
        scene.create(
            "object",
            Kind::Image,
            HashMap::from([(Prop::IGNOREMOUSE, Value::Int(0))]),
        );
        for hit in [MouseHit::Hover, MouseHit::Left, MouseHit::Right] {
            assert!(!scene.get("object").unwrap().ignores_mouse(hit));
        }

        for (mode, expected) in [
            (1, [true, true, true]),
            (2, [false, true, true]),
            (3, [false, true, false]),
            (4, [false, false, true]),
        ] {
            scene.set("object", Prop::IGNOREMOUSE, Value::Int(mode));
            for (hit, ignores) in [MouseHit::Hover, MouseHit::Left, MouseHit::Right]
                .into_iter()
                .zip(expected)
            {
                assert_eq!(
                    scene.get("object").unwrap().ignores_mouse(hit),
                    ignores,
                    "mode {mode}, hit {hit:?}"
                );
            }
        }
    }

    #[test]
    fn ignore_mouse_4_receives_left_click_and_passes_through_right_click() {
        let mut scene = Scene::default();
        let mut cover = HashMap::new();
        cover.insert(Prop::LEFT, Value::Int(0));
        cover.insert(Prop::TOP, Value::Int(0));
        cover.insert(Prop::WIDTH, Value::Int(200));
        cover.insert(Prop::HEIGHT, Value::Int(200));
        cover.insert(Prop::PRIORITY, Value::Int(1100));
        cover.insert(Prop::IGNOREMOUSE, Value::Int(4));
        cover.insert(Prop::ONNOTIFY, Value::Str("box".into()));
        cover.insert(Prop::ONRBTNDOWN, Value::Str("box-right".into()));
        scene.create("box", Kind::Message, cover);

        let mut under = HashMap::new();
        under.insert(Prop::LEFT, Value::Int(10));
        under.insert(Prop::TOP, Value::Int(10));
        under.insert(Prop::WIDTH, Value::Int(40));
        under.insert(Prop::HEIGHT, Value::Int(40));
        under.insert(Prop::PRIORITY, Value::Int(100));
        under.insert(Prop::ONLBTNDOWN, Value::Str("thumb".into()));
        under.insert(Prop::ONRBTNDOWN, Value::Str("thumb-right".into()));
        scene.create("thumb", Kind::Image, under);

        assert_eq!(
            scene
                .hit_handler(
                    20.0,
                    20.0,
                    &[Prop::ONLBTNDOWN, Prop::ONNOTIFY],
                    MouseHit::Left
                )
                .map(|o| o.name.as_str()),
            Some("box")
        );
        assert_eq!(
            scene
                .hit_handler(20.0, 20.0, &[Prop::ONRBTNDOWN], MouseHit::Right)
                .map(|o| o.name.as_str()),
            Some("thumb")
        );
    }
}
