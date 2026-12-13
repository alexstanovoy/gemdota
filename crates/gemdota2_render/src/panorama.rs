//! Renderer-side retained Panorama publication consuming pure
//! `gemdota2_gpu_types::overlay` records with zero UI crate dependency.
use crate::{ClipRegion, Delta, Image, PageId, Quad, QuadIndex, material::linear};
use gemdota2_gpu_types::overlay::{
    OverlayClip, OverlayMask, OverlayQuad, OverlayRange, PaintRegion, PaintSource,
};

/// A resolved stock resource, bound texture or gradient. Coordinates
/// are normalized to the visible rectangle of a resident image.
#[derive(Debug, Clone, Copy)]
pub struct Region {
    pub image: Image,
    pub ycocg: bool,
    pub uv: [f32; 4],
}

impl From<Image> for Region {
    fn from(image: Image) -> Self {
        Self {
            image,
            ycocg: false,
            uv: [0., 0., 1., 1.],
        }
    }
}

impl Region {
    /// Convert into the integer boundary vocabulary shared with `gemdota2_ui`.
    #[must_use]
    pub fn to_paint_region(self) -> PaintRegion {
        PaintRegion {
            page: self.image.page.get(),
            layer: self.image.layer,
            ycocg: self.ycocg,
            uv_q16: self
                .uv
                .map(|v| (v.clamp(0.0, 1.0) * 65536.0).round() as u32),
        }
    }
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
struct Mask {
    origin: [u32; 2],
    size: [u32; 2],
    bytes: Vec<u8>,
}

/// One complete baseline or incremental refresh. Missing resources keep a
/// transparent slot so subsequent patches retain the UI's exact indices.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Default)]
pub struct Publication {
    ranges: Vec<(QuadIndex, std::ops::Range<usize>)>,
    quads: Vec<Quad>,
    clips: Vec<ClipRegion>,
    clips_changed: bool,
    pub length: u32,
    pub missing: Vec<QuadIndex>,
    /// Count of transformed or rounded ancestor clips active in this cut.
    pub complex_clips: u32,
    masks: Vec<Mask>,
}

impl Publication {
    pub fn updated_quads(&self) -> usize {
        self.quads.len()
    }

    pub fn clips(&self) -> &[ClipRegion] {
        &self.clips
    }

    /// Populate this publication from pure `gemdota2_gpu_types::overlay` records.
    pub fn update<'a>(
        &mut self,
        side: u32,
        length: u32,
        complex_clips: u32,
        missing: &[u32],
        clips: &[OverlayClip],
        clips_changed: bool,
        masks: impl Iterator<Item = OverlayMask<'a>>,
        ranges: impl Iterator<Item = OverlayRange<'a>>,
    ) {
        self.length = length;
        self.complex_clips = complex_clips;
        self.missing.clear();
        self.missing.extend(missing.iter().copied().map(QuadIndex::new));
        self.clips.clear();
        self.clips.extend(clips.iter().map(|c| ClipRegion {
            parent: c.parent,
            corners: c.corners,
            axes: c.axes,
            radius: c.radius,
        }));
        self.clips_changed = clips_changed;
        self.masks.clear();
        for m in masks {
            self.masks.push(Mask {
                origin: m.origin,
                size: m.size,
                bytes: m.bytes.to_vec(),
            });
        }
        self.quads.clear();
        self.ranges.clear();
        let inv_side = 1.0 / side.max(1) as f32;
        for range in ranges {
            let start = self.quads.len();
            for q in range.items {
                self.quads.push(convert_quad(*q, inv_side));
            }
            if !range.items.is_empty() {
                self.ranges
                    .push((QuadIndex::new(range.first), start..self.quads.len()));
            }
        }
    }

    pub fn changes(&self) -> impl Iterator<Item = Delta<'_>> + Clone {
        self.clips_changed
            .then_some(Delta::Clips(&self.clips))
            .into_iter()
            .chain(self.masks.iter().map(|m| Delta::Atlas {
                layer: 0,
                origin: m.origin,
                size: m.size,
                bytes: &m.bytes,
            }))
            .chain(self.ranges.iter().map(|(first, span)| Delta::Quads {
                first: *first,
                items: &self.quads[span.clone()],
            }))
            .chain(std::iter::once(Delta::TruncateQuads(self.length)))
    }
}

fn convert_quad(q: OverlayQuad, inv_side: f32) -> Quad {
    let mut tint = q.srgb.map(|x| f32::from(x) / 255.);
    for c in &mut tint[..3] {
        *c = linear(*c);
    }
    let center = 0.5 * inv_side;
    let (page, layer, uv, ycocg) = match q.source {
        PaintSource::Solid => (None, 0, [center; 4], false),
        PaintSource::Glyph { origin, size } => {
            if size[0] == 0 || size[1] == 0 {
                (None, 0, [1.5 * inv_side; 4], false)
            } else {
                let [x, y] = origin;
                let [w, h] = size;
                (
                    None,
                    0,
                    [x, y, x + w, y + h].map(|v| v as f32 * inv_side),
                    false,
                )
            }
        }
        PaintSource::Image(region) => (
            Some(PageId::new(region.page)),
            region.layer,
            region.uv_q16.map(|v| v as f32 / 65536.0),
            region.ycocg,
        ),
    };
    let factor = |raw: i32| raw as f32 / 65536.0;
    Quad {
        page,
        filters: q.filters_q16.map(factor),
        radius: q.radius,
        progress: q.progress_q16.map(factor),
        corners: q.corners,
        clip: q.clip,
        uv,
        layer,
        tint,
        mask: page.is_none(),
        ycocg,
        clip_node: q.clip_node,
    }
}
