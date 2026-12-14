//! Mode-blind Panorama HUD stage, retained `UiSurface`, and canonical `DrawList` hashing.
use crate::{ClientError, hydrate::panorama_image_path};
use gemdota2_assets::{Link, Texture};
use gemdota2_draw::{
    BLUR_ATLAS_SIZE, BLUR_GUTTER, BLUR_MAX_CELL_SIDE, BlurPass, BlurRegion, MAX_BLUR_CLIPS,
    MAX_BLUR_GRADIENTS, MAX_BLUR_QUADS, MAX_BLUR_REGIONS, MAX_OVERLAY_DRAWS, OverlayFrame,
    OverlayPageId, ResidencyKey, blur_atlas_cell,
    overlay::{Publication, convert_clip, convert_gradient, convert_quad},
};
use gemdota2_engine::api::{ClientApp, MatchHud, MatchSnapshot, OverlayCut, PaintRegion, Panorama};
use gemdota2_feed::Session;
use gemdota2_gpu_types::overlay::{BlendMode, OverlayGradient, ShadowMode};
use gemdota2_ui::{
    ImageSource, Ui, Viewport,
    draw::{DrawList, OffscreenSource, Op, Source},
};
use std::collections::BTreeMap;

pub const GLYPH_ATLAS_SIDE: u32 = 512;
pub const DEFAULT_OVERLAY_CAPACITY: u32 = 4096;

/// Which reserved dynamic offscreen slots (`1..5`) have valid GPU content this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OffscreenAvailability {
    pub blur: bool,
    pub scene_panel: bool,
    pub particle_scene: bool,
}

/// Active offscreen Panorama effects discovered while refreshing a UI `DrawList`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetectedOffscreen {
    pub blur: Option<BlurPass>,
    pub scene_panel_aspect: Option<f32>,
    pub particle_scene: Option<(Option<String>, f32)>,
}

/// Retained Panorama document -> `gemdota2_draw::overlay::Publication` converter
/// shared across HUD and Menu/Selection screens.
pub struct UiSurface {
    list: DrawList,
    adapter: Panorama,
    raw: OverlayCut,
    pub publication: Publication,
    pub paths: Vec<String>,
    pub texture_links: Vec<Link<Texture>>,
    pub texture_regions: Vec<Option<PaintRegion>>,
    pub regions: BTreeMap<String, PaintRegion>,
    pub clamped_frames: u64,
    prev_offscreen_active: [bool; 3],
    prev_blur_uvs: Vec<Option<[u32; 4]>>,
}

