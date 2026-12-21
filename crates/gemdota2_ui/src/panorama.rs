//! Retained adapter for Panorama draw protocol v1.
//! Produces device-independent `gemdota2_gpu_types::overlay` cuts with glyph
//! atlas packing, analytical CSS gradients, opacity masks, and nested ancestor clips.
use crate::{
    DocumentId, Fonts, ImageSource, RasterKey,
    draw::{self, DrawList, Op, Source},
    gradient::parse_gradient,
};
use gemdota2_gpu_types::overlay::{
    MAX_BLUR_CLIPS, MAX_BLUR_GRADIENTS, MAX_COMPLEX_CLIPS, OverlayClip, OverlayGradient,
    OverlayMask, OverlayOpacityMask, OverlayQuad, OverlayRange, OverlaySummary, PaintRegion,
    PaintSource,
};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

const _: () = assert!(draw::FORMAT_VERSION == 1);
const MAX_GRADIENTS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PanoramaError {
    #[error("panorama glyph atlas full")]
    GlyphAtlasFull,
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

/// Resolved per-panel blur layer ready for offscreen atlas rendering and separable Gaussian blur.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverlayBlurLayer {
    pub sigma_q6: [i32; 2],
    pub passes: u8,
    pub bounds_q6: [i32; 4],
    pub quads: Vec<OverlayQuad>,
    pub clips: Vec<OverlayClip>,
    pub gradients: Vec<OverlayGradient>,
}

/// One complete baseline or incremental refresh ready for renderer ingestion.
#[derive(Default)]
pub struct OverlayCut {
    side: u32,
    ranges: Vec<(u32, Range<usize>)>,
    quads: Vec<OverlayQuad>,
    clips: Vec<OverlayClip>,
    clips_changed: bool,
    gradients: Vec<OverlayGradient>,
    gradients_changed: bool,
    blur_layers: Vec<OverlayBlurLayer>,
    pub length: u32,
    pub missing: Vec<u32>,
    pub complex_clips: u32,
    /// Number of complex clips that exceeded `MAX_COMPLEX_CLIPS` and fell back to rectangular scissor clipping.
    pub complex_clip_fallbacks: u32,
    /// Number of blur layers that hit a resource limit during compilation and fell back to sharp rendering.
    pub blur_fallbacks: u32,
    masks: Vec<MaskData>,
}

