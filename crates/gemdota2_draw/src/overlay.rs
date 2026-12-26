//! Retained Panorama overlay publication consuming pure
//! `gemdota2_gpu_types::overlay` records with zero UI or `wgpu` dependency.
use crate::{
    ClipRegion, Delta, Gradient, GradientStop, OpacityMask, OverlayBlend, OverlayFrame,
    OverlayImage, OverlayPageId, OverlayShadow, Quad, QuadIndex, RadialClip, ResidencyKey,
};
use gemdota2_gpu_types::overlay::{
    BlendMode, OverlayClip, OverlayGradient, OverlayMask, OverlayQuad, OverlayRange,
    OverlaySummary, PaintRegion, PaintSource, ShadowMode,
};
use std::f32::consts::TAU;

/// Portable sRGB to linear conversion using `libm::powf`.
#[must_use]
pub fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        libm::powf((value + 0.055) / 1.055, 2.4)
    }
}

/// A resolved stock resource, bound texture or gradient. Coordinates
/// are normalized to the visible rectangle of a resident image.
#[derive(Debug, Clone, Copy)]
pub struct Region {
    pub image: OverlayImage,
    pub ycocg: bool,
    pub uv: [f32; 4],
}

impl From<OverlayImage> for Region {
    fn from(image: OverlayImage) -> Self {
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
    #[cfg_attr(feature = "fixture", serde(skip))]
    retained_quads: Vec<Quad>,
    #[cfg_attr(feature = "fixture", serde(skip))]
    published_length: u32,
    #[cfg_attr(feature = "fixture", serde(skip))]
    was_clamped: bool,
    clips: Vec<ClipRegion>,
    clips_changed: bool,
    gradients: Vec<Gradient>,
    gradients_changed: bool,
    pub length: u32,
    pub missing: Vec<QuadIndex>,
    /// Count of transformed or rounded ancestor clips active in this cut.
    pub complex_clips: u32,
    /// Count of active complex clips that overflowed `MAX_COMPLEX_CLIPS` and fell back to rectangular clipping.
    pub complex_clip_fallbacks: u32,
    masks: Vec<Mask>,
}

impl Publication {
    #[must_use]
    pub fn updated_quads(&self) -> usize {
        self.quads.len()
    }

    #[must_use]
    pub fn retained_quads(&self) -> &[Quad] {
        let len = (self.length as usize).min(self.retained_quads.len());
        &self.retained_quads[..len]
    }

    #[must_use]
    pub fn clips(&self) -> &[ClipRegion] {
        &self.clips
    }

    #[must_use]
    pub fn gradients(&self) -> &[Gradient] {
        &self.gradients
    }

    /// Snapshot the full retained overlay state for inclusion in a canonical `DrawFrame`.
    #[must_use]
    pub fn overlay_frame(
        &self,
        draw_list_digest: ResidencyKey,
        page_keys: Vec<ResidencyKey>,
    ) -> OverlayFrame {
        OverlayFrame {
            draw_list_digest,
            page_keys,
            quads: self.retained_quads().to_vec(),
            clips: self.clips.clone(),
            gradients: self.gradients.clone(),
            offscreen: crate::OffscreenPasses::default(),
        }
    }

    /// Deterministically clamp published quads so the resulting overlay draw runs fit
    /// within `max_runs`. Keeps `retained_quads` intact so incremental adapter updates
    /// never lose tail quads or emit invalid `TruncateQuads` gaps when the clamp window shifts.
    /// Returns `true` if any tail quads were truncated.
    pub fn clamp_to_max_runs(&mut self, max_runs: usize) -> bool {
        let full_len = self.retained_quads.len();
        let keep = quad_limit_for_max_runs(&self.retained_quads, max_runs).min(full_len);
        let clamped = keep < full_len;
        let prev_published = self.published_length as usize;
        if self.was_clamped && keep > prev_published {
            // The GPU held only `prev_published` quads on the prior frame while the
            // adapter emitted incremental deltas assuming `full_len` were resident.
            // Republish `0..keep` contiguously so every range & `TruncateQuads(keep)` is valid.
            self.quads.clear();
            self.quads.extend_from_slice(&self.retained_quads[..keep]);
            self.ranges.clear();
            if keep > 0 {
                self.ranges.push((QuadIndex::new(0), 0..keep));
            }
        } else if clamped {
            self.ranges.retain_mut(|(first, span)| {
                let start = first.get() as usize;
                if start >= keep {
                    return false;
                }
                let max_len = keep - start;
                if span.len() > max_len {
                    span.end = span.start + max_len;
                }
                span.start < span.end
            });
        }
        self.length = keep as u32;
        self.published_length = keep as u32;
        self.was_clamped = clamped;
        clamped
    }