impl UiSurface {
    pub fn new(
        ui: &Ui,
        paths: Vec<String>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<Self, String> {
        let list = ui.draw_list();
        let adapter = Panorama::new(&list, GLYPH_ATLAS_SIDE).map_err(|e| e.to_string())?;
        Ok(Self {
            list,
            adapter,
            raw: OverlayCut::default(),
            publication: Publication::default(),
            paths,
            texture_links: Vec::new(),
            texture_regions: Vec::new(),
            regions,
            clamped_frames: 0,
            prev_offscreen_active: [false; 3],
            prev_blur_uvs: Vec::new(),
        })
    }

    pub fn invalidate(&mut self, ui: &Ui) -> Result<(), String> {
        self.list = ui.draw_list();
        self.adapter = Panorama::new(&self.list, GLYPH_ATLAS_SIDE).map_err(|e| e.to_string())?;
        self.publication = Publication::default();
        Ok(())
    }

    pub fn refresh_with_offscreen(
        &mut self,
        ui: &Ui,
        available: OffscreenAvailability,
    ) -> Result<DetectedOffscreen, String> {
        self.list.refresh(ui);
        let packed_blur = if available.blur {
            pack_blur_layers(self.list.blur_layers())
        } else {
            Vec::new()
        };
        let (scene_panel_aspect, particle_scene) = scan_scene_panels(&self.list);
        let scene_active = scene_panel_aspect.is_some() && available.scene_panel;
        let particle_active = particle_scene.is_some() && available.particle_scene;

        let paths = &self.paths;
        let texture_regions = &self.texture_regions;
        let regions = &self.regions;
        let resolve_base = |source: &Source| -> Option<PaintRegion> {
            match source {
                Source::Gradient(expr) => regions.get(expr.as_ref()).copied(),
                Source::Image(ImageSource::Texture(id)) => {
                    let index = (id.get() as usize).saturating_sub(1);
                    texture_regions
                        .get(index)
                        .copied()
                        .flatten()
                        .or_else(|| paths.get(index).and_then(|p| regions.get(p).copied()))
                }
                Source::Image(ImageSource::Stock(path)) => regions
                    .get(path.as_ref())
                    .or_else(|| regions.get(&panorama_image_path(path)))
                    .copied(),
                Source::Offscreen(OffscreenSource::ScenePanel { .. }) => scene_active.then_some(
                    PaintRegion::full(OverlayPageId::SCENE_PORTRAIT.get(), 0, false),
                ),
                Source::Offscreen(OffscreenSource::ParticleScene { .. }) => particle_active
                    .then_some(PaintRegion::full(
                        OverlayPageId::SCENE_PARTICLE.get(),
                        0,
                        false,
                    )),
                _ => None,
            }
        };

        // Phase 1: compile blur-layer quads/clips/gradients BEFORE resolving main LayerBlur quads.
        self.adapter
            .begin_refresh(&mut self.raw, &self.list, resolve_base)
            .map_err(|e| e.to_string())?;

        let (blur, resolved_blur) = if available.blur {
            build_blur_pass(self.raw.blur_layers(), &packed_blur, self.raw.side())
        } else {
            (None, Vec::new())
        };
        let blur_uvs: Vec<Option<[u32; 4]>> = resolved_blur
            .iter()
            .map(|slot| slot.map(|r| r.uv_q16))
            .collect();
        let active = [blur.is_some(), scene_active, particle_active];
        let force_full = active != self.prev_offscreen_active || blur_uvs != self.prev_blur_uvs;
        if force_full {
            self.prev_offscreen_active = active;
            self.prev_blur_uvs = blur_uvs;
        }

        // Phase 2: resolve main quads, mapping LayerBlur ONLY for layers actually scheduled in BlurPass.
        self.adapter
            .finish_refresh(
                &mut self.raw,
                &self.list,
                force_full,
                |source| match source {
                    Source::Offscreen(OffscreenSource::LayerBlur { layer }) => {
                        if !active[0] {
                            return None;
                        }
                        resolved_blur.get(usize::from(*layer)).copied().flatten()
                    }
                    other => resolve_base(other),
                },
            )
            .map_err(|e| e.to_string())?;
        self.publication
            .update(self.raw.summary(), self.raw.masks(), self.raw.ranges());
        if self.publication.clamp_to_max_runs(MAX_OVERLAY_DRAWS) {
            self.clamped_frames = self.clamped_frames.saturating_add(1);
        }
        Ok(DetectedOffscreen {
            blur,
            scene_panel_aspect,
            particle_scene,
        })
    }

    #[must_use]
    pub fn draw_list(&self) -> &DrawList {
        &self.list
    }

    #[must_use]
    pub fn overlay_frame(&self, page_keys: &[ResidencyKey]) -> OverlayFrame {
        self.publication.overlay_frame(
            hash_draw_list(&self.list, &self.texture_links, &self.paths),
            page_keys.to_vec(),
        )
    }
}

/// Mode-blind Match HUD stage.
#[derive(Default)]
pub struct HudStage {
    pub(crate) hud: Option<(MatchHud, UiSurface)>,
}

impl HudStage {
    #[must_use]
    pub fn is_mounted(&self) -> bool {
        self.hud.is_some()
    }

    #[must_use]
    pub fn ui(&self) -> Option<&Ui> {
        self.hud.as_ref().map(|(h, _)| h.ui())
    }

