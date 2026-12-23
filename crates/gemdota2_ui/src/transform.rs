use crate::{LayoutUnit as U, Length, Ratio, Rect, Style, geometry::div_round, style::decimal};

type Point = [U; 2];

/// How far the eye is from the screen, in CSS pixels, when no sheet says otherwise.
const PERSPECTIVE: i32 = 1000;

/// Planar CSS transform about the panel's transform-origin. One turn is 65536 brads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transform {
    pub translation: [Length; 2],
    /// How far the panel has come towards the eye, in CSS pixels.
    pub depth: U,
    pub scale: [Ratio; 2],
    pub rotation: i32,
    pub skew: [i32; 2],
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            translation: [Length::ZERO; 2],
            depth: U::ZERO,
            scale: [Ratio::ONE; 2],
            rotation: 0,
            skew: [0; 2],
        }
    }
}

pub(crate) fn angle(s: &str) -> Option<i32> {
    if let Some(turns) = s.strip_suffix("turn") {
        decimal(turns, 65536, 1)
    } else {
        decimal(s.strip_suffix("deg").unwrap_or(s), 65536, 360)
    }
}

/// A share of the size has no meaning for depth: panels are flat.
fn depth(s: &str) -> Option<U> {
    match Length::parse(s)? {
        Length::Px(depth) => Some(depth),
        _ => Some(U::ZERO),
    }
}

impl Transform {
    /// How large the panel looks from where the eye is.
    fn perspective(self) -> Ratio {
        let eye = U::px(PERSPECTIVE).raw();
        let distance = (eye - self.depth.raw()).max(1);
        Ratio(div_round(i64::from(eye) << 16, i64::from(distance)))
    }

    pub(crate) fn parse(mut value: &str) -> Option<Self> {
        let mut result = Self::default();
        if value == "none" {
            return Some(result);
        }
        while !value.trim().is_empty() {
            let (name, rest) = value.split_once('(')?;
            let (args, rest) = rest.split_once(')')?;
            value = rest;
            let mut args = args.split([',', ' ', '\t', '\n']).filter(|s| !s.is_empty());
            let first = args.next()?;
            match name.trim().to_ascii_lowercase().as_str() {
                "translate" | "translate3d" => {
                    result.translation[0] = Length::parse(first)?;
                    if let Some(y) = args.next() {
                        result.translation[1] = Length::parse(y)?;
                    }
                    if let Some(z) = args.next() {
                        result.depth = depth(z)?;
                    }
                }
                "translatex" => result.translation[0] = Length::parse(first)?,
                "translatey" => result.translation[1] = Length::parse(first)?,
                "translatez" => result.depth = depth(first)?,
                "scale" | "scale3d" | "scale2d" => {
                    let x = Ratio::parse(first)?;
                    result.scale = [x, args.next().map_or(Some(x), Ratio::parse)?];
                }
                "scalex" => result.scale[0] = Ratio::parse(first)?,
                "scaley" => result.scale[1] = Ratio::parse(first)?,
                "rotate" | "rotatez" | "rotate2d" => result.rotation = angle(first)?,
                "rotatex" => {
                    let (_, cos) = sin_cos(angle(first)?);
                    result.scale[1] = result.scale[1].product(cos);
                }
                "rotatey" => {
                    let (_, cos) = sin_cos(angle(first)?);
                    result.scale[0] = result.scale[0].product(cos);
                }
                "skew" => {
                    result.skew[0] = angle(first)?;
                    if let Some(y) = args.next() {
                        result.skew[1] = angle(y)?;
                    }
                }
                "skewx" => result.skew[0] = angle(first)?,
                "skewy" => result.skew[1] = angle(first)?,
                _ => return None,
            }
        }
        Some(result)
    }
}

/// An affine map from absolute layout coordinates to the transformed viewport.
/// Use the same map on glyph origins, panel corners and clipping shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Affine {
    pub linear: [[Ratio; 2]; 2],
    pub translation: Point,
}

impl Default for Affine {
    fn default() -> Self {
        Self {
            linear: [[Ratio::ONE, Ratio::ZERO], [Ratio::ZERO, Ratio::ONE]],
            translation: [U::ZERO; 2],
        }
    }
}

impl Affine {
    pub fn map(self, p: Point) -> Point {
        std::array::from_fn(|a| {
            self.linear[a][0].apply(p[0]) + self.linear[a][1].apply(p[1]) + self.translation[a]
        })
    }

