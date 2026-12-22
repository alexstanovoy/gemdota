//! Retained Panorama v1 draw vocabulary on the UI / renderer boundary.
//! Pure fixed-point records: no GPU, font, or UI crate dependency.

/// Maximum number of color stops carried by one [`OverlayGradient`].
pub const MAX_GRADIENT_STOPS: usize = 8;

/// Fixed bounded offscreen atlas size for per-panel layer `blur: gaussian(...)` passes.
pub const BLUR_ATLAS_SIZE: [u32; 2] = [1024, 1024];

/// Maximum side length (in texels) allocated to any single blurred layer in the blur atlas.
pub const BLUR_MAX_CELL_SIDE: u32 = 512;

/// Gutter in texels separating packed blur regions inside the blur atlas.
pub const BLUR_GUTTER: u32 = 2;

/// Maximum distinct blurred panels packed into the offscreen blur atlas in one frame.
pub const MAX_BLUR_REGIONS: usize = 16;

/// Maximum source quads across all active per-panel blur layers in one frame.
pub const MAX_BLUR_QUADS: usize = 4096;

/// Maximum distinct transformed or rounded ancestor clips in one frame's main overlay clip table.
pub const MAX_COMPLEX_CLIPS: usize = 256;

/// Maximum complex clips across all active per-panel blur layers in one frame.
pub const MAX_BLUR_CLIPS: usize = 64;

/// Maximum analytical CSS gradients across all active per-panel blur layers in one frame.
pub const MAX_BLUR_GRADIENTS: usize = 128;

/// Fixed bounded offscreen atlas size for multi-panel `<DOTAScenePanel>` and `<DOTAParticleScenePanel>` targets.
pub const SCENE_PANEL_ATLAS_SIZE: [u32; 2] = [1536, 1536];

/// Maximum side length (in texels) allocated to any single scene-panel region in the scene atlas.
pub const SCENE_PANEL_MAX_CELL_SIDE: u32 = 1024;

/// Gutter in texels separating packed scene-panel regions inside the scene atlas.
pub const SCENE_PANEL_GUTTER: u32 = 2;

/// Maximum distinct `<DOTAScenePanel>` / `<DOTAPortrait>` sub-viewports packed in one frame.
pub const MAX_SCENE_PANELS: usize = 8;

/// Maximum distinct `<DOTAParticleScenePanel>` sub-viewports packed in one frame.
pub const MAX_PARTICLE_SCENES: usize = 8;

/// Compute the bounded `[cell_w, cell_h]` texel dimensions for one scene panel's physical size
/// `size_q6` (`[width_q6, height_q6]`) inside `SCENE_PANEL_ATLAS_SIZE` using exact integer math.
#[must_use]
pub const fn scene_panel_atlas_cell(size_q6: [i32; 2]) -> [u32; 2] {
    let mut w_px = (size_q6[0] as i64 + 63) / 64;
    if w_px < 1 {
        w_px = 1;
    } else if w_px > 4096 {
        w_px = 4096;
    }
    let mut h_px = (size_q6[1] as i64 + 63) / 64;
    if h_px < 1 {
        h_px = 1;
    } else if h_px > 4096 {
        h_px = 4096;
    }
    let w_px = w_px as u32;
    let h_px = h_px as u32;
    let max_dim = if w_px > h_px { w_px } else { h_px };
    if max_dim > SCENE_PANEL_MAX_CELL_SIDE {
        let max_u64 = max_dim as u64;
        let cap_u64 = SCENE_PANEL_MAX_CELL_SIDE as u64;
        let mut cw = ((w_px as u64) * cap_u64).div_ceil(max_u64);
        if cw < 1 {
            cw = 1;
        } else if cw > cap_u64 {
            cw = cap_u64;
        }
        let mut ch = ((h_px as u64) * cap_u64).div_ceil(max_u64);
        if ch < 1 {
            ch = 1;
        } else if ch > cap_u64 {
            ch = cap_u64;
        }
        [cw as u32, ch as u32]
    } else {
        [w_px, h_px]
    }
}

/// Compute the pixel dimensions `[cell_w, cell_h]` and source pixel extent `[w_px, h_px]`
/// for one blurred layer's `bounds_q6` in the blur atlas using exact integer arithmetic.
#[must_use]
pub const fn blur_atlas_cell(bounds_q6: [i32; 4]) -> ([u32; 2], [u32; 2]) {
    let raw_w = bounds_q6[2] as i64 - bounds_q6[0] as i64;
    let raw_h = bounds_q6[3] as i64 - bounds_q6[1] as i64;
    let mut w_px = (raw_w + 63) / 64;
    if w_px < 1 {
        w_px = 1;
    } else if w_px > 4096 {
        w_px = 4096;
    }
    let mut h_px = (raw_h + 63) / 64;
    if h_px < 1 {
        h_px = 1;
    } else if h_px > 4096 {
        h_px = 4096;
    }
    let w_px = w_px as u32;
    let h_px = h_px as u32;
    let max_dim = if w_px > h_px { w_px } else { h_px };
    if max_dim > BLUR_MAX_CELL_SIDE {
        let max_u64 = max_dim as u64;
        let cap_u64 = BLUR_MAX_CELL_SIDE as u64;
        let mut cw = ((w_px as u64) * cap_u64).div_ceil(max_u64);
        if cw < 1 {
            cw = 1;
        } else if cw > cap_u64 {
            cw = cap_u64;
        }
        let mut ch = ((h_px as u64) * cap_u64).div_ceil(max_u64);
        if ch < 1 {
            ch = 1;
        } else if ch > cap_u64 {
            ch = cap_u64;
        }
        ([cw as u32, ch as u32], [w_px, h_px])
    } else {
        ([w_px, h_px], [w_px, h_px])
    }
}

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
    /// For an outer shadow, the insets from this quad to the panel box that casts it instead.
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
    pub complex_clip_fallbacks: u32,
    pub missing: &'a [u32],
    pub clips: &'a [OverlayClip],
    pub clips_changed: bool,
    pub gradients: &'a [OverlayGradient],
    pub gradients_changed: bool,
}