    #[must_use]
    pub fn scores_open(&self) -> bool {
        self.hud.as_ref().is_some_and(|(h, _)| h.scores_open())
    }

    pub fn show_scores(&mut self, show: bool) {
        if let Some((hud, _)) = &mut self.hud {
            hud.show_scores(show);
        }
    }

    pub fn set_minimap_frustum(&mut self, frustum: Option<[[gemdota2_ui::Ratio; 2]; 4]>) {
        if let Some((hud, _)) = &mut self.hud {
            hud.set_minimap_frustum(frustum);
        }
    }

    pub fn match_hud_mut(&mut self) -> Option<&mut MatchHud> {
        self.hud.as_mut().map(|(h, _)| h)
    }

    #[must_use]
    pub fn match_hud(&self) -> Option<&MatchHud> {
        self.hud.as_ref().map(|(h, _)| h)
    }

    pub fn resize(&mut self, viewport: Viewport) {
        if let Some((hud, _)) = &mut self.hud {
            hud.resize(viewport);
        }
    }

    pub fn clear(&mut self) {
        self.hud = None;
    }

    pub fn mount(
        &mut self,
        hud: MatchHud,
        image_paths: Vec<String>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let surface = UiSurface::new(hud.ui(), image_paths, regions).map_err(ClientError::Ui)?;
        self.hud = Some((hud, surface));
        Ok(())
    }

    pub fn set_regions(
        &mut self,
        texture_regions: Vec<Option<PaintRegion>>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        if let Some((hud, surface)) = &mut self.hud {
            surface.texture_regions = texture_regions;
            surface.regions.extend(regions);
            surface.invalidate(hud.ui()).map_err(ClientError::Ui)?;
        }
        Ok(())
    }

