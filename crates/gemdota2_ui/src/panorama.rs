//! Retained adapter for Panorama draw protocol v1.
//! Produces device-independent `gemdota2_gpu_types::overlay` cuts with glyph
//! atlas packing and nested transformed/rounded ancestor clip tracking.
use crate::{
    DocumentId, Fonts, RasterKey,
    draw::{self, DrawList, Op, Source},
};
use gemdota2_gpu_types::overlay::{
    OverlayClip, OverlayMask, OverlayQuad, OverlayRange, OverlaySummary, PaintRegion, PaintSource,
};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

const _: () = assert!(draw::FORMAT_VERSION == 1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PanoramaError {
    #[error("panorama limit exceeded: {0}")]
    Limit(&'static str),
    #[error("invalid panorama state: {0}")]
    Invalid(&'static str),
}

struct MaskData {
    origin: [u32; 2],
    size: [u32; 2],
    bytes: Vec<u8>,
}

/// One complete baseline or incremental refresh ready for renderer ingestion.
#[derive(Default)]
pub struct OverlayCut {
    side: u32,
    ranges: Vec<(u32, Range<usize>)>,
    quads: Vec<OverlayQuad>,
    clips: Vec<OverlayClip>,
    clips_changed: bool,
    pub length: u32,
    pub missing: Vec<u32>,
    pub complex_clips: u32,
    masks: Vec<MaskData>,
}

impl OverlayCut {
    pub fn summary(&self) -> OverlaySummary<'_> {
        OverlaySummary {
            side: self.side,
            length: self.length,
            complex_clips: self.complex_clips,
            missing: &self.missing,
            clips: &self.clips,
            clips_changed: self.clips_changed,
        }
    }

    pub fn side(&self) -> u32 {
        self.side
    }

    pub fn updated_quads(&self) -> usize {
        self.quads.len()
    }

    pub fn clips(&self) -> &[OverlayClip] {
        &self.clips
    }

    pub fn clips_changed(&self) -> bool {
        self.clips_changed
    }

    pub fn masks(&self) -> impl Iterator<Item = OverlayMask<'_>> + Clone {
        self.masks.iter().map(|m| OverlayMask {
            origin: m.origin,
            size: m.size,
            bytes: &m.bytes,
        })
    }

    pub fn ranges(&self) -> impl Iterator<Item = OverlayRange<'_>> + Clone {
        self.ranges.iter().map(|(first, span)| OverlayRange {
            first: *first,
            items: &self.quads[span.clone()],
        })
    }
}

pub struct Panorama {
    document: DocumentId,
    fonts: Arc<Fonts>,
    side: u32,
    cursor: [u32; 2],
    bottom: u32,
    glyphs: BTreeMap<RasterKey, ([u32; 2], [u32; 2])>,
    quad_clips: Vec<u32>,
    prev_clips: Vec<OverlayClip>,
    clip_stack: Vec<u32>,
    baseline: bool,
}

impl Panorama {
    /// The glyph atlas is append-only until the host replaces this baseline.
    pub fn new(list: &DrawList, side: u32) -> Result<Self, PanoramaError> {
        if !(4..=16384).contains(&side) {
            return Err(PanoramaError::Limit("glyph atlas side"));
        }
        Ok(Self {
            document: list.document(),
            fonts: list.font_set().clone(),
            side,
            cursor: [2, 1],
            bottom: 1,
            glyphs: BTreeMap::new(),
            quad_clips: Vec::new(),
            prev_clips: Vec::new(),
            clip_stack: Vec::new(),
            baseline: true,
        })
    }

    /// Call once per publication, immediately after `draw_list` or `refresh`.
    pub fn prepare(
        &mut self,
        list: &DrawList,
        resolve: impl FnMut(&Source) -> Option<PaintRegion>,
    ) -> Result<OverlayCut, PanoramaError> {
        let mut cut = OverlayCut::default();
        self.refresh(&mut cut, list, resolve)?;
        Ok(cut)
    }

