//! Retained Panorama v1 draw vocabulary on the UI / renderer boundary.
//! Pure fixed-point records: no GPU, font, or UI crate dependency.

/// A resolved stock image, bound texture or gradient on a resident GPU page.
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
}

/// One retained UI quad in flat painter order.
/// Corners, clip, and radius use signed 1/64 physical pixels (`Q26.6`).
/// `filters_q16` is `[brightness, saturation, contrast]` and `progress_q16` is optional `0..=65536`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayQuad {
    pub source: PaintSource,
    pub corners: [[i32; 2]; 4],
    pub clip: [i32; 4],
    pub srgb: [u8; 4],
    pub filters_q16: [i32; 3],
    pub radius: i32,
    pub progress_q16: Option<i32>,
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
    pub radius: i32,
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
}