impl OverlayCut {
    pub fn summary(&self) -> OverlaySummary<'_> {
        OverlaySummary {
            side: self.side,
            length: self.length,
            complex_clips: self.complex_clips,
            complex_clip_fallbacks: self.complex_clip_fallbacks,
            missing: &self.missing,
            clips: &self.clips,
            clips_changed: self.clips_changed,
            gradients: &self.gradients,
            gradients_changed: self.gradients_changed,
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

    pub fn gradients(&self) -> &[OverlayGradient] {
        &self.gradients
    }

    pub fn blur_layers(&self) -> &[OverlayBlurLayer] {
        &self.blur_layers
    }

    pub fn blur_fallbacks(&self) -> u32 {
        self.blur_fallbacks
    }

    pub fn complex_clip_fallbacks(&self) -> u32 {
        self.complex_clip_fallbacks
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

#[derive(Clone, Copy)]
struct PendingClip {
    complex_index: Option<usize>,
    materialized: Option<u32>,
}

fn resolve_active_clip(
    stack: &mut [PendingClip],
    base_clip: u32,
    clips_src: &[draw::Clip],
    cut: &mut OverlayCut,
) -> u32 {
    let mut active = base_clip;
    for entry in stack.iter_mut() {
        if let Some(id) = entry.materialized {
            active = id;
            continue;
        }
        if let Some(idx) = entry.complex_index {
            let clip = &clips_src[idx];
            let node = OverlayClip {
                parent: active,
                corners: clip.corners,
                axes: clip.axes,
                radii: clip.radii,
            };
            if let Some(pos) = cut.clips.iter().position(|c| *c == node) {
                let id = (pos + 1) as u32;
                entry.materialized = Some(id);
                active = id;
            } else if cut.clips.len() >= MAX_COMPLEX_CLIPS {
                cut.complex_clip_fallbacks = cut.complex_clip_fallbacks.saturating_add(1);
                entry.materialized = Some(active);
            } else {
                cut.clips.push(node);
                cut.complex_clips = cut.clips.len() as u32;
                let id = cut.clips.len() as u32;
                entry.materialized = Some(id);
                active = id;
            }
        } else {
            entry.materialized = Some(active);
        }
    }
    active
}

/// Shelf-packed R8 glyph atlas occupancy snapshot for one `Panorama` surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlyphAtlasStats {
    pub side: u32,
    pub used_rows: u32,
    pub glyph_count: usize,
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
    prev_gradients: Vec<OverlayGradient>,
    clip_stack: Vec<PendingClip>,
    fallback_layers: Vec<Option<Vec<OverlayQuad>>>,
    had_blur_fallback: bool,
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
            prev_gradients: Vec::new(),
            clip_stack: Vec::new(),
            fallback_layers: Vec::new(),
            had_blur_fallback: false,
            baseline: true,
        })
    }

    #[must_use]
    pub fn atlas_side(&self) -> u32 {
        self.side
    }

    #[must_use]
    pub fn glyph_atlas_stats(&self) -> GlyphAtlasStats {
        GlyphAtlasStats {
            side: self.side,
            used_rows: self.bottom,
            glyph_count: self.glyphs.len(),
        }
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
        self.begin_refresh(cut, list, &mut resolve)?;
        self.finish_refresh(cut, list, false, resolve)
    }

    /// Phase 1 of a refresh: validate main op/clip/gradient metadata and compile every
    /// per-panel blur layer so callers can budget and schedule `BlurPass` BEFORE resolving
    /// main-pass `LayerBlur` composite quads in [`Self::finish_refresh`].
    pub fn begin_refresh(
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
        cut.complex_clip_fallbacks = 0;
        cut.blur_fallbacks = 0;
        cut.quads.clear();
        cut.clips.clear();
        cut.gradients.clear();
        cut.blur_layers.clear();
        cut.missing.clear();
        cut.masks.clear();
        cut.ranges.clear();
        self.quad_clips.clear();
        self.quad_clips.resize(list.quads().len(), 0);
        self.clip_stack.clear();
        self.fallback_layers.clear();
        self.fallback_layers.resize(list.blur_layers().len(), None);

        // Traverse the op stream once in flat paint order, lazily materializing nested
        // transformed or rounded ancestor clips only when a quad/text op draws under them.
        // Past MAX_COMPLEX_CLIPS, fall back cleanly to rectangular scissor clipping instead
        // of aborting and blanking the frame.
        let mut next = 0u32;
        let mut active_clip = 0u32;
        let mut active_dirty = false;
        let clips_src = list.clips();
        for op in list.ops() {
            match *op {
                Op::PushClip(i) => {
                    let clip = clips_src
                        .get(i as usize)
                        .ok_or(PanoramaError::Invalid("Panorama clip index"))?;
                    let complex_index = draw::is_complex_clip(clip).then_some(i as usize);
                    self.clip_stack.push(PendingClip {
                        complex_index,
                        materialized: None,
                    });
                    if complex_index.is_some() {
                        active_dirty = true;
                    }
                }
                Op::PopClip => {
                    let popped = self
                        .clip_stack
                        .pop()
                        .ok_or(PanoramaError::Invalid("Panorama clip pop"))?;
                    if popped.complex_index.is_some() {
                        active_dirty = true;
                    }
                }
                Op::Quad(i) if i == next => {
                    if active_dirty {
                        active_clip = resolve_active_clip(&mut self.clip_stack, 0, clips_src, cut);
                        active_dirty = false;
                    }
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
                    if r.start < r.end {
                        if active_dirty {
                            active_clip =
                                resolve_active_clip(&mut self.clip_stack, 0, clips_src, cut);
                            active_dirty = false;
                        }
                        for slot in &mut self.quad_clips[r.start as usize..r.end as usize] {
                            *slot = active_clip;
                        }
                    }
                    next = r.end;
                }
                _ => return Err(PanoramaError::Invalid("Panorama paint order")),
            }
        }
        if next != cut.length || !self.clip_stack.is_empty() {
            return Err(PanoramaError::Invalid("Panorama quad count"));
        }

        // Collect & deduplicate all active CSS gradients (background, border-brush, opacity-brush),
        // and locate each blur layer's composite host quad for sharp fallback.
        let mut blur_hosts: Vec<Option<usize>> = vec![None; list.blur_layers().len()];
        for (i, q) in list.quads().iter().enumerate() {
            if let Source::Offscreen(draw::OffscreenSource::LayerBlur { layer }) = q.source
                && let Some(slot) = blur_hosts.get_mut(usize::from(layer))
            {
                *slot = Some(i);
            }
            if let Source::Gradient(expr) = &q.source
                && let Some(grad) = q.gradient.or_else(|| parse_gradient(expr))
            {
                intern_gradient(&mut cut.gradients, grad)?;
            }
            if let Some(brush) = q.opacity_brush {
                intern_gradient(&mut cut.gradients, brush)?;
            }
        }

        if self.baseline {
            cut.masks.push(MaskData {
                origin: [0, 0],
                size: [1, 1],
                bytes: vec![255],
            });
        }

        // Compile every per-panel blur layer using the shared glyph atlas and resolver.
        // If a blur layer hits a resource limit, compile its subtree for sharp main-pass
        // fallback instead of dropping it to an empty layer.
        for (idx, layer) in list.blur_layers().iter().enumerate() {
            let compiled = match self.compile_blur_layer(layer, cut, &mut resolve) {
                Ok(compiled) => compiled,
                Err(PanoramaError::Limit(_)) => {
                    cut.blur_fallbacks = cut.blur_fallbacks.saturating_add(1);
                    if let Some(host_idx) = blur_hosts[idx] {
                        let host = &list.quads()[host_idx];
                        let host_clip_node = self.quad_clips[host_idx];
                        let sharp = self.compile_sharp_fallback_layer(
                            layer,
                            host,
                            host_clip_node,
                            cut,
                            &mut resolve,
                        )?;
                        self.fallback_layers[idx] = Some(sharp);
                    }
                    OverlayBlurLayer::default()
                }
                Err(other) => return Err(other),
            };
            cut.blur_layers.push(compiled);
        }

        cut.clips_changed = self.baseline && !cut.clips.is_empty() || cut.clips != self.prev_clips;
        if cut.clips_changed {
            self.prev_clips.clone_from(&cut.clips);
        }
        cut.gradients_changed =
            self.baseline && !cut.gradients.is_empty() || cut.gradients != self.prev_gradients;
        if cut.gradients_changed {
            self.prev_gradients.clone_from(&cut.gradients);
        }
        Ok(())
    }

    /// Phase 2 of a refresh: compile main-pass quads after `BlurPass` budgeting has decided
    /// which blur layers are actually scheduled for rendering.
    pub fn finish_refresh(
        &mut self,
        cut: &mut OverlayCut,
        list: &DrawList,
        force_full: bool,
        mut resolve: impl FnMut(&Source) -> Option<PaintRegion>,
    ) -> Result<(), PanoramaError> {
        // Pack primary document glyphs before any composited underlay document (e.g., world-space
        // overhead badges) so primary HUD glyph atlas coordinates stay invariant across
        // camera/terrain/invalidation history.
        let primary_doc = list.document();
        for q in list.quads() {
            if q.panel.document == primary_doc
                && let Source::Glyph { key, .. } = &q.source
            {
                let _ = self.glyph_into(*key, &mut cut.masks)?;
            }
        }
        let has_fallback = self.fallback_layers.iter().any(Option::is_some);
        if has_fallback {
            cut.quads.clear();
            cut.ranges.clear();
            cut.missing.clear();
            for (i, q) in list.quads().iter().enumerate() {
                if let Source::Offscreen(draw::OffscreenSource::LayerBlur { layer }) = q.source
                    && let Some(sharp) = self
                        .fallback_layers
                        .get(usize::from(layer))
                        .and_then(Option::as_ref)
                {
                    cut.quads.extend_from_slice(sharp);
                    continue;
                }
                let clip_node = self.quad_clips[i];
                let mut missing_flag = false;
                let quad = self.compile_quad(
                    q,
                    clip_node,
                    &mut cut.gradients,
                    &mut cut.masks,
                    &mut resolve,
                    &mut missing_flag,
                )?;
                if missing_flag {
                    cut.missing.push(cut.quads.len() as u32);
                }
                cut.quads.push(quad);
            }
            cut.length = cut.quads.len() as u32;
            if !cut.quads.is_empty() {
                cut.ranges.push((0, 0..cut.quads.len()));
            }
            self.had_blur_fallback = true;
            self.baseline = false;
            return Ok(());
        }

        let full = 0..cut.length;
        let ranges = if self.baseline
            || self.had_blur_fallback
            || cut.clips_changed
            || cut.gradients_changed
            || force_full
        {
            std::slice::from_ref(&full)
        } else {
            list.updates()
        };
        for span in ranges {
            let start = cut.quads.len();
            for i in span.clone() {
                let q = &list.quads()[i as usize];
                let clip_node = self.quad_clips[i as usize];
                let mut missing_flag = false;
                let quad = self.compile_quad(
                    q,
                    clip_node,
                    &mut cut.gradients,
                    &mut cut.masks,
                    &mut resolve,
                    &mut missing_flag,
                )?;
                if missing_flag {
                    cut.missing.push(i);
                }
                cut.quads.push(quad);
            }
            if !span.is_empty() {
                cut.ranges.push((span.start, start..cut.quads.len()));
            }
        }
        self.had_blur_fallback = false;
        self.baseline = false;
        Ok(())
    }

    fn compile_sharp_fallback_layer(
        &mut self,
        layer: &draw::BlurLayer,
        host: &draw::Quad,
        host_clip_node: u32,
        cut: &mut OverlayCut,
        resolve: &mut impl FnMut(&Source) -> Option<PaintRegion>,
    ) -> Result<Vec<OverlayQuad>, PanoramaError> {
        let len = layer.quads.len();
        let mut quad_clips = vec![host_clip_node; len];
        let mut clip_stack: Vec<PendingClip> = Vec::new();
        let mut next = 0u32;
        let mut active_clip = host_clip_node;
        let mut active_dirty = false;
        for op in &layer.ops {
            match *op {
                Op::PushClip(i) => {
                    let clip = layer
                        .clips
                        .get(i as usize)
                        .ok_or(PanoramaError::Invalid("blur fallback clip index"))?;
                    let complex_index = draw::is_complex_clip(clip).then_some(i as usize);
                    clip_stack.push(PendingClip {
                        complex_index,
                        materialized: None,
                    });
                    if complex_index.is_some() {
                        active_dirty = true;
                    }
                }
                Op::PopClip => {
                    let popped = clip_stack
                        .pop()
                        .ok_or(PanoramaError::Invalid("blur fallback clip pop"))?;
                    if popped.complex_index.is_some() {
                        active_dirty = true;
                    }
                }
                Op::Quad(i) if i == next => {
                    if active_dirty {
                        active_clip =
                            resolve_active_clip(&mut clip_stack, host_clip_node, &layer.clips, cut);
                        active_dirty = false;
                    }
                    quad_clips[i as usize] = active_clip;
                    next += 1;
                }
                Op::Text(i) => {
                    let r = &layer
                        .text
                        .get(i as usize)
                        .ok_or(PanoramaError::Invalid("blur fallback text index"))?
                        .quads;
                    if r.start != next || r.end as usize > len {
                        return Err(PanoramaError::Invalid("blur fallback text span"));
                    }
                    if r.start < r.end {
                        if active_dirty {
                            active_clip = resolve_active_clip(
                                &mut clip_stack,
                                host_clip_node,
                                &layer.clips,
                                cut,
                            );
                            active_dirty = false;
                        }
                        for slot in &mut quad_clips[r.start as usize..r.end as usize] {
                            *slot = active_clip;
                        }
                    }
                    next = r.end;
                }
                _ => return Err(PanoramaError::Invalid("blur fallback paint order")),
            }
        }
        if next as usize != len || !clip_stack.is_empty() {
            return Err(PanoramaError::Invalid("blur fallback quad count"));
        }
        let mut host_mask_missing = false;
        let host_opacity_mask = match &host.opacity_mask {
            Some((path, uv, strength)) => {
                let mask_src = Source::Image(ImageSource::Stock(path.clone()));
                match resolve(&mask_src) {
                    Some(region) => Some(OverlayOpacityMask {
                        region: region.sub_uv(*uv),
                        strength_q16: strength.raw(),
                    }),
                    None => {
                        host_mask_missing = true;
                        None
                    }
                }
            }
            None => None,
        };
        if host_mask_missing {
            cut.missing.push(u32::MAX);
        }
        let mut out = Vec::with_capacity(len);
        for (i, q) in layer.quads.iter().enumerate() {
            let mut missing_flag = false;
            let compiled = match self.compile_quad(
                q,
                quad_clips[i],
                &mut cut.gradients,
                &mut cut.masks,
                resolve,
                &mut missing_flag,
            ) {
                Ok(mut quad) => {
                    if host_mask_missing {
                        quad.srgb[3] = 0;
                    }
                    quad.srgb[3] =
                        ((u16::from(quad.srgb[3]) * u16::from(host.tint[3]) + 127) / 255) as u8;
                    quad.clip = [
                        quad.clip[0].max(host.clip[0]),
                        quad.clip[1].max(host.clip[1]),
                        quad.clip[2].min(host.clip[2]),
                        quad.clip[3].min(host.clip[3]),
                    ];
                    if quad.opacity_mask.is_none() {
                        quad.opacity_mask = host_opacity_mask;
                    }
                    Some(quad)
                }
                Err(PanoramaError::Limit(_)) => {
                    // If an individual quad (e.g. an unrasterizable glyph) still hits a limit,
                    // omit only that quad so the rest of the subtree still renders sharply.
                    None
                }
                Err(other) => return Err(other),
            };
            if missing_flag {
                cut.missing.push(i as u32);
            }
            if let Some(quad) = compiled {
                out.push(quad);
            }
        }
        Ok(out)
    }

    fn compile_blur_layer(
        &mut self,
        layer: &draw::BlurLayer,
        cut: &mut OverlayCut,
        resolve: &mut impl FnMut(&Source) -> Option<PaintRegion>,
    ) -> Result<OverlayBlurLayer, PanoramaError> {
        let len = layer.quads.len();
        let mut quad_clips = vec![0u32; len];
        let mut clips = Vec::new();
        let mut clip_stack = Vec::new();
        let mut next = 0u32;
        let mut active_clip = 0u32;
        for op in &layer.ops {
            match *op {
                Op::PushClip(i) => {
                    clip_stack.push(active_clip);
                    let clip = layer
                        .clips
                        .get(i as usize)
                        .ok_or(PanoramaError::Invalid("blur layer clip index"))?;
                    if draw::is_complex_clip(clip) {
                        if clips.len() >= MAX_BLUR_CLIPS {
                            return Err(PanoramaError::Limit("blur layer clip count"));
                        }
                        clips.push(OverlayClip {
                            parent: active_clip,
                            corners: clip.corners,
                            axes: clip.axes,
                            radii: clip.radii,
                        });
                        active_clip = clips.len() as u32;
                    }
                }
                Op::PopClip => {
                    active_clip = clip_stack
                        .pop()
                        .ok_or(PanoramaError::Invalid("blur layer clip pop"))?;
                }
                Op::Quad(i) if i == next => {
                    quad_clips[i as usize] = active_clip;
                    next += 1;
                }
                Op::Text(i) => {
                    let r = &layer
                        .text
                        .get(i as usize)
                        .ok_or(PanoramaError::Invalid("blur layer text index"))?
                        .quads;
                    if r.start != next || r.end as usize > len {
                        return Err(PanoramaError::Invalid("blur layer text span"));
                    }
                    for slot in &mut quad_clips[r.start as usize..r.end as usize] {
                        *slot = active_clip;
                    }
                    next = r.end;
                }
                _ => return Err(PanoramaError::Invalid("blur layer paint order")),
            }
        }
        if next as usize != len || !clip_stack.is_empty() {
            return Err(PanoramaError::Invalid("blur layer quad count"));
        }
        let mut gradients = Vec::new();
        let mut quads = Vec::with_capacity(len);
        for (i, q) in layer.quads.iter().enumerate() {
            let mut missing_flag = false;
            let quad = self.compile_quad(
                q,
                quad_clips[i],
                &mut gradients,
                &mut cut.masks,
                resolve,
                &mut missing_flag,
            )?;
            if missing_flag {
                cut.missing.push(i as u32);
            }
            if gradients.len() > MAX_BLUR_GRADIENTS {
                return Err(PanoramaError::Limit("blur layer gradient count"));
            }
            quads.push(quad);
        }
        Ok(OverlayBlurLayer {
            sigma_q6: layer.sigma_q6,
            passes: layer.passes,
            bounds_q6: layer.bounds_q6,
            quads,
            clips,
            gradients,
        })
    }

    fn compile_quad(
        &mut self,
        q: &draw::Quad,
        clip_node: u32,
        gradients: &mut Vec<OverlayGradient>,
        masks: &mut Vec<MaskData>,
        resolve: &mut impl FnMut(&Source) -> Option<PaintRegion>,
        missing: &mut bool,
    ) -> Result<OverlayQuad, PanoramaError> {
        let mut srgb = q.tint;
        let source = match &q.source {
            Source::Solid => PaintSource::Solid,
            Source::Glyph { key, .. } => {
                let (origin, size) = self.glyph_into(*key, masks)?;
                PaintSource::Glyph { origin, size }
            }
            Source::Gradient(expr) => {
                if let Some(grad) = q.gradient.or_else(|| parse_gradient(expr)) {
                    let idx = intern_gradient(gradients, grad)?;
                    PaintSource::Gradient(idx)
                } else if let Some(region) = resolve(&q.source) {
                    PaintSource::Image(region.sub_uv(q.uv_q16))
                } else {
                    *missing = true;
                    srgb[3] = 0;
                    PaintSource::Solid
                }
            }
            Source::Offscreen(_) => match resolve(&q.source) {
                Some(region) => PaintSource::Image(region.sub_uv(q.uv_q16)),
                None => {
                    srgb[3] = 0;
                    PaintSource::Solid
                }
            },
            src => match resolve(src) {
                Some(region) => PaintSource::Image(region.sub_uv(q.uv_q16)),
                None => {
                    *missing = true;
                    srgb[3] = 0;
                    PaintSource::Solid
                }
            },
        };
        let opacity_mask = match &q.opacity_mask {
            Some((path, uv, strength)) => {
                let mask_src = Source::Image(ImageSource::Stock(path.clone()));
                match resolve(&mask_src) {
                    Some(region) => Some(OverlayOpacityMask {
                        region: region.sub_uv(*uv),
                        strength_q16: strength.raw(),
                    }),
                    None => {
                        *missing = true;
                        srgb[3] = 0;
                        None
                    }
                }
            }
            None => None,
        };
        let opacity_brush = match q.opacity_brush {
            Some(brush) => intern_gradient(gradients, brush)? + 1,
            None => 0,
        };
        Ok(OverlayQuad {
            source,
            corners: q.corners,
            clip: q.clip,
            srgb,
            filters_q16: [q.brightness.raw(), q.saturation.raw(), q.contrast.raw()],
            hue_turn: q.hue_turn,
            radii: q.radii,
            border: q.border,
            radial_clip: q.radial_clip,
            shadow_blur: q.shadow_blur,
            shadow_mode: q.shadow_mode,
            silhouette: q.silhouette,
            blend: q.blend,
            opacity_mask,
            opacity_brush,
            clip_node,
        })
    }

    fn glyph_into(
        &mut self,
        key: RasterKey,
        masks: &mut Vec<MaskData>,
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
            return Err(PanoramaError::GlyphAtlasFull);
        }
        self.bottom = self.bottom.max(y + h);
        self.cursor[0] += w + 1;
        masks.push(MaskData {
            origin: [x, y],
            size: mask.size,
            bytes: mask.alpha,
        });
        let placed = ([x, y], mask.size);
        self.glyphs.insert(key, placed);
        Ok(placed)
    }
}

fn intern_gradient(
    table: &mut Vec<OverlayGradient>,
    grad: OverlayGradient,
) -> Result<u32, PanoramaError> {
    if let Some(pos) = table.iter().position(|g| *g == grad) {
        return Ok(pos as u32);
    }
    if table.len() >= MAX_GRADIENTS {
        return Err(PanoramaError::Limit("overlay gradient count"));
    }
    let idx = table.len() as u32;
    table.push(grad);
    Ok(idx)
}