    /// Populate this publication from pure `gemdota2_gpu_types::overlay` records.
    pub fn update<'a>(
        &mut self,
        summary: OverlaySummary<'_>,
        masks: impl Iterator<Item = OverlayMask<'a>>,
        ranges: impl Iterator<Item = OverlayRange<'a>>,
    ) {
        self.length = summary.length;
        self.complex_clips = summary.complex_clips;
        self.complex_clip_fallbacks = summary.complex_clip_fallbacks;
        self.missing.clear();
        self.missing
            .extend(summary.missing.iter().copied().map(QuadIndex::new));
        self.clips.clear();
        self.clips.extend(summary.clips.iter().map(|c| ClipRegion {
            parent: c.parent,
            corners: c.corners,
            axes: c.axes,
            radius: c.radii[0],
            radii: c.radii,
        }));
        self.clips_changed = summary.clips_changed;
        self.gradients.clear();
        self.gradients
            .extend(summary.gradients.iter().copied().map(convert_gradient));
        self.gradients_changed = summary.gradients_changed;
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
        let inv_side = 1.0 / summary.side.max(1) as f32;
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
        let target_len = summary.length as usize;
        if self.retained_quads.len() < target_len {
            self.retained_quads.resize(target_len, Quad::default());
        }
        for (first, span) in &self.ranges {
            let start = first.get() as usize;
            let items = &self.quads[span.clone()];
            let end = start.saturating_add(items.len());
            if self.retained_quads.len() < end {
                self.retained_quads.resize(end, Quad::default());
            }
            self.retained_quads[start..end].copy_from_slice(items);
        }
        self.retained_quads.truncate(target_len);
    }