    pub fn unmap(self, p: Point) -> Option<Point> {
        if self == Self::default() {
            return Some(p);
        }
        let [[a, b], [c, d]] = self.linear.map(|row| row.map(|n| i128::from(n.0)));
        let det = a * d - b * c;
        if det == 0 {
            return None;
        }
        let x = i128::from((p[0] - self.translation[0]).raw());
        let y = i128::from((p[1] - self.translation[1]).raw());
        let convert = |n: i128| {
            let value = ((n << 16) * det.signum() + n.signum() * det.signum() * (det.abs() / 2))
                / det.abs();
            i32::try_from(value).ok().map(U::from_raw)
        };
        Some([convert(d * x - b * y)?, convert(a * y - c * x)?])
    }

    pub fn bounds(self, rect: Rect) -> Rect {
        if self == Self::default() {
            return rect;
        }
        let mut min = self.map(rect.origin);
        let mut max = min;
        for x in [rect.origin[0], rect.end(0)] {
            for y in [rect.origin[1], rect.end(1)] {
                let p = self.map([x, y]);
                for a in 0..2 {
                    min[a] = min[a].min(p[a]);
                    max[a] = max[a].max(p[a]);
                }
            }
        }
        Rect {
            origin: min,
            size: std::array::from_fn(|a| max[a] - min[a]),
        }
    }

    pub(crate) fn compose(self, style: &Style, rect: Rect) -> Self {
        let t = style.transform;
        if t == Transform::default() && style.pre_scale == Ratio::ONE && style.pre_rotate == 0 {
            return self;
        }
        let pivot: Point = std::array::from_fn(|a| {
            rect.origin[a]
                + style.transform_origin[a]
                    .scaled(style.scale[a])
                    .resolve(rect.size[a])
        });
        let delta: Point = std::array::from_fn(|a| {
            let shift = t.translation[a].scaled(style.scale[a]);
            t.perspective().apply(shift.resolve(rect.size[a]))
        });
        let size = style.pre_scale.product(t.perspective());
        let [sx, sy] = t.scale.map(|v| v.product(size));
        let (sin, cos) = sin_cos(t.rotation.wrapping_add(style.pre_rotate));
        let [tx, ty] = t.skew.map(tan_ratio);
        // Compose Rotation * Scale * Skew: [[1, tx], [ty, 1]].
        let r00 = cos.product(sx);
        let r01 = Ratio(-sin.0).product(sy);
        let r10 = sin.product(sx);
        let r11 = cos.product(sy);
        let local = Self {
            linear: [
                [
                    Ratio(r00.0.saturating_add(r01.product(ty).0)),
                    Ratio(r00.product(tx).0.saturating_add(r01.0)),
                ],
                [
                    Ratio(r10.0.saturating_add(r11.product(ty).0)),
                    Ratio(r10.product(tx).0.saturating_add(r11.0)),
                ],
            ],
            translation: [U::ZERO; 2],
        };
        let anchor = local.map(pivot);
        let linear = std::array::from_fn(|a| {
            std::array::from_fn(|b| {
                let left = self.linear[a][0].product(local.linear[0][b]);
                let right = self.linear[a][1].product(local.linear[1][b]);
                Ratio(left.0.saturating_add(right.0))
            })
        });
        let translation = self.map(std::array::from_fn(|a| pivot[a] - anchor[a] + delta[a]));
        Self {
            linear,
            translation,
        }
    }
}

// CORDIC, with atan(2^-i) expressed in 32-bit turns and the reciprocal gain in Q30.
pub(crate) fn sin_cos(turn: i32) -> (Ratio, Ratio) {
    const ANGLES: [i64; 24] = [
        536870912, 316933406, 167458907, 85004756, 42667331, 21354465, 10679838, 5340245, 2670163,
        1335087, 667544, 333772, 166886, 83443, 41722, 20861, 10430, 5215, 2608, 1304, 652, 326,
        163, 81,
    ];
    if turn & 65535 == 0 {
        return (Ratio::ZERO, Ratio::ONE);
    }
    let mut angle = i64::from(turn as i16) << 16;
    let mut x = 652032874_i64;
    let mut y = 0_i64;
    if angle.abs() > 1 << 30 {
        x = -x;
        angle -= angle.signum() * (1 << 31);
    }
    for (i, step) in ANGLES.into_iter().enumerate() {
        let sign = if angle >= 0 { 1 } else { -1 };
        (x, y) = (x - sign * (y >> i), y + sign * (x >> i));
        angle -= sign * step;
    }
    (Ratio(div_round(y, 1 << 14)), Ratio(div_round(x, 1 << 14)))
}

fn tan_ratio(turn: i32) -> Ratio {
    if turn & 65535 == 0 {
        return Ratio::ZERO;
    }
    let (sin, cos) = sin_cos(turn);
    if cos.0.abs() < 64 {
        return Ratio(sin.0.signum() * (64 << 16));
    }
    Ratio(div_round(i64::from(sin.0) << 16, i64::from(cos.0)))
}
