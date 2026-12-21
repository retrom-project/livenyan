//! Parser for LiveMaker `.imp` image hotspot maps (`MapImgNew` / `PR_MAPSOURCE`).
//!
//! Binary layout (little-endian, CP932 strings):
//! - `u32 count`
//! - `count` entries:
//!   - `u32 name_len`, `name_len` bytes (CP932)
//!   - `u8 shape`:
//!     - `0`: Rectangle (`i32 left, top, right, bottom`)
//!     - `1`: Ellipse/Circle (`i32 left, top, right, bottom`)
//!     - `2`: Polygon (`u32 point_count`, then `point_count * (i32 x, i32 y)`)

use crate::util::cp932;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapShape {
    Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    },
    Ellipse {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    },
    Polygon(Vec<(i32, i32)>),
}

impl MapShape {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        match self {
            MapShape::Rect {
                left,
                top,
                right,
                bottom,
            } => {
                let (x0, x1) = ((*left).min(*right) as f64, (*left).max(*right) as f64);
                let (y0, y1) = ((*top).min(*bottom) as f64, (*top).max(*bottom) as f64);
                x >= x0 && x <= x1 && y >= y0 && y <= y1
            }
            MapShape::Ellipse {
                left,
                top,
                right,
                bottom,
            } => {
                let rx = ((*right - *left).abs() as f64) * 0.5;
                let ry = ((*bottom - *top).abs() as f64) * 0.5;
                if rx <= 0.0 || ry <= 0.0 {
                    return false;
                }
                let cx = (*left + *right) as f64 * 0.5;
                let cy = (*top + *bottom) as f64 * 0.5;
                let dx = (x - cx) / rx;
                let dy = (y - cy) / ry;
                dx * dx + dy * dy <= 1.0
            }
            MapShape::Polygon(pts) => {
                if pts.len() < 3 {
                    return false;
                }
                let mut inside = false;
                let mut j = pts.len() - 1;
                for i in 0..pts.len() {
                    let (xi, yi) = (pts[i].0 as f64, pts[i].1 as f64);
                    let (xj, yj) = (pts[j].0 as f64, pts[j].1 as f64);
                    let intersects = ((yi > y) != (yj > y))
                        && (x < (xj - xi) * (y - yi) / (yj - yi) + xi);
                    if intersects {
                        inside = !inside;
                    }
                    j = i;
                }
                inside
            }
        }
    }

    pub fn bounds(&self) -> Option<(i32, i32, i32, i32)> {
        match self {
            MapShape::Rect {
                left,
                top,
                right,
                bottom,
            }
            | MapShape::Ellipse {
                left,
                top,
                right,
                bottom,
            } => Some((
                (*left).min(*right),
                (*top).min(*bottom),
                (*left).max(*right),
                (*top).max(*bottom),
            )),
            MapShape::Polygon(pts) => {
                let first = *pts.first()?;
                let (mut l, mut t, mut r, mut b) = (first.0, first.1, first.0, first.1);
                for &(px, py) in pts {
                    l = l.min(px);
                    t = t.min(py);
                    r = r.max(px);
                    b = b.max(py);
                }
                Some((l, t, r, b))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapArea {
    pub name: String,
    pub shape: MapShape,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageMap {
    pub areas: Vec<MapArea>,
}

impl ImageMap {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut off = 0usize;
        let read_u32 = |off: &mut usize| -> Result<u32, String> {
            let end = off.checked_add(4).ok_or("imp offset overflow")?;
            let sl = bytes.get(*off..end).ok_or("truncated imp u32")?;
            *off = end;
            Ok(u32::from_le_bytes(sl.try_into().unwrap()))
        };
        let read_i32 = |off: &mut usize| -> Result<i32, String> {
            read_u32(off).map(|v| v as i32)
        };
        let read_u8 = |off: &mut usize| -> Result<u8, String> {
            let b = *bytes.get(*off).ok_or("truncated imp u8")?;
            *off += 1;
            Ok(b)
        };

        let count = read_u32(&mut off)? as usize;
        if count > 4096 {
            return Err(format!("imp area count too large: {count}"));
        }
        let mut areas = Vec::with_capacity(count);
        for _ in 0..count {
            let name_len = read_u32(&mut off)? as usize;
            let end = off.checked_add(name_len).ok_or("imp name overflow")?;
            let raw_name = bytes.get(off..end).ok_or("truncated imp area name")?;
            off = end;
            let name = cp932(raw_name);
            let shape_tag = read_u8(&mut off)?;
            let shape = match shape_tag {
                0 => {
                    let left = read_i32(&mut off)?;
                    let top = read_i32(&mut off)?;
                    let right = read_i32(&mut off)?;
                    let bottom = read_i32(&mut off)?;
                    MapShape::Rect {
                        left,
                        top,
                        right,
                        bottom,
                    }
                }
                1 => {
                    let left = read_i32(&mut off)?;
                    let top = read_i32(&mut off)?;
                    let right = read_i32(&mut off)?;
                    let bottom = read_i32(&mut off)?;
                    MapShape::Ellipse {
                        left,
                        top,
                        right,
                        bottom,
                    }
                }
                2 => {
                    let npts = read_u32(&mut off)? as usize;
                    if npts > 4096 {
                        return Err(format!("imp polygon too large: {npts}"));
                    }
                    let mut pts = Vec::with_capacity(npts);
                    for _ in 0..npts {
                        pts.push((read_i32(&mut off)?, read_i32(&mut off)?));
                    }
                    MapShape::Polygon(pts)
                }
                other => return Err(format!("unknown imp shape tag {other}")),
            };
            areas.push(MapArea { name, shape });
        }
        Ok(Self { areas })
    }

    /// Returns `(area_index, area_name)` for the first area containing `(x, y)`.
    pub fn hit_test(&self, x: f64, y: f64) -> Option<(usize, &str)> {
        self.areas
            .iter()
            .enumerate()
            .find(|(_, area)| area.shape.contains(x, y))
            .map(|(idx, area)| (idx, area.name.as_str()))
    }

    /// True if all areas fit inside `[0..=w, 0..=h]` (local image coordinates).
    pub fn fits_in_local_bounds(&self, w: f64, h: f64) -> bool {
        !self.areas.is_empty()
            && self.areas.iter().all(|a| {
                a.shape.bounds().is_some_and(|(l, t, r, b)| {
                    l >= 0 && t >= 0 && (r as f64) <= w + 1.0 && (b as f64) <= h + 1.0
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_shigetsu_imp_rect_and_hit_tests() {
        // Exact 39-byte layout of グラフィック\シナリオナビ\シナリオ.imp:
        // count=1, name="過去へ馳せる夢" (14 CP932 bytes), shape=0 (Rect), (120, 2330, 279, 2389)
        let bytes: &[u8] = &[
            0x01, 0x00, 0x00, 0x00, 0x0e, 0x00, 0x00, 0x00, 0x89, 0xdf, 0x8b, 0x8e, 0x82, 0xd6,
            0x92, 0x79, 0x82, 0xb9, 0x82, 0xe9, 0x96, 0xb2, 0x00, 0x78, 0x00, 0x00, 0x00, 0x1a,
            0x09, 0x00, 0x00, 0x17, 0x01, 0x00, 0x00, 0x55, 0x09, 0x00, 0x00,
        ];
        let map = ImageMap::parse(bytes).unwrap();
        assert_eq!(map.areas.len(), 1);
        assert_eq!(map.areas[0].name, "過去へ馳せる夢");
        assert_eq!(
            map.areas[0].shape,
            MapShape::Rect {
                left: 120,
                top: 2330,
                right: 279,
                bottom: 2389,
            }
        );
        assert_eq!(map.hit_test(200.0, 2350.0), Some((0, "過去へ馳せる夢")));
        assert_eq!(map.hit_test(50.0, 50.0), None);
    }

    #[test]
    fn parses_ellipse_and_polygon_shapes() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2u32.to_le_bytes());
        // Area 0: Ellipse "circle" (0,0)-(100,100)
        bytes.extend_from_slice(&6u32.to_le_bytes());
        bytes.extend_from_slice(b"circle");
        bytes.push(1);
        for v in [0i32, 0, 100, 100] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        // Area 1: Triangle "tri" (200,0)-(300,0)-(250,100)
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(b"tri");
        bytes.push(2);
        bytes.extend_from_slice(&3u32.to_le_bytes());
        for (x, y) in [(200i32, 0i32), (300, 0), (250, 100)] {
            bytes.extend_from_slice(&x.to_le_bytes());
            bytes.extend_from_slice(&y.to_le_bytes());
        }
        let map = ImageMap::parse(&bytes).unwrap();
        assert_eq!(map.hit_test(50.0, 50.0), Some((0, "circle")));
        assert_eq!(map.hit_test(2.0, 2.0), None); // corner outside circle
        assert_eq!(map.hit_test(250.0, 30.0), Some((1, "tri")));
        assert_eq!(map.hit_test(205.0, 90.0), None);
    }
}