    pub fn changes(&self) -> impl Iterator<Item = Delta<'_>> + Clone {
        self.clips_changed
            .then_some(Delta::Clips(&self.clips))
            .into_iter()
            .chain(
                self.gradients_changed
                    .then_some(Delta::Gradients(&self.gradients)),
            )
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

/// Return the longest prefix of `quads` that can be scheduled within `max_runs`
/// overlay draw batches (matching `gemdota2_render::overlay::Paint::schedule`).
#[must_use]
pub fn quad_limit_for_max_runs(quads: &[Quad], max_runs: usize) -> usize {
    const GROUP: usize = 8;
    if quads.is_empty() || max_runs == 0 {
        return 0;
    }
    let mut runs = 0usize;
    let mut current_group: Option<usize> = None;
    let mut current_mask: Option<usize> = None;
    let mut current_screen: Option<bool> = None;
    for (i, q) in quads.iter().enumerate() {
        let page = if q.gradient.is_some() {
            OverlayPageId::ATLAS
        } else {
            q.page.unwrap_or(OverlayPageId::ATLAS)
        };
        let group = (page != OverlayPageId::ATLAS).then_some(page.get() as usize / GROUP);
        let mask = q.opacity_mask.map(|m| m.page.get() as usize);
        let screen = !matches!(q.blend, OverlayBlend::Normal);
        let group_conflict = group.is_some() && current_group.is_some() && group != current_group;
        let mask_conflict = mask.is_some() && current_mask.is_some() && mask != current_mask;
        let blend_conflict = current_screen.is_some_and(|s| s != screen);
        if group_conflict || mask_conflict || blend_conflict {
            runs += 1;
            if runs >= max_runs {
                return i;
            }
            current_group = group;
            current_mask = mask;
            current_screen = Some(screen);
        } else {
            if group.is_some() {
                current_group = group;
            }
            if mask.is_some() {
                current_mask = mask;
            }
            current_screen.get_or_insert(screen);
        }
    }
    quads.len()
}

#[must_use]
pub fn convert_clip(c: OverlayClip) -> ClipRegion {
    ClipRegion {
        parent: c.parent,
        corners: c.corners,
        axes: c.axes,
        radius: c.radii[0],
        radii: c.radii,
    }
}

#[must_use]
pub fn convert_gradient(g: OverlayGradient) -> Gradient {
    let q16 = |v: i32| v as f32 / 65536.0;
    Gradient {
        radial: g.radial,
        points: g.points_q16.map(q16),
        radii: g.radii_q16.map(q16),
        stop_count: g.stop_count,
        stops: g.stops.map(|s| GradientStop {
            offset: q16(s.offset_q16),
            srgb: s.srgb.map(|c| f32::from(c) / 255.0),
        }),
    }
}

#[must_use]
pub fn convert_quad(q: OverlayQuad, inv_side: f32) -> Quad {
    let mut tint = q.srgb.map(|x| f32::from(x) / 255.);
    for c in &mut tint[..3] {
        *c = srgb_to_linear(*c);
    }
    let center = 0.5 * inv_side;
    let (page, layer, uv, ycocg, gradient, mask) = match q.source {
        PaintSource::Solid => (None, 0, [center; 4], false, None, true),
        PaintSource::Glyph { origin, size } => {
            if size[0] == 0 || size[1] == 0 {
                (None, 0, [1.5 * inv_side; 4], false, None, true)
            } else {
                let [x, y] = origin;
                let [w, h] = size;
                (
                    None,
                    0,
                    [x, y, x + w, y + h].map(|v| v as f32 * inv_side),
                    false,
                    None,
                    true,
                )
            }
        }
        PaintSource::Image(region) => (
            Some(OverlayPageId::new(region.page)),
            region.layer,
            region.uv_q16.map(|v| v as f32 / 65536.0),
            region.ycocg,
            None,
            false,
        ),
        PaintSource::Gradient(idx) => (None, 0, [0.0, 0.0, 1.0, 1.0], false, Some(idx), false),
    };
    let factor = |raw: i32| raw as f32 / 65536.0;
    let turn_rad = |turn: i32| (turn as f32 / 65536.0) * TAU;
    let opacity_mask = q.opacity_mask.map(|m| OpacityMask {
        page: OverlayPageId::new(m.region.page),
        layer: m.region.layer,
        uv: m.region.uv_q16.map(|v| v as f32 / 65536.0),
        ycocg: m.region.ycocg,
        strength: factor(m.strength_q16),
        modulate_rgba: m.modulate_rgba,
    });
    let radial_clip = q.radial_clip.map(|r| RadialClip {
        center: r.center_q16.map(factor),
        start: turn_rad(r.start_turn),
        sweep: turn_rad(r.sweep_turn),
    });
    let shadow_mode = match q.shadow_mode {
        ShadowMode::None => OverlayShadow::None,
        ShadowMode::OuterFill => OverlayShadow::OuterFill,
        ShadowMode::OuterHollow => OverlayShadow::OuterHollow,
        ShadowMode::Inset => OverlayShadow::Inset,
    };
    let blend = match q.blend {
        BlendMode::Normal => OverlayBlend::Normal,
        BlendMode::Screen => OverlayBlend::Screen,
        BlendMode::Overlay => OverlayBlend::Overlay,
    };
    Quad {
        page,
        filters: q.filters_q16.map(factor),
        hue: turn_rad(q.hue_turn),
        radius: q.radii[0],
        radii: q.radii,
        border: q.border,
        progress: None,
        radial_clip,
        shadow_blur: q.shadow_blur,
        shadow_mode,
        silhouette: q.silhouette,
        blend,
        gradient,
        opacity_mask,
        opacity_brush: q.opacity_brush,
        corners: q.corners,
        clip: q.clip,
        uv,
        layer,
        tint,
        mask,
        ycocg,
        clip_node: q.clip_node,
    }
}

impl From<gemdota2_gpu_types::glyph::GlyphQuad> for Quad {
    fn from(glyph: gemdota2_gpu_types::glyph::GlyphQuad) -> Self {
        let [w, h] = glyph.region.page().map(f32::from);
        let [x, y] = glyph.region.origin().map(|v| v as f32);
        let [dx, dy] = glyph.region.size().map(|v| v as f32);
        let [r, g, b, a] = glyph.srgb;
        Self {
            corners: glyph.corners,
            clip: glyph.clip,
            layer: glyph.region.layer(),
            uv: [x / w, y / h, (x + dx) / w, (y + dy) / h],
            tint: [
                srgb_to_linear(f32::from(r) / 255.0),
                srgb_to_linear(f32::from(g) / 255.0),
                srgb_to_linear(f32::from(b) / 255.0),
                f32::from(a) / 255.0,
            ],
            mask: true,
            ..Self::default()
        }
    }
}

impl<'a> From<gemdota2_gpu_types::glyph::MaskWrite<'a>> for Delta<'a> {
    fn from(write: gemdota2_gpu_types::glyph::MaskWrite<'a>) -> Self {
        Self::Atlas {
            layer: write.region.layer(),
            origin: write.region.origin(),
            size: write.region.size(),
            bytes: write.bytes,
        }
    }
}