    /// Reuse allocations on subsequent presentations.
    pub fn refresh(
        &mut self,
        cut: &mut OverlayCut,
        list: &DrawList,
        mut resolve: impl FnMut(&Source) -> Option<PaintRegion>,
    ) -> Result<(), PanoramaError> {
        if self.document != list.document() || !Arc::ptr_eq(&self.fonts, list.font_set()) {
            return Err(PanoramaError::Invalid("new Panorama baseline required"));
        }
        cut.side = self.side;
        cut.length = list.quads().len() as u32;
        cut.complex_clips = 0;
        cut.quads.clear();
        cut.clips.clear();
        cut.missing.clear();
        cut.masks.clear();
        cut.ranges.clear();
        self.quad_clips.clear();
        self.quad_clips.resize(list.quads().len(), 0);
        self.clip_stack.clear();

        // Traverse the op stream once in flat paint order, tracking nested
        // transformed or rounded ancestor clips and validating text spans.
        let mut next = 0u32;
        let mut active_clip = 0u32;
        for op in list.ops() {
            match *op {
                Op::PushClip(i) => {
                    self.clip_stack.push(active_clip);
                    let clip = list
                        .clips()
                        .get(i as usize)
                        .ok_or(PanoramaError::Invalid("Panorama clip index"))?;
                    let [a, b, c, d] = clip.corners;
                    let complex = clip.radius > 0
                        || a[1] != b[1]
                        || b[0] != c[0]
                        || c[1] != d[1]
                        || d[0] != a[0];
                    if complex {
                        cut.complex_clips += 1;
                        if cut.clips.len() >= 256 {
                            return Err(PanoramaError::Limit("complex clip count"));
                        }
                        cut.clips.push(OverlayClip {
                            parent: active_clip,
                            corners: clip.corners,
                            axes: clip.axes,
                            radius: clip.radius,
                        });
                        active_clip = cut.clips.len() as u32;
                    }
                }
                Op::PopClip => {
                    active_clip = self
                        .clip_stack
                        .pop()
                        .ok_or(PanoramaError::Invalid("Panorama clip pop"))?;
                }
                Op::Quad(i) if i == next => {
                    self.quad_clips[i as usize] = active_clip;
                    next += 1;
                }
                Op::Text(i) => {
                    let r = &list
                        .text()
                        .get(i as usize)
                        .ok_or(PanoramaError::Invalid("Panorama text index"))?
                        .quads;
                    if r.start != next || r.end > cut.length {
                        return Err(PanoramaError::Invalid("Panorama text span"));
                    }
                    for slot in &mut self.quad_clips[r.start as usize..r.end as usize] {
                        *slot = active_clip;
                    }
                    next = r.end;
                }
                _ => return Err(PanoramaError::Invalid("Panorama paint order")),
            }
        }
        if next != cut.length || !self.clip_stack.is_empty() {
            return Err(PanoramaError::Invalid("Panorama quad count"));
        }

        cut.clips_changed = self.baseline && !cut.clips.is_empty() || cut.clips != self.prev_clips;
        if cut.clips_changed {
            self.prev_clips.clone_from(&cut.clips);
        }

        if self.baseline {
            cut.masks.push(MaskData {
                origin: [0, 0],
                size: [1, 1],
                bytes: vec![255],
            });
        }
        let full = 0..cut.length;
        let ranges = if self.baseline || cut.clips_changed {
            std::slice::from_ref(&full)
        } else {
            list.updates()
        };
        for span in ranges {
            let start = cut.quads.len();
            for i in span.clone() {
                let q = &list.quads()[i as usize];
                let mut srgb = q.tint;
                let source = match &q.source {
                    Source::Solid => PaintSource::Solid,
                    Source::Glyph { key, .. } => {
                        let (origin, size) = self.glyph(*key, cut)?;
                        PaintSource::Glyph { origin, size }
                    }
                    src => match resolve(src) {
                        Some(region) => PaintSource::Image(region),
                        None => {
                            cut.missing.push(i);
                            srgb[3] = 0;
                            PaintSource::Solid
                        }
                    },
                };
                cut.quads.push(OverlayQuad {
                    source,
                    corners: q.corners,
                    clip: q.clip,
                    srgb,
                    filters_q16: [q.brightness.raw(), q.saturation.raw(), q.contrast.raw()],
                    radius: q.radius,
                    progress_q16: q.progress.map(crate::Ratio::raw),
                    clip_node: self.quad_clips[i as usize],
                });
            }
            if !span.is_empty() {
                cut.ranges.push((span.start, start..cut.quads.len()));
            }
        }
        self.baseline = false;
        Ok(())
    }

    fn glyph(
        &mut self,
        key: RasterKey,
        cut: &mut OverlayCut,
    ) -> Result<([u32; 2], [u32; 2]), PanoramaError> {
        if let Some(&placed) = self.glyphs.get(&key) {
            return Ok(placed);
        }
        let mask = self
            .fonts
            .rasterize(key)
            .map_err(|_| PanoramaError::Invalid("glyph rasterization"))?;
        let [w, h] = mask.size;
        if w == 0 || h == 0 {
            let empty = ([1, 1], [0, 0]);
            self.glyphs.insert(key, empty);
            return Ok(empty);
        }
        if w > self.side - 2 || h > self.side - 2 {
            return Err(PanoramaError::Limit("glyph extent"));
        }
        if self.cursor[0] + w >= self.side {
            self.cursor = [1, self.bottom + 1];
        }
        let [x, y] = self.cursor;
        if y + h >= self.side {
            return Err(PanoramaError::Limit("glyph atlas full"));
        }
        self.bottom = self.bottom.max(y + h);
        self.cursor[0] += w + 1;
        cut.masks.push(MaskData {
            origin: [x, y],
            size: mask.size,
            bytes: mask.alpha,
        });
        let placed = ([x, y], mask.size);
        self.glyphs.insert(key, placed);
        Ok(placed)
    }
}
