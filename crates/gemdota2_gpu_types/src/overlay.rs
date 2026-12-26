//! Retained Panorama v1 draw vocabulary on the UI / renderer boundary.
//! Pure fixed-point records: no GPU, font, or UI crate dependency.

/// Maximum number of color stops carried by one [`OverlayGradient`].
pub const MAX_GRADIENT_STOPS: usize = 8;

/// Size of the offscreen atlas for per-panel layer `blur: gaussian(...)` passes while all layers
/// fit it. It is larger while a layer that is hardly blurred needs its pixels.
pub const BLUR_ATLAS_SIZE: [u32; 2] = [1024, 1024];

/// The largest the atlas of the blurred layers gets.
pub const BLUR_MAX_ATLAS_SIZE: [u32; 2] = [4096, 8192];

/// Least deviation of a blur in the texels it is drawn with, in Q26.6. A layer is drawn coarser
/// than the screen only as far as its blur hides that: letters would turn into blocks otherwise.
pub const BLUR_MIN_SIGMA_Q6: i32 = 2 * 64;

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

/// Size of the offscreen atlas for multi-panel `<DOTAScenePanel>` and `<DOTAParticleScenePanel>`
/// targets. That of the scene panels is larger while one of them does not fit.
pub const SCENE_PANEL_ATLAS_SIZE: [u32; 2] = [1536, 1536];

/// Longest side of a particle scene, and of a scene panel while the atlas has its usual size.
pub const SCENE_PANEL_MAX_CELL_SIDE: u32 = 1024;

/// Longest side of a scene panel: that of a 4K screen, so that a body on it is drawn pixel for pixel.
pub const SCENE_PANEL_MAX_SIDE: u32 = 3840;

/// Longest side of the atlas of the scene panels.
pub const SCENE_PANEL_MAX_ATLAS_SIDE: u32 = 8192;

/// Gutter in texels separating packed scene-panel regions inside the scene atlas.
pub const SCENE_PANEL_GUTTER: u32 = 2;

/// Maximum distinct `<DOTAScenePanel>` / `<DOTAPortrait>` sub-viewports packed in one frame.
pub const MAX_SCENE_PANELS: usize = 16;

/// Maximum distinct `<DOTAParticleScenePanel>` sub-viewports packed in one frame.
pub const MAX_PARTICLE_SCENES: usize = 8;

