//! Retained Panorama v1 draw vocabulary on the UI / renderer boundary.
//! Pure fixed-point records: no GPU, font, or UI crate dependency.

/// Maximum number of color stops carried by one [`OverlayGradient`].
pub const MAX_GRADIENT_STOPS: usize = 8;

/// A resolved stock image or bound texture on a resident GPU page.
/// `uv_q16` stores `[u0, v0, u1, v1]` in unsigned Q16.16 (`0..=65536` for `[0, 1]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintRegion {
    pub page: u32,
    pub layer: u32,
    pub ycocg: bool,
    pub uv_q16: [u32; 4],
}

impl PaintRegion {
    pub const FULL_UV: [u32; 4] = [0, 0, 65536, 65536];

    #[must_use]
    pub const fn full(page: u32, layer: u32, ycocg: bool) -> Self {
        Self {
            page,
            layer,
            ycocg,
            uv_q16: Self::FULL_UV,
        }
    }

    /// Compose a sub-rectangle `[u0, v0, u1, v1]` (Q16.16 in `0..=65536`) inside this region.
    #[must_use]
    pub fn sub_uv(self, sub_q16: [u32; 4]) -> Self {
        if sub_q16 == Self::FULL_UV {
            return self;
        }
        let lerp = |a: u32, b: u32, t: u32| -> u32 {
            let delta = i64::from(b) - i64::from(a);
            let shifted = (delta * i64::from(t) + if delta >= 0 { 32768 } else { -32768 }) / 65536;
            (i64::from(a) + shifted).clamp(0, 65536) as u32
        };
        Self {
            uv_q16: [
                lerp(self.uv_q16[0], self.uv_q16[2], sub_q16[0]),
                lerp(self.uv_q16[1], self.uv_q16[3], sub_q16[1]),
                lerp(self.uv_q16[0], self.uv_q16[2], sub_q16[2]),
                lerp(self.uv_q16[1], self.uv_q16[3], sub_q16[3]),
            ],
            ..self
        }
    }
}

/// Hardware blend mode for one retained overlay quad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlendMode {
    #[default]
    Normal,
    Screen,
    Overlay,
}

/// Soft shadow rendering mode for one retained overlay quad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShadowMode {
    #[default]
    None,
    /// Outer soft drop shadow including interior fill (`box-shadow: fill ...`).
    OuterFill,
    /// Outer soft drop shadow clipped outside the panel box (`box-shadow: ...`).
    OuterHollow,
    /// Inner soft shadow inside the panel box (`box-shadow: inset ...`).
    Inset,
}

/// One stop of a Panorama CSS `gradient(...)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GradientStop {
    /// Stop position in Q16.16 (`0..=65536` for `0%..=100%`).
    pub offset_q16: i32,
    /// Unpremultiplied sRGB color `[r, g, b, a]`.
    pub srgb: [u8; 4],
}

/// Parsed Panorama CSS linear or radial gradient in normalized panel space (Q16.16).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverlayGradient {
    pub radial: bool,
    /// Linear: `[x0, y0, x1, y1]`; Radial: `[cx, cy, ox, oy]` in Q16.16.
    pub points_q16: [i32; 4],
    /// Radial radii `[rx, ry]` in Q16.16; zero for linear gradients.
    pub radii_q16: [i32; 2],
    pub stop_count: u8,
    pub stops: [GradientStop; MAX_GRADIENT_STOPS],
}

/// Optional `opacity-mask` texture and strength applied to a quad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayOpacityMask {
    pub region: PaintRegion,
    /// Strength in Q16.16 (`0..=65536`; `65536` = full mask).
    pub strength_q16: i32,
}

/// Optional radial sector clip (`progress` sweep or CSS `clip: radial(...)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RadialClip {
    /// Normalized center `[cx, cy]` in Q16.16 (`32768` = 50%).
    pub center_q16: [i32; 2],
    /// Start angle clockwise from 12 o'clock in 16-bit turns (`65536` = 360°).
    pub start_turn: i32,
    /// Sweep angle in 16-bit turns (`65536` = full turn; positive clockwise).
    pub sweep_turn: i32,
}

/// Pixel source for one retained overlay quad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintSource {
    Solid,
    /// Placement inside layer 0 of the mutable R8 glyph atlas.
    /// Zero width or height samples the transparent gutter texel.
    Glyph {
        origin: [u32; 2],
        size: [u32; 2],
    },
    Image(PaintRegion),
    /// 0-based index into [`OverlaySummary::gradients`].
    Gradient(u32),
}

/// One retained UI quad in flat painter order.
/// Corners, clip, radii, border widths, and shadow blur use signed 1/64 physical pixels (`Q26.6`).
/// `filters_q16` is `[brightness, saturation, contrast]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayQuad {
    pub source: PaintSource,
    pub corners: [[i32; 2]; 4],
    pub clip: [i32; 4],
    pub srgb: [u8; 4],
    pub filters_q16: [i32; 3],
    /// Hue rotation in 16-bit turns (`65536` = 360°).
    pub hue_turn: i32,
    /// Per-corner radii `[top_left, top_right, bottom_right, bottom_left]` in Q26.6.
    pub radii: [i32; 4],
    /// Hollow border stroke widths `[top, right, bottom, left]` in Q26.6 (`[0; 4]` = filled).
    pub border: [i32; 4],
    pub radial_clip: Option<RadialClip>,
    /// Soft shadow blur radius in Q26.6 (`0` = no blur falloff).
    pub shadow_blur: i32,
    pub shadow_mode: ShadowMode,
    /// When true, tint the alpha silhouette of `source` by `srgb` (`img-shadow`).
    pub silhouette: bool,
    pub blend: BlendMode,
    pub opacity_mask: Option<OverlayOpacityMask>,
    /// 1-based index into [`OverlaySummary::gradients`] for `opacity-brush`, or `0` for none.
    pub opacity_brush: u32,
    /// 1-based index into the cut's complex clip table, or `0` for rectangular scissor only.
    pub clip_node: u32,
}

/// One transformed or rounded ancestor clip node in the cut's clip tree.
/// `parent` is a 1-based index into the same table, or `0` for none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayClip {
    pub parent: u32,
    pub corners: [[i32; 2]; 4],
    pub axes: [bool; 2],
    pub radii: [i32; 4],
}

/// Tight R8 glyph coverage upload for layer 0 of the mutable overlay atlas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayMask<'a> {
    pub origin: [u32; 2],
    pub size: [u32; 2],
    pub bytes: &'a [u8],
}

/// One contiguous range of updated quads at `first..first + items.len()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayRange<'a> {
    pub first: u32,
    pub items: &'a [OverlayQuad],
}

/// Borrowed frame metadata for one retained Panorama overlay publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlaySummary<'a> {
    pub side: u32,
    pub length: u32,
    pub complex_clips: u32,
    pub missing: &'a [u32],
    pub clips: &'a [OverlayClip],
    pub clips_changed: bool,
    pub gradients: &'a [OverlayGradient],
    pub gradients_changed: bool,
}
