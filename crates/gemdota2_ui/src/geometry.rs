use std::ops::{Add, AddAssign, Sub, SubAssign};

/// Signed 1/64 of a design pixel. Arithmetic saturates at the bounds of the layout space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct LayoutUnit(i32);

impl LayoutUnit {
    pub const ZERO: Self = Self(0);
    pub const fn px(pixels: i32) -> Self {
        Self(pixels.saturating_mul(64))
    }
    pub const fn raw(self) -> i32 {
        self.0
    }
    pub const fn from_raw(raw: i32) -> Self {
        Self(raw)
    }
    pub(crate) fn scaled(self, num: i32, den: i32) -> Self {
        Self(div_round(
            i64::from(self.0) * i64::from(num),
            i64::from(den),
        ))
    }
}

impl Add for LayoutUnit {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
}
impl AddAssign for LayoutUnit {
    fn add_assign(&mut self, rhs: Self) {
        *self = *self + rhs;
    }
}
impl Sub for LayoutUnit {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}
impl SubAssign for LayoutUnit {
    fn sub_assign(&mut self, rhs: Self) {
        *self = *self - rhs;
    }
}

// Nearest representable subpixel, ties away from zero.
pub(crate) fn div_round(n: i64, d: i64) -> i32 {
    debug_assert!(d > 0);
    let value = n.saturating_add(n.signum() * (d / 2)) / d;
    value.clamp(i32::MIN.into(), i32::MAX.into()) as i32
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub origin: [LayoutUnit; 2],
    pub size: [LayoutUnit; 2],
}

impl Rect {
    pub fn px(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            origin: [x, y].map(LayoutUnit::px),
            size: [width, height].map(LayoutUnit::px),
        }
    }

    pub(crate) fn end(self, axis: usize) -> LayoutUnit {
        self.origin[axis] + self.size[axis]
    }

    pub fn intersect(self, other: Self) -> Self {
        let origin = std::array::from_fn(|a| self.origin[a].max(other.origin[a]));
        let size = std::array::from_fn(|a| {
            (self.end(a).min(other.end(a)) - origin[a]).max(LayoutUnit::ZERO)
        });
        Self { origin, size }
    }

    /// Half-open edges assign a shared seam to exactly one panel.
    pub fn contains(self, point: [LayoutUnit; 2]) -> bool {
        (0..2).all(|a| self.origin[a] <= point[a] && point[a] < self.end(a))
    }
}

/// Signed 1/64 of a device pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalPx(i32);

impl PhysicalPx {
    pub const fn raw(self) -> i32 {
        self.0
    }
}

/// Safe rectangle in device pixels, after device pixel ratio (DPR) is applied by the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewport {
    origin: [i32; 2],
    size: [i32; 2],
}

const DESIGN_HEIGHT: i32 = 1080;

impl Viewport {
    pub fn new(width: i32, height: i32) -> Option<Self> {
        let size = [width, height];
        size.iter()
            .all(|&x| (1..=i32::MAX / 64).contains(&x))
            .then_some(Self {
                origin: [0; 2],
                size,
            })
    }

    pub fn inset(self, left: i32, top: i32, right: i32, bottom: i32) -> Option<Self> {
        if [left, top, right, bottom].iter().any(|&x| x < 0) {
            return None;
        }
        let mut inner = Self::new(
            self.size[0].checked_sub(left)?.checked_sub(right)?,
            self.size[1].checked_sub(top)?.checked_sub(bottom)?,
        )?;
        inner.origin = [self.origin[0] + left, self.origin[1] + top];
        Some(inner)
    }

    /// Edges of the device-safe rectangle in physical pixels.
    pub fn physical_bounds(self) -> ([i32; 2], [i32; 2]) {
        (self.origin, self.size)
    }
    pub fn scale(self, v: LayoutUnit) -> PhysicalPx {
        PhysicalPx(v.scaled(self.size[1], DESIGN_HEIGHT).raw())
    }
    /// Device width of a drawn line: whole pixels, as many as fit in it, and never less than one. The part of
    /// a pixel would be drawn on one side of a panel and not on the other. The game has one pixel for a
    /// width of 1.5, of 1.67 and of 1.85.
    pub fn stroke(self, width: LayoutUnit) -> PhysicalPx {
        if width <= LayoutUnit::ZERO {
            return PhysicalPx(0);
        }
        PhysicalPx((self.scale(width).raw() / 64).max(1) * 64)
    }
    /// Design-space room that a [`stroke`](Self::stroke) of `width` takes. Rounded up, so whatever
    /// is laid out next to the line never covers it.
    pub fn stroke_extent(self, width: LayoutUnit) -> LayoutUnit {
        if width <= LayoutUnit::ZERO {
            return width;
        }
        let device_pixel = (DESIGN_HEIGHT * 64 + self.size[1] - 1) / self.size[1];
        width.max(LayoutUnit(device_pixel))
    }
    /// The design-space length of so many device pixels.
    pub(crate) fn pixels(self, count: i64) -> LayoutUnit {
        LayoutUnit(div_round(
            count.saturating_mul(i64::from(DESIGN_HEIGHT) * 64),
            i64::from(self.size[1]),
        ))
    }
    /// The whole device pixels nearest to a length, in design units.
    pub(crate) fn nearest_pixels(self, v: LayoutUnit) -> LayoutUnit {
        self.whole_pixels(v + self.pixels(1).scaled(1, 2))
    }
    /// `v` without the part of a device pixel at its end.
    pub(crate) fn whole_pixels(self, v: LayoutUnit) -> LayoutUnit {
        self.pixels(i64::from(self.scale(v).raw()).div_euclid(64))
    }
    /// The device pixels that `v` touches.
    pub(crate) fn touched_pixels(self, v: LayoutUnit) -> LayoutUnit {
        self.pixels((i64::from(self.scale(v).raw()) + 63).div_euclid(64))
    }
    pub fn bounds(self) -> Rect {
        Rect {
            origin: [LayoutUnit::ZERO; 2],
            size: self
                .size
                .map(|v| LayoutUnit::px(v).scaled(DESIGN_HEIGHT, self.size[1])),
        }
    }

    pub fn point(self, x: i32, y: i32) -> [LayoutUnit; 2] {
        std::array::from_fn(|a| {
            LayoutUnit::px([x, y][a].saturating_sub(self.origin[a]))
                .scaled(DESIGN_HEIGHT, self.size[1])
        })
    }

    /// Convert subpixel Q26.6 device coordinates to 1080-high design `LayoutUnit`s.
    pub fn point_q6(self, x_q6: i32, y_q6: i32) -> [LayoutUnit; 2] {
        std::array::from_fn(|a| {
            LayoutUnit::from_raw([x_q6, y_q6][a].saturating_sub(self.origin[a].saturating_mul(64)))
                .scaled(DESIGN_HEIGHT, self.size[1])
        })
    }

    /// [x, y, width, height]. Round the two edges so adjacent boxes stay adjacent.
    pub fn physical(self, rect: Rect) -> [PhysicalPx; 4] {
        let edge = |v: LayoutUnit, axis: usize| {
            v.scaled(self.size[1], DESIGN_HEIGHT)
                .raw()
                .saturating_add(self.origin[axis] * 64)
        };
        let x = edge(rect.origin[0], 0);
        let y = edge(rect.origin[1], 1);
        [
            x,
            y,
            edge(rect.end(0), 0).saturating_sub(x),
            edge(rect.end(1), 1).saturating_sub(y),
        ]
        .map(PhysicalPx)
    }
}