/// Compute the bounded `[cell_w, cell_h]` texel dimensions for one scene panel's physical size
/// `size_q6` (`[width_q6, height_q6]`), with no side longer than `cap`, using exact integer math.
#[must_use]
pub const fn scene_panel_atlas_cell(size_q6: [i32; 2], cap: u32) -> [u32; 2] {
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
    if max_dim > cap {
        let max_u64 = max_dim as u64;
        let cap_u64 = cap as u64;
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

/// How large a blurred layer is in the atlas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlurCell {
    pub size: [u32; 2],
    /// How many times the pixels of the screen are halved.
    pub halvings: u32,
}

/// The cell of a layer with bounds and the deviation of its blur in Q26.6 pixels.
#[must_use]
pub const fn blur_atlas_cell(bounds_q6: [i32; 4], sigma_q6: i32) -> BlurCell {
    let width = (bounds_q6[2] as i64 - bounds_q6[0] as i64 + 63) / 64;
    let height = (bounds_q6[3] as i64 - bounds_q6[1] as i64 + 63) / 64;
    let mut halvings = 0;
    while halvings < 16 {
        let is_fine = sigma_q6 >> (halvings + 1) < BLUR_MIN_SIGMA_Q6;
        let fits = halved(width, halvings) <= BLUR_MAX_ATLAS_SIZE[0]
            && halved(height, halvings) <= BLUR_MAX_ATLAS_SIZE[1];
        if is_fine && fits {
            break;
        }
        halvings += 1;
    }
    BlurCell {
        size: [halved(width, halvings), halved(height, halvings)],
        halvings,
    }
}

const fn halved(side: i64, times: u32) -> u32 {
    let halved = (side + (1 << times) - 1) >> times;
    if halved < 1 { 1 } else { halved as u32 }
}

/// Lays the cells of blurred layers out in rows.
#[derive(Clone, Copy, Debug)]
pub struct BlurShelves {
    size: [u32; 2],
    next: [u32; 2],
    row_height: u32,
}

impl BlurShelves {
    #[must_use]
    pub const fn new(size: [u32; 2]) -> Self {
        Self {
            size,
            next: [0; 2],
            row_height: 0,
        }
    }

    /// Where a cell starts, if there is room for it.
    pub fn place(&mut self, cell: [u32; 2]) -> Option<[u32; 2]> {
        let mut after = *self;
        if after.next[0] > 0 && after.next[0].saturating_add(cell[0]) > after.size[0] {
            let below = after.next[1].saturating_add(after.row_height);
            after.next = [0, below.saturating_add(BLUR_GUTTER)];
            after.row_height = 0;
        }
        let start = after.next;
        let end = [0, 1].map(|axis| start[axis].saturating_add(cell[axis]));
        if end[0] > after.size[0] || end[1] > after.size[1] {
            return None;
        }
        after.next[0] = end[0].saturating_add(BLUR_GUTTER);
        after.row_height = after.row_height.max(cell[1]);
        *self = after;
        Some(start)
    }
}

/// Where each blurred layer starts in the atlas.
pub type BlurStarts = [Option<[u32; 2]>; MAX_BLUR_REGIONS];

/// The atlas for blurred layers, and where each of them starts in it. One that has no room in the
/// largest atlas starts nowhere.
#[must_use]
pub fn blur_atlas(cells: &[[u32; 2]]) -> ([u32; 2], BlurStarts) {
    let place = |size| {
        let mut shelves = BlurShelves::new(size);
        core::array::from_fn(|index| shelves.place(*cells.get(index)?))
    };
    let usual: BlurStarts = place(BLUR_ATLAS_SIZE);
    if usual.iter().zip(cells).all(|(start, _)| start.is_some()) {
        return (BLUR_ATLAS_SIZE, usual);
    }
    let starts: BlurStarts = place(BLUR_MAX_ATLAS_SIZE);
    let mut size = BLUR_ATLAS_SIZE;
    for (start, cell) in starts.iter().zip(cells) {
        if let Some(start) = start {
            size = [0, 1].map(|axis| size[axis].max(start[axis] + cell[axis]));
        }
    }
    (size, starts)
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
    /// When true, scale both linear RGB colour and alpha cover by the mask texel instead of
    /// applying CSS luminance opacity masking.
    pub modulate_rgba: bool,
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
    /// Hollow border stroke widths `[top, right, bottom, left]` in Q26.6 (`[0; 4]` = filled). A straight
    /// side shows the whole pixels of its width, and a round corner the part of one as well.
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

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN_4K_Q6: [i32; 4] = [0, 0, 3840 * 64, 2160 * 64];

    #[test]
    fn a_layer_that_is_hardly_blurred_keeps_every_pixel_of_the_screen() {
        for sigma_q6 in [0, 32, 3 * 64] {
            let cell = blur_atlas_cell(SCREEN_4K_Q6, sigma_q6);
            let whole = BlurCell {
                size: [3840, 2160],
                halvings: 0,
            };
            assert_eq!(cell, whole, "with a blur of {sigma_q6:?}");
        }
    }

    #[test]
    fn a_blur_is_never_drawn_with_fewer_texels_than_hide_the_coarseness() {
        for sigma_q6 in (0..32 * 64).step_by(7) {
            let cell = blur_atlas_cell(SCREEN_4K_Q6, sigma_q6);
            let texels_q6 = sigma_q6 >> cell.halvings;
            assert!(
                cell.halvings == 0 || texels_q6 >= BLUR_MIN_SIGMA_Q6,
                "{sigma_q6}"
            );
            // Nor with many more, which would only take time.
            assert!(texels_q6 < 2 * BLUR_MIN_SIGMA_Q6, "{sigma_q6}");
        }
    }

    #[test]
    fn a_layer_larger_than_the_atlas_is_halved_until_it_fits() {
        let cell = blur_atlas_cell([-640, 0, 7680 * 64 - 640, 4320 * 64], 0);
        assert_eq!((cell.size, cell.halvings), ([3840, 2160], 1));
    }

    #[test]
    fn the_atlas_grows_only_when_a_layer_does_not_fit_and_layers_never_overlap() {
        let small = [[400, 300], [700, 200], [1024, 500]];
        assert_eq!(
            blur_atlas(&small).0,
            BLUR_ATLAS_SIZE,
            "all of these fit the usual one"
        );
        let cells = [[3840, 2160], [400, 300], [300, 40], [2000, 900]];
        let (size, starts) = blur_atlas(&cells);
        assert!(size[0] <= BLUR_MAX_ATLAS_SIZE[0] && size[1] <= BLUR_MAX_ATLAS_SIZE[1]);
        let rects: [[u32; 4]; 4] = core::array::from_fn(|i| {
            let [x, y] = starts[i].expect("there is room for all of them");
            [x, y, x + cells[i][0], y + cells[i][1]]
        });
        for (i, a) in rects.iter().enumerate() {
            assert!(a[2] <= size[0] && a[3] <= size[1]);
            for b in &rects[..i] {
                let apart = a[0] >= b[2] || b[0] >= a[2] || a[1] >= b[3] || b[1] >= a[3];
                assert!(apart, "{a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn a_layer_that_has_no_room_starts_nowhere() {
        let (_, starts) = blur_atlas(&[[4096, 5000], [4096, 5000]]);
        assert_eq!(starts[..2], [Some([0, 0]), None]);
    }
}