    pub fn invalidate(&mut self) -> Result<(), ClientError> {
        if let Some((hud, surface)) = &mut self.hud {
            surface.invalidate(hud.ui()).map_err(ClientError::Ui)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn publication(&self) -> Option<&Publication> {
        self.hud.as_ref().map(|(_, s)| &s.publication)
    }

    #[must_use]
    pub fn clamped_frames(&self) -> u64 {
        self.hud.as_ref().map_or(0, |(_, s)| s.clamped_frames)
    }

    pub fn bind_snapshot(
        &mut self,
        app: &ClientApp<Session>,
        snap: &MatchSnapshot<'_>,
    ) -> Result<bool, ClientError> {
        let Some((hud, _)) = &mut self.hud else {
            return Ok(false);
        };
        bind_hud_snapshot(hud, app, snap)?;
        Ok(true)
    }

    pub fn refresh_surface(
        &mut self,
        page_keys: &[ResidencyKey],
        available: OffscreenAvailability,
    ) -> Result<Option<(OverlayFrame, DetectedOffscreen)>, ClientError> {
        let Some((hud, surface)) = &mut self.hud else {
            return Ok(None);
        };
        let detected = surface
            .refresh_with_offscreen(hud.ui(), available)
            .map_err(ClientError::Ui)?;
        Ok(Some((surface.overlay_frame(page_keys), detected)))
    }

    pub fn bind_and_refresh(
        &mut self,
        app: &ClientApp<Session>,
        snap: &MatchSnapshot<'_>,
        page_keys: &[ResidencyKey],
        available: OffscreenAvailability,
    ) -> Result<Option<(OverlayFrame, DetectedOffscreen)>, ClientError> {
        if !self.bind_snapshot(app, snap)? {
            return Ok(None);
        }
        self.refresh_surface(page_keys, available)
    }
}

fn quad_aspect(corners: [[i32; 2]; 4]) -> f32 {
    let dx = (corners[1][0] - corners[0][0]) as f32;
    let dy = (corners[1][1] - corners[0][1]) as f32;
    let ex = (corners[3][0] - corners[0][0]) as f32;
    let ey = (corners[3][1] - corners[0][1]) as f32;
    let w = libm::hypotf(dx, dy).max(1.0);
    let h = libm::hypotf(ex, ey).max(1.0);
    (w / h).clamp(0.25, 4.0)
}

#[derive(Clone, Copy)]
struct PackedBlur {
    atlas_rect: [u32; 4],
    scale: f32,
    region: PaintRegion,
}

fn pack_blur_layers(layers: &[gemdota2_ui::draw::BlurLayer]) -> Vec<Option<PackedBlur>> {
    let [atlas_w, atlas_h] = BLUR_ATLAS_SIZE;
    let mut cursor_x = 0u32;
    let mut cursor_y = 0u32;
    let mut row_h = 0u32;
    let mut out = Vec::with_capacity(layers.len().min(MAX_BLUR_REGIONS));
    let uv_q16 = |px: u32, dim: u32| -> u32 {
        ((u64::from(px) * 65536 + u64::from(dim) / 2) / u64::from(dim.max(1))).min(65536) as u32
    };
    for layer in layers.iter().take(MAX_BLUR_REGIONS) {
        let ([cell_w, cell_h], [w_px, h_px]) = blur_atlas_cell(layer.bounds_q6);
        let max_dim = w_px.max(h_px);
        let scale = if max_dim > BLUR_MAX_CELL_SIDE {
            BLUR_MAX_CELL_SIDE as f32 / max_dim as f32
        } else {
            1.0
        };
        if cursor_x + cell_w > atlas_w {
            cursor_x = 0;
            cursor_y = cursor_y.saturating_add(row_h).saturating_add(BLUR_GUTTER);
            row_h = 0;
        }
        if cursor_y + cell_h > atlas_h {
            out.push(None);
            continue;
        }
        let ax = cursor_x;
        let ay = cursor_y;
        cursor_x = cursor_x.saturating_add(cell_w).saturating_add(BLUR_GUTTER);
        row_h = row_h.max(cell_h);
        out.push(Some(PackedBlur {
            atlas_rect: [ax, ay, cell_w, cell_h],
            scale,
            region: PaintRegion {
                page: OverlayPageId::BLUR.get(),
                layer: 0,
                ycocg: false,
                uv_q16: [
                    uv_q16(ax, atlas_w),
                    uv_q16(ay, atlas_h),
                    uv_q16(ax + cell_w, atlas_w),
                    uv_q16(ay + cell_h, atlas_h),
                ],
            },
        }));
    }
    out
}

fn build_blur_pass(
    layers: &[gemdota2_ui::draw::OverlayBlurLayer],
    packed: &[Option<PackedBlur>],
    glyph_side: u32,
) -> (Option<BlurPass>, Vec<Option<PaintRegion>>) {
    let inv_side = 1.0 / glyph_side.max(1) as f32;
    let mut quads = Vec::new();
    let mut clips = Vec::new();
    let mut gradients = Vec::new();
    let mut regions = Vec::new();
    let mut resolved = Vec::with_capacity(layers.len());
    for (idx, layer) in layers.iter().enumerate() {
        let Some(pack) = packed.get(idx).copied().flatten() else {
            resolved.push(None);
            continue;
        };
        if layer.quads.is_empty()
            || quads.len() + layer.quads.len() > MAX_BLUR_QUADS
            || clips.len() + layer.clips.len() > MAX_BLUR_CLIPS
            || gradients.len() + layer.gradients.len() > MAX_BLUR_GRADIENTS
        {
            resolved.push(None);
            continue;
        }
        let [bx0, by0, _, _] = layer.bounds_q6;
        let [ax, ay, aw, ah] = pack.atlas_rect;
        let ox = (ax * 64) as i32;
        let oy = (ay * 64) as i32;
        let atlas_clip = [ox, oy, ((ax + aw) * 64) as i32, ((ay + ah) * 64) as i32];
        let map_pt = |pt: [i32; 2]| -> [i32; 2] {
            [
                ox.saturating_add(libm::roundf((pt[0] - bx0) as f32 * pack.scale) as i32),
                oy.saturating_add(libm::roundf((pt[1] - by0) as f32 * pack.scale) as i32),
            ]
        };
        let map_len = |v: i32| -> i32 { libm::roundf(v as f32 * pack.scale).max(0.0) as i32 };

        let clip_base = clips.len() as u32;
        let grad_base = gradients.len() as u32;
        for &c in &layer.clips {
            let mut region = convert_clip(c);
            if region.parent != 0 {
                region.parent += clip_base;
            }
            region.corners = region.corners.map(map_pt);
            region.radii = region.radii.map(map_len);
            region.radius = region.radii[0];
            clips.push(region);
        }
        for &g in &layer.gradients {
            gradients.push(convert_gradient(g));
        }
        let q_start = quads.len() as u32;
        for &oq in &layer.quads {
            let mut q = convert_quad(oq, inv_side);
            q.corners = q.corners.map(map_pt);
            let c0 = map_pt([q.clip[0], q.clip[1]]);
            let c1 = map_pt([q.clip[2], q.clip[3]]);
            q.clip = [
                c0[0].max(atlas_clip[0]),
                c0[1].max(atlas_clip[1]),
                c1[0].min(atlas_clip[2]),
                c1[1].min(atlas_clip[3]),
            ];
            q.radii = q.radii.map(map_len);
            q.radius = q.radii[0];
            q.border = q.border.map(map_len);
            q.shadow_blur = map_len(q.shadow_blur);
            if q.clip_node != 0 {
                q.clip_node += clip_base;
            }
            if let Some(g) = &mut q.gradient {
                *g += grad_base;
            }
            if q.opacity_brush != 0 {
                q.opacity_brush += grad_base;
            }
            quads.push(q);
        }
        let q_end = quads.len() as u32;
        regions.push(BlurRegion {
            atlas_rect: pack.atlas_rect,
            sigma_texels: [
                (layer.sigma_q6[0] as f32 / 64.0) * pack.scale,
                (layer.sigma_q6[1] as f32 / 64.0) * pack.scale,
            ],
            passes: layer.passes,
            quad_range: [q_start, q_end],
        });
        resolved.push(Some(pack.region));
    }
    let pass = (!regions.is_empty()).then_some(BlurPass {
        target_page: OverlayPageId::BLUR,
        atlas_size: BLUR_ATLAS_SIZE,
        quads,
        clips,
        gradients,
        regions,
    });
    (pass, resolved)
}

fn scan_scene_panels(list: &DrawList) -> (Option<f32>, Option<(Option<String>, f32)>) {
    let mut scene_panel_aspect = None;
    let mut particle_scene = None;
    for q in list
        .quads()
        .iter()
        .chain(list.blur_layers().iter().flat_map(|l| l.quads.iter()))
    {
        match &q.source {
            Source::Offscreen(OffscreenSource::ScenePanel { .. })
                if scene_panel_aspect.is_none() =>
            {
                scene_panel_aspect = Some(quad_aspect(q.corners));
            }
            Source::Offscreen(OffscreenSource::ParticleScene { particle })
                if particle_scene.is_none() =>
            {
                particle_scene = Some((
                    particle.as_deref().map(str::to_owned),
                    quad_aspect(q.corners),
                ));
            }
            _ => {}
        }
    }
    (scene_panel_aspect, particle_scene)
}

pub fn bind_hud_snapshot(
    hud: &mut MatchHud,
    app: &ClientApp<Session>,
    snap: &MatchSnapshot<'_>,
) -> Result<(), ClientError> {
    let quotes = app.quotes_for(snap);
    hud.bind(snap, quotes)
        .map(|_| ())
        .map_err(|e| ClientError::Ui(format!("hud bind: {e:?}")))
}

fn hash_gradient(hasher: &mut blake3::Hasher, grad: &OverlayGradient) {
    hasher.update(&[u8::from(grad.radial), grad.stop_count]);
    for v in grad.points_q16 {
        hasher.update(&v.to_le_bytes());
    }
    for v in grad.radii_q16 {
        hasher.update(&v.to_le_bytes());
    }
    for stop in grad.stops.iter().take(usize::from(grad.stop_count)) {
        hasher.update(&stop.offset_q16.to_le_bytes());
        hasher.update(&stop.srgb);
    }
}

/// Canonical BLAKE3 digest of a `gemdota2_ui::draw::DrawList` (ops, clips, quads, glyph keys, text),
/// hashing `Link<Texture>` digests for `ImageSource::Texture` rather than arbitrary numeric IDs.
#[must_use]
pub fn hash_draw_list(
    list: &DrawList,
    texture_links: &[Link<Texture>],
    paths: &[String],
) -> ResidencyKey {
    let mut h = blake3::Hasher::new();
    h.update(&(list.ops().len() as u64).to_le_bytes());
    for &op in list.ops() {
        match op {
            Op::PushClip(i) => {
                h.update(&[1]);
                h.update(&i.to_le_bytes());
            }
            Op::Quad(i) => {
                h.update(&[2]);
                h.update(&i.to_le_bytes());
            }
            Op::Text(i) => {
                h.update(&[3]);
                h.update(&i.to_le_bytes());
            }
            Op::PopClip => {
                h.update(&[4]);
            }
        }
    }
    h.update(&(list.clips().len() as u64).to_le_bytes());
    for clip in list.clips() {
        h.update(&clip.panel.slot().to_le_bytes());
        for pt in clip.corners {
            h.update(&pt[0].to_le_bytes());
            h.update(&pt[1].to_le_bytes());
        }
        h.update(&[u8::from(clip.axes[0]), u8::from(clip.axes[1])]);
        h.update(&clip.radius.to_le_bytes());
        for r in clip.radii {
            h.update(&r.to_le_bytes());
        }
    }
    h.update(&(list.quads().len() as u64).to_le_bytes());
    for q in list.quads() {
        h.update(&q.panel.slot().to_le_bytes());
        match &q.source {
            Source::Solid => {
                h.update(&[0]);
            }
            Source::Image(ImageSource::Stock(s)) => {
                h.update(&[1]);
                h.update(&(s.len() as u64).to_le_bytes());
                h.update(s.as_bytes());
            }
            Source::Image(ImageSource::Texture(id)) => {
                let index = (id.get() as usize).saturating_sub(1);
                if let Some(&link) = texture_links.get(index) {
                    h.update(&[2]);
                    h.update(&link.digest());
                } else if let Some(path) = paths.get(index) {
                    h.update(&[5]);
                    h.update(&(path.len() as u64).to_le_bytes());
                    h.update(path.as_bytes());
                } else {
                    h.update(&[6]);
                    h.update(&id.get().to_le_bytes());
                }
            }
            Source::Gradient(s) => {
                h.update(&[3]);
                h.update(&(s.len() as u64).to_le_bytes());
                h.update(s.as_bytes());
            }
            Source::Glyph { key, cluster } => {
                h.update(&[4]);
                h.update(&key.font.index().to_le_bytes());
                h.update(&key.glyph.to_le_bytes());
                h.update(&key.em[0].to_le_bytes());
                h.update(&key.em[1].to_le_bytes());
                h.update(&cluster.to_le_bytes());
            }
            Source::Offscreen(OffscreenSource::LayerBlur { layer }) => {
                h.update(&[7]);
                h.update(&layer.to_le_bytes());
            }
            Source::Offscreen(OffscreenSource::ScenePanel { kind }) => {
                h.update(&[8]);
                h.update(&(kind.len() as u64).to_le_bytes());
                h.update(kind.as_bytes());
            }
            Source::Offscreen(OffscreenSource::ParticleScene { particle }) => {
                h.update(&[9]);
                if let Some(p) = particle {
                    h.update(&[1]);
                    h.update(&(p.len() as u64).to_le_bytes());
                    h.update(p.as_bytes());
                } else {
                    h.update(&[0]);
                }
            }
        };
        for pt in q.corners {
            h.update(&pt[0].to_le_bytes());
            h.update(&pt[1].to_le_bytes());
        }
        for c in q.clip {
            h.update(&c.to_le_bytes());
        }
        for u in q.uv_q16 {
            h.update(&u.to_le_bytes());
        }
        h.update(&q.tint);
        h.update(&q.brightness.raw().to_le_bytes());
        h.update(&q.saturation.raw().to_le_bytes());
        h.update(&q.contrast.raw().to_le_bytes());
        h.update(&q.hue_turn.to_le_bytes());
        h.update(&q.radius.to_le_bytes());
        for r in q.radii {
            h.update(&r.to_le_bytes());
        }
        for b in q.border {
            h.update(&b.to_le_bytes());
        }
        if let Some(p) = q.progress {
            h.update(&[1]);
            h.update(&p.raw().to_le_bytes());
        } else {
            h.update(&[0]);
        }
        if let Some(rc) = q.radial_clip {
            h.update(&[1]);
            h.update(&rc.center_q16[0].to_le_bytes());
            h.update(&rc.center_q16[1].to_le_bytes());
            h.update(&rc.start_turn.to_le_bytes());
            h.update(&rc.sweep_turn.to_le_bytes());
        } else {
            h.update(&[0]);
        }
        h.update(&q.shadow_blur.to_le_bytes());
        let sm = match q.shadow_mode {
            ShadowMode::None => 0_u8,
            ShadowMode::OuterFill => 1,
            ShadowMode::OuterHollow => 2,
            ShadowMode::Inset => 3,
        };
        let bm = match q.blend {
            BlendMode::Normal => 0_u8,
            BlendMode::Screen => 1,
            BlendMode::Overlay => 2,
        };
        h.update(&[sm, u8::from(q.silhouette), bm]);
        if let Some(grad) = &q.gradient {
            h.update(&[1]);
            hash_gradient(&mut h, grad);
        } else {
            h.update(&[0]);
        }
        if let Some((path, uv, strength)) = &q.opacity_mask {
            h.update(&[1]);
            h.update(&(path.len() as u64).to_le_bytes());
            h.update(path.as_bytes());
            for u in uv {
                h.update(&u.to_le_bytes());
            }
            h.update(&strength.raw().to_le_bytes());
        } else {
            h.update(&[0]);
        }
        if let Some(brush) = &q.opacity_brush {
            h.update(&[1]);
            hash_gradient(&mut h, brush);
        } else {
            h.update(&[0]);
        }
    }
    h.update(&(list.text().len() as u64).to_le_bytes());
    for t in list.text() {
        h.update(&t.panel.slot().to_le_bytes());
        h.update(&t.quads.start.to_le_bytes());
        h.update(&t.quads.end.to_le_bytes());
        h.update(&t.font.index().to_le_bytes());
        h.update(&t.em[0].to_le_bytes());
        h.update(&t.em[1].to_le_bytes());
        h.update(&t.color);
        h.update(&[u8::from(t.underline)]);
    }
    h.update(&(list.blur_layers().len() as u64).to_le_bytes());
    for layer in list.blur_layers() {
        h.update(&layer.panel.slot().to_le_bytes());
        for s in layer.sigma_q6 {
            h.update(&s.to_le_bytes());
        }
        h.update(&[layer.passes]);
        for b in layer.bounds_q6 {
            h.update(&b.to_le_bytes());
        }
        h.update(&(layer.quads.len() as u64).to_le_bytes());
        for q in &layer.quads {
            h.update(&q.panel.slot().to_le_bytes());
            for pt in q.corners {
                h.update(&pt[0].to_le_bytes());
                h.update(&pt[1].to_le_bytes());
            }
            h.update(&q.tint);
        }
    }
    ResidencyKey(*h.finalize().as_bytes())
}
