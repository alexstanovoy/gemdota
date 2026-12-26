//! Mode-blind Panorama HUD stage, retained `UiSurface`, and canonical `DrawList` hashing.
use crate::{
    ClientError,
    hydrate::{self, panorama_image_path},
};
use gemdota2_assets::{Link, Texture};
use gemdota2_draw::{
    BLUR_ATLAS_SIZE, BlurPass, BlurRegion, MAX_BLUR_CLIPS, MAX_BLUR_GRADIENTS, MAX_BLUR_QUADS,
    MAX_BLUR_REGIONS, MAX_FILMS, MAX_OVERLAY_DRAWS, MAX_PARTICLE_SCENES, MAX_SCENE_PANELS,
    OverlayFrame, OverlayPageId, ResidencyKey, SCENE_PANEL_ATLAS_SIZE, SCENE_PANEL_GUTTER,
    SCENE_PANEL_MAX_ATLAS_SIDE, SCENE_PANEL_MAX_CELL_SIDE, SCENE_PANEL_MAX_SIDE, blur_atlas,
    blur_atlas_cell,
    overlay::{Publication, convert_clip, convert_gradient, convert_quad},
    scene_panel_atlas_cell,
};
use gemdota2_engine::api::{
    ClientApp, GlyphAtlasStats, MatchHud, MatchSnapshot, OverlayCut, PaintRegion, Panorama,
    PanoramaError,
};
use gemdota2_feed::Session;
use gemdota2_gpu_types::overlay::{BlendMode, OverlayGradient, ShadowMode};
use gemdota2_ui::{
    ImageSource, PanelId, ShadowMask, Ui, Viewport,
    draw::{DrawList, OffscreenSource, Op, ScenePanelAttrs, Source},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const GLYPH_ATLAS_SIDE: u32 = 1024;
pub const GLYPH_ATLAS_MAX_SIDE: u32 = 4096;
pub const DEFAULT_OVERLAY_CAPACITY: u32 = 4096;

/// Select the base shelf-packed R8 glyph atlas side length for a physical viewport.
/// Up to 1080p it is `1024×1024` (1 MiB; measured 489 rows at 1080p). HiDPI viewports above that draw
/// letters of four times the area and start at `2048×2048` (4 MiB; measured 1012 rows at 4K). Most of
/// it goes to the soft shadows of texts. A full atlas doubles up to `GLYPH_ATLAS_MAX_SIDE` on
/// `PanoramaError::GlyphAtlasFull`, and then every letter is drawn anew.
#[must_use]
pub const fn glyph_atlas_side_for_viewport(viewport: [u32; 2]) -> u32 {
    let max_dim = if viewport[0] > viewport[1] {
        viewport[0]
    } else {
        viewport[1]
    };
    if max_dim > 1920 {
        2 * GLYPH_ATLAS_SIDE
    } else {
        GLYPH_ATLAS_SIDE
    }
}

fn draw_list_viewport_size(list: &DrawList) -> [u32; 2] {
    let (_, size) = list.viewport().physical_bounds();
    [size[0].max(1) as u32, size[1].max(1) as u32]
}

/// Which reserved dynamic offscreen slots (`1..5`) have valid GPU content this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OffscreenAvailability {
    pub blur: bool,
    pub scene_panel: bool,
    pub particle_scene: bool,
}

/// One `<DOTAScenePanel>` / `<DOTAPortrait>` packed into the dynamic scene-panel atlas.
#[derive(Clone, Debug, PartialEq)]
pub struct DetectedScenePanel {
    pub doc_id: u32,
    pub panel_id: u32,
    pub kind: String,
    pub attrs: ScenePanelAttrs,
    pub atlas_rect: [u32; 4],
    pub aspect: f32,
}

/// One `<DOTAParticleScenePanel>` packed into the dynamic particle-scene atlas.
#[derive(Clone, Debug, PartialEq)]
pub struct DetectedParticleScene {
    pub doc_id: u32,
    pub panel_id: u32,
    pub particle: Option<String>,
    pub attrs: ScenePanelAttrs,
    pub atlas_rect: [u32; 4],
    pub aspect: f32,
}

/// Active offscreen Panorama effects discovered while refreshing a UI `DrawList`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetectedOffscreen {
    pub blur: Option<BlurPass>,
    pub scene_atlas_size: Option<[u32; 2]>,
    pub scene_panels: Vec<DetectedScenePanel>,
    pub particle_scenes: Vec<DetectedParticleScene>,
    /// The hero whose film is in each slot of `OverlayPageId::FILMS`.
    pub films: Vec<Arc<str>>,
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
    /// Stock images whose region and size the surface and its document already have.
    known_images: BTreeSet<Arc<str>>,
    pub clamped_frames: u64,
    pub complex_clip_fallbacks: u64,
    pub glyph_atlas_overflows: u64,
    base_glyph_side: u32,
    grown_glyph_side: u32,
    glyph_side: u32,
    prev_offscreen_active: [bool; 3],
    prev_blur_uvs: Vec<Option<[u32; 4]>>,
    prev_scene_uvs: Vec<(PanelId, [u32; 4])>,
    prev_particle_uvs: Vec<(PanelId, [u32; 4])>,
    prev_films: Vec<Arc<str>>,
    atlas_fresh_baseline: bool,
    last_refresh_was_fresh_baseline: bool,
}

impl UiSurface {
    pub fn new(
        ui: &Ui,
        paths: Vec<String>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<Self, PanoramaError> {
        Self::from_draw_list(ui.draw_list(), paths, regions)
    }

    pub fn from_draw_list(
        list: DrawList,
        paths: Vec<String>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<Self, PanoramaError> {
        let base_glyph_side = glyph_atlas_side_for_viewport(draw_list_viewport_size(&list));
        let adapter = Panorama::new(&list, base_glyph_side)?;
        Ok(Self {
            list,
            adapter,
            raw: OverlayCut::default(),
            publication: Publication::default(),
            paths,
            texture_links: Vec::new(),
            texture_regions: Vec::new(),
            regions,
            known_images: BTreeSet::new(),
            clamped_frames: 0,
            complex_clip_fallbacks: 0,
            glyph_atlas_overflows: 0,
            base_glyph_side,
            grown_glyph_side: 0,
            glyph_side: base_glyph_side,
            prev_offscreen_active: [false; 3],
            prev_blur_uvs: Vec::new(),
            prev_scene_uvs: Vec::new(),
            prev_particle_uvs: Vec::new(),
            prev_films: Vec::new(),
            atlas_fresh_baseline: true,
            last_refresh_was_fresh_baseline: false,
        })
    }

    fn rebuild_glyph_atlas(&mut self, side: u32) -> Result<(), PanoramaError> {
        self.glyph_side = side;
        self.adapter = Panorama::new(&self.list, side)?;
        self.publication = Publication::default();
        self.atlas_fresh_baseline = true;
        self.last_refresh_was_fresh_baseline = false;
        Ok(())
    }

    /// Single authoritative glyph atlas sizing rule shared by all refresh paths:
    /// `target = max(base_tier(viewport), grown_side)`. Resets `grown_side` only when
    /// the document, font set, or viewport base tier changes (or on explicit `invalidate`).
    fn sync_glyph_atlas_tier(
        &mut self,
        viewport: [u32; 2],
        force_reset: bool,
    ) -> Result<(), PanoramaError> {
        let base_side = glyph_atlas_side_for_viewport(viewport);
        if force_reset || base_side != self.base_glyph_side {
            self.base_glyph_side = base_side;
            self.grown_glyph_side = 0;
        }
        let target_side = self.base_glyph_side.max(self.grown_glyph_side);
        if force_reset || target_side != self.glyph_side {
            self.rebuild_glyph_atlas(target_side)?;
        }
        Ok(())
    }

    fn try_grow_glyph_atlas(&mut self) -> Result<bool, PanoramaError> {
        if self.glyph_side >= GLYPH_ATLAS_MAX_SIDE {
            return Ok(false);
        }
        self.glyph_atlas_overflows = self.glyph_atlas_overflows.saturating_add(1);
        let next_side = (self.glyph_side * 2).min(GLYPH_ATLAS_MAX_SIDE);
        self.grown_glyph_side = next_side;
        self.rebuild_glyph_atlas(next_side)?;
        Ok(true)
    }

    pub fn invalidate(&mut self, ui: &Ui) -> Result<(), PanoramaError> {
        self.list = ui.draw_list();
        let viewport = draw_list_viewport_size(&self.list);
        self.sync_glyph_atlas_tier(viewport, true)
    }

    pub fn refresh_with_offscreen(
        &mut self,
        ui: &Ui,
        available: OffscreenAvailability,
    ) -> Result<DetectedOffscreen, PanoramaError> {
        self.list.refresh(ui);
        self.finish_refresh_offscreen(available, false)
    }

    pub fn refresh_current_with_offscreen(
        &mut self,
        available: OffscreenAvailability,
    ) -> Result<DetectedOffscreen, PanoramaError> {
        self.finish_refresh_offscreen(available, true)
    }

    pub fn refresh_draw_list_with_offscreen(
        &mut self,
        list: DrawList,
        available: OffscreenAvailability,
    ) -> Result<DetectedOffscreen, PanoramaError> {
        let doc_or_fonts_changed = self.list.document() != list.document()
            || !std::sync::Arc::ptr_eq(self.list.font_set(), list.font_set());
        self.list = list;
        let viewport = draw_list_viewport_size(&self.list);
        self.sync_glyph_atlas_tier(viewport, doc_or_fonts_changed)?;
        self.finish_refresh_offscreen(available, true)
    }

    #[must_use]
    pub fn last_refresh_was_fresh_baseline(&self) -> bool {
        self.last_refresh_was_fresh_baseline
    }

    #[must_use]
    pub fn glyph_atlas_side(&self) -> u32 {
        self.glyph_side
    }

    #[must_use]
    pub fn glyph_atlas_stats(&self) -> GlyphAtlasStats {
        self.adapter.glyph_atlas_stats()
    }

    #[must_use]
    pub fn glyph_atlas_overflows(&self) -> u64 {
        self.glyph_atlas_overflows
    }

    fn compile_refresh_pass(
        &mut self,
        available: OffscreenAvailability,
        always_full: bool,
        (blur_atlas, packed_blur): (&[u32; 2], &[Option<PackedBlur>]),
        scene_regions: &BTreeMap<PanelId, PaintRegion>,
        particle_regions: &BTreeMap<PanelId, PaintRegion>,
        films: &[Arc<str>],
    ) -> Result<Option<BlurPass>, PanoramaError> {
        let scene_active = !scene_regions.is_empty();
        let particle_active = !particle_regions.is_empty();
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
                Source::Offscreen(OffscreenSource::ScenePanel { panel, .. }) => {
                    scene_regions.get(panel).copied()
                }
                Source::Offscreen(OffscreenSource::ParticleScene { panel, .. }) => {
                    particle_regions.get(panel).copied()
                }
                Source::Offscreen(OffscreenSource::Film { hero: name })
                | Source::Image(ImageSource::Live(name)) => {
                    let slot = films.iter().position(|film| film == name)?;
                    Some(PaintRegion::full(
                        OverlayPageId::FILMS[slot].get(),
                        0,
                        false,
                    ))
                }
                _ => None,
            }
        };

        // Phase 1: compile blur-layer quads/clips/gradients BEFORE resolving main LayerBlur quads.
        self.adapter
            .begin_refresh(&mut self.raw, &self.list, resolve_base)?;

        let (blur, resolved_blur) = if available.blur {
            build_blur_pass(
                self.raw.blur_layers(),
                *blur_atlas,
                packed_blur,
                self.raw.side(),
            )
        } else {
            (None, Vec::new())
        };
        let blur_uvs: Vec<Option<[u32; 4]>> = resolved_blur
            .iter()
            .map(|slot| slot.map(|r| r.uv_q16))
            .collect();
        let scene_uvs: Vec<(PanelId, [u32; 4])> = scene_regions
            .iter()
            .map(|(&id, r)| (id, r.uv_q16))
            .collect();
        let particle_uvs: Vec<(PanelId, [u32; 4])> = particle_regions
            .iter()
            .map(|(&id, r)| (id, r.uv_q16))
            .collect();
        let active = [blur.is_some(), scene_active, particle_active];
        let force_full = always_full
            || active != self.prev_offscreen_active
            || blur_uvs != self.prev_blur_uvs
            || scene_uvs != self.prev_scene_uvs
            || particle_uvs != self.prev_particle_uvs
            || films != self.prev_films;
        if force_full {
            self.prev_offscreen_active = active;
            self.prev_blur_uvs = blur_uvs;
            self.prev_scene_uvs = scene_uvs;
            self.prev_particle_uvs = particle_uvs;
            self.prev_films = films.to_vec();
        }

        // Phase 2: resolve main quads, mapping LayerBlur ONLY for layers actually scheduled in BlurPass.
        self.adapter.finish_refresh(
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
        )?;
        Ok(blur)
    }

    fn finish_refresh_offscreen(
        &mut self,
        available: OffscreenAvailability,
        always_full: bool,
    ) -> Result<DetectedOffscreen, PanoramaError> {
        let viewport = draw_list_viewport_size(&self.list);
        self.sync_glyph_atlas_tier(viewport, false)?;
        let (blur_atlas, packed_blur) = if available.blur {
            pack_blur_layers(self.list.blur_layers())
        } else {
            (BLUR_ATLAS_SIZE, Vec::new())
        };
        let PackedOffscreenScenes {
            scene_atlas_size,
            scene_panels,
            scene_regions,
            particle_scenes,
            particle_regions,
        } = pack_scene_and_particle_panels(&self.list, available);
        let films = shown_films(&self.list);

        let mut retried = false;
        let blur = loop {
            match self.compile_refresh_pass(
                available,
                always_full || retried,
                (&blur_atlas, &packed_blur),
                &scene_regions,
                &particle_regions,
                &films,
            ) {
                Ok(blur) => break blur,
                Err(PanoramaError::GlyphAtlasFull) if self.try_grow_glyph_atlas()? => {
                    retried = true;
                }
                Err(err) => return Err(err),
            }
        };
        self.publication
            .update(self.raw.summary(), self.raw.masks(), self.raw.ranges());
        self.last_refresh_was_fresh_baseline = std::mem::take(&mut self.atlas_fresh_baseline);
        if self.raw.complex_clip_fallbacks > 0 {
            self.complex_clip_fallbacks = self
                .complex_clip_fallbacks
                .saturating_add(u64::from(self.raw.complex_clip_fallbacks));
        }
        // Never silently truncate overlay runs here: if UI exceeds `MAX_OVERLAY_DRAWS`,
        // record the condition and let the renderer surface `DrawBudget("overlay runs")`.
        if self.raw.ranges().count() > MAX_OVERLAY_DRAWS {
            self.clamped_frames = self.clamped_frames.saturating_add(1);
        }
        Ok(DetectedOffscreen {
            blur,
            scene_atlas_size,
            scene_panels,
            particle_scenes,
            films,
        })
    }

    #[must_use]
    pub fn draw_list(&self) -> &DrawList {
        &self.list
    }

    /// Upgrade the font table on `ui`, flush layout, and invalidate cached overlay deltas.
    pub fn apply_fonts(
        &mut self,
        ui: &mut Ui,
        fonts: std::sync::Arc<gemdota2_ui::Fonts>,
    ) -> Result<(), ClientError> {
        ui.set_fonts(fonts);
        ui.flush();
        self.invalidate(ui)?;
        Ok(())
    }

    #[must_use]
    pub fn overlay_frame(&self, page_keys: &[ResidencyKey]) -> OverlayFrame {
        // Only the digest of a frame reads these two.
        #[cfg(feature = "snapshot")]
        let (list, pages) = (
            hash_draw_list(&self.list, &self.texture_links, &self.paths),
            page_keys.to_vec(),
        );
        #[cfg(not(feature = "snapshot"))]
        let (list, pages) = {
            let _ = page_keys;
            (ResidencyKey::default(), Vec::new())
        };
        self.publication.overlay_frame(list, pages)
    }
}

/// What came of the images that a surface is to paint for the first time.
pub enum ImageLinks {
    /// Some are still to load, so none is linked.
    Loading,
    /// All had been linked before.
    Unchanged,
    /// The regions of the texture links and of all stock images, the new ones among them.
    Changed(Vec<Option<PaintRegion>>, BTreeMap<String, PaintRegion>),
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

    pub fn set_minimap_fog(&mut self, fog: Option<Arc<gemdota2_ui::hud::MinimapFog>>) {
        if let Some((hud, _)) = &mut self.hud {
            hud.set_minimap_fog(fog);
        }
    }

    pub fn match_hud_mut(&mut self) -> Option<&mut MatchHud> {
        self.hud.as_mut().map(|(h, _)| h)
    }

    /// What the mounted HUD asks to sound.
    pub fn drain_cues(&mut self) -> Vec<gemdota2_ui::Cue> {
        let mut cues = Vec::new();
        if let Some(hud) = self.match_hud_mut() {
            cues.extend(hud.ui_mut().drain_cues());
        }
        cues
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

    /// Reset transient per-match UI state (scoreboard modal, minimap fog, frustum & runes) while
    /// preserving the mounted `MatchHud` DOM across Demo/Match <-> Menu roundtrips.
    pub fn reset_match_state(&mut self) {
        let mut invalidate_failed = false;
        if let Some((hud, surface)) = &mut self.hud {
            hud.forget_match();
            if surface.invalidate(hud.ui()).is_err() {
                invalidate_failed = true;
            }
        }
        if invalidate_failed {
            self.hud = None;
        }
    }

    pub fn mount(
        &mut self,
        hud: MatchHud,
        image_paths: Vec<String>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let surface = UiSurface::new(hud.ui(), image_paths, regions)?;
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
            surface.invalidate(hud.ui())?;
        }
        Ok(())
    }

    pub fn invalidate(&mut self) -> Result<(), ClientError> {
        if let Some((hud, surface)) = &mut self.hud {
            surface.invalidate(hud.ui())?;
        }
        Ok(())
    }

    #[must_use]
    pub fn has_missing_glyphs(&self) -> bool {
        self.hud
            .as_ref()
            .is_some_and(|(hud, _)| hud.ui().has_missing_glyphs())
    }

    pub fn set_fonts(
        &mut self,
        fonts: std::sync::Arc<gemdota2_ui::Fonts>,
    ) -> Result<(), ClientError> {
        if let Some((hud, surface)) = &mut self.hud {
            surface.apply_fonts(hud.ui_mut(), fonts)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn publication(&self) -> Option<&Publication> {
        self.hud.as_ref().map(|(_, s)| &s.publication)
    }

    #[must_use]
    pub fn last_refresh_was_fresh_baseline(&self) -> bool {
        self.hud
            .as_ref()
            .is_some_and(|(_, s)| s.last_refresh_was_fresh_baseline())
    }

    #[must_use]
    pub fn glyph_atlas_side(&self) -> Option<u32> {
        self.hud.as_ref().map(|(_, s)| s.glyph_atlas_side())
    }

    #[must_use]
    pub fn glyph_atlas_stats(&self) -> Option<(GlyphAtlasStats, u64)> {
        self.hud
            .as_ref()
            .map(|(_, s)| (s.glyph_atlas_stats(), s.glyph_atlas_overflows()))
    }

    #[must_use]
    pub fn clamped_frames(&self) -> u64 {
        self.hud.as_ref().map_or(0, |(_, s)| s.clamped_frames)
    }

    #[must_use]
    pub fn complex_clip_fallbacks(&self) -> u64 {
        self.hud
            .as_ref()
            .map_or(0, |(_, s)| s.complex_clip_fallbacks)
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

    /// Bring the surface up to the bound HUD. `link` gets the images it paints for the first time.
    pub fn refresh_surface(
        &mut self,
        available: OffscreenAvailability,
        link: impl FnOnce(&mut MatchHud, &[Arc<str>]) -> ImageLinks,
    ) -> Result<Option<DetectedOffscreen>, ClientError> {
        let Some((hud, surface)) = &mut self.hud else {
            return Ok(None);
        };
        surface.list.refresh(hud.ui());
        let new: Vec<Arc<str>> = hydrate::stock_images(&surface.list)
            .filter(|raw| !surface.known_images.contains(*raw))
            .cloned()
            .collect();
        if !new.is_empty() {
            let links = link(hud, &new);
            let loaded = !matches!(links, ImageLinks::Loading);
            if let ImageLinks::Changed(texture_regions, regions) = links {
                surface.texture_regions = texture_regions;
                surface.regions.extend(regions);
                surface.invalidate(hud.ui())?;
            }
            let regions = &surface.regions;
            let known = new
                .into_iter()
                .filter(|raw| loaded && regions.contains_key(&panorama_image_path(raw)));
            surface.known_images.extend(known);
        }
        Ok(Some(surface.finish_refresh_offscreen(available, false)?))
    }

    /// What the last `refresh_surface` left on the surface.
    #[must_use]
    pub fn overlay_frame(&self, page_keys: &[ResidencyKey]) -> Option<OverlayFrame> {
        let (_, surface) = self.hud.as_ref()?;
        Some(surface.overlay_frame(page_keys))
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
        let Some(detected) = self.refresh_surface(available, |_, _| ImageLinks::Loading)? else {
            return Ok(None);
        };
        Ok(self.overlay_frame(page_keys).map(|frame| (frame, detected)))
    }
}

fn quad_size_q6(corners: [[i32; 2]; 4]) -> [i32; 2] {
    let dx = (corners[1][0] - corners[0][0]) as f32;
    let dy = (corners[1][1] - corners[0][1]) as f32;
    let ex = (corners[3][0] - corners[0][0]) as f32;
    let ey = (corners[3][1] - corners[0][1]) as f32;
    let w = libm::roundf(libm::hypotf(dx, dy)).max(64.0) as i32;
    let h = libm::roundf(libm::hypotf(ex, ey)).max(64.0) as i32;
    [w, h]
}

fn quad_aspect(corners: [[i32; 2]; 4]) -> f32 {
    let [w, h] = quad_size_q6(corners);
    (w as f32 / h.max(1) as f32).clamp(0.25, 4.0)
}

fn uv_q16(px: u32, dim: u32) -> u32 {
    ((u64::from(px) * 65536 + u64::from(dim) / 2) / u64::from(dim.max(1))).min(65536) as u32
}

struct ShelfPacker {
    atlas: [u32; 2],
    gutter: u32,
    cursor_x: u32,
    cursor_y: u32,
    row_h: u32,
}

impl ShelfPacker {
    const fn new(atlas: [u32; 2], gutter: u32) -> Self {
        Self {
            atlas,
            gutter,
            cursor_x: 0,
            cursor_y: 0,
            row_h: 0,
        }
    }

    fn alloc(&mut self, cell: [u32; 2]) -> Option<[u32; 4]> {
        let [w, h] = cell;
        if w == 0 || h == 0 || w > self.atlas[0] || h > self.atlas[1] {
            return None;
        }
        if self.cursor_x + w > self.atlas[0] {
            self.cursor_x = 0;
            self.cursor_y = self
                .cursor_y
                .saturating_add(self.row_h)
                .saturating_add(self.gutter);
            self.row_h = 0;
        }
        if self.cursor_y + h > self.atlas[1] {
            return None;
        }
        let rect = [self.cursor_x, self.cursor_y, w, h];
        self.cursor_x = self.cursor_x.saturating_add(w).saturating_add(self.gutter);
        self.row_h = self.row_h.max(h);
        Some(rect)
    }

    fn paint_region(&self, page: OverlayPageId, rect: [u32; 4]) -> PaintRegion {
        let [ax, ay, aw, ah] = rect;
        PaintRegion {
            page: page.get(),
            layer: 0,
            ycocg: false,
            uv_q16: [
                uv_q16(ax, self.atlas[0]),
                uv_q16(ay, self.atlas[1]),
                uv_q16(ax + aw, self.atlas[0]),
                uv_q16(ay + ah, self.atlas[1]),
            ],
        }
    }
}

#[derive(Clone, Copy)]
struct PackedBlur {
    atlas_rect: [u32; 4],
    scale: f32,
    region: PaintRegion,
}

/// The atlas of the blurred layers, and where each of them is in it.
fn pack_blur_layers(
    layers: &[gemdota2_ui::draw::BlurLayer],
) -> ([u32; 2], Vec<Option<PackedBlur>>) {
    let layers = &layers[..layers.len().min(MAX_BLUR_REGIONS)];
    let cells: Vec<_> = layers
        .iter()
        .map(|layer| blur_atlas_cell(layer.bounds_q6, layer.sigma_q6))
        .collect();
    let sizes: Vec<_> = cells.iter().map(|cell| cell.size).collect();
    let (atlas, starts) = blur_atlas(&sizes);
    let packed = layers
        .iter()
        .zip(&cells)
        .zip(starts)
        .map(|((layer, cell), start)| {
            let [x, y] = start?;
            let [left, top, right, bottom] = layer.bounds_q6.map(i64::from);
            // Up to where the layer is drawn, which may be within the last texel.
            let uv = |start: u32, length_q6: i64, side: u32| {
                let parts = 64_i64 << cell.halvings;
                let end = i64::from(start) * parts + length_q6;
                let whole = i64::from(side) * parts;
                ((end * 65536 + whole / 2) / whole).clamp(0, 65536) as u32
            };
            Some(PackedBlur {
                atlas_rect: [x, y, cell.size[0], cell.size[1]],
                scale: 1.0 / (1_u32 << cell.halvings) as f32,
                region: PaintRegion {
                    page: OverlayPageId::BLUR.get(),
                    layer: 0,
                    ycocg: false,
                    uv_q16: [
                        uv(x, 0, atlas[0]),
                        uv(y, 0, atlas[1]),
                        uv(x, right - left, atlas[0]),
                        uv(y, bottom - top, atlas[1]),
                    ],
                },
            })
        });
    let packed = packed.collect();
    (atlas, packed)
}

fn build_blur_pass(
    layers: &[gemdota2_ui::draw::OverlayBlurLayer],
    atlas_size: [u32; 2],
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
            // Outer shadow insets are negative where the panel sticks out of its shadow.
            q.border = q.border.map(|v| libm::roundf(v as f32 * pack.scale) as i32);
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
            sigma_texels: layer.sigma_q6 as f32 / 64.0 * pack.scale,
            quad_range: [q_start, q_end],
        });
        resolved.push(Some(pack.region));
    }
    let pass = (!regions.is_empty()).then_some(BlurPass {
        target_page: OverlayPageId::BLUR,
        atlas_size,
        quads,
        clips,
        gradients,
        regions,
    });
    (pass, resolved)
}

struct PackedOffscreenScenes {
    scene_atlas_size: Option<[u32; 2]>,
    scene_panels: Vec<DetectedScenePanel>,
    scene_regions: BTreeMap<PanelId, PaintRegion>,
    particle_scenes: Vec<DetectedParticleScene>,
    particle_regions: BTreeMap<PanelId, PaintRegion>,
}

/// The scene panels of a frame in their atlas, each at the size it has on the screen. The atlas is as
/// large as usual if they fit that.
fn place_scene_panels(list: &DrawList) -> (ShelfPacker, BTreeMap<PanelId, [u32; 4]>) {
    let mut cells: Vec<(PanelId, [u32; 2])> = Vec::new();
    let layers = list.blur_layers().iter().flat_map(|layer| &layer.quads);
    for quad in list.quads().iter().chain(layers) {
        if let Source::Offscreen(OffscreenSource::ScenePanel { panel, .. }) = &quad.source
            && cells.len() < MAX_SCENE_PANELS
            && cells.iter().all(|(known, _)| known != panel)
        {
            let size = quad_size_q6(quad.corners);
            cells.push((*panel, scene_panel_atlas_cell(size, SCENE_PANEL_MAX_SIDE)));
        }
    }
    let place = |size| {
        let mut packer = ShelfPacker::new(size, SCENE_PANEL_GUTTER);
        let places = cells.iter();
        let places = places.filter_map(|&(panel, cell)| Some((panel, packer.alloc(cell)?)));
        let places: BTreeMap<_, _> = places.collect();
        (packer, places)
    };
    let usual = place(SCENE_PANEL_ATLAS_SIZE);
    if usual.1.len() == cells.len() {
        return usual;
    }
    let widest = cells.iter().map(|(_, cell)| cell[0]).max();
    let width = widest.unwrap_or(0).max(SCENE_PANEL_ATLAS_SIZE[0]);
    let (mut packer, places) = place([width, SCENE_PANEL_MAX_ATLAS_SIDE]);
    packer.atlas[1] = packer.cursor_y + packer.row_h;
    (packer, places)
}

/// The heroes whose films are on the screen, and the pictures that the client makes as it runs, as many
/// as there are slots for.
fn shown_films(list: &DrawList) -> Vec<Arc<str>> {
    let mut films: Vec<Arc<str>> = Vec::new();
    let layers = list.blur_layers().iter().flat_map(|layer| &layer.quads);
    for quad in list.quads().iter().chain(layers) {
        let painted = match &quad.source {
            Source::Offscreen(OffscreenSource::Film { hero: name })
            | Source::Image(ImageSource::Live(name)) => Some(name),
            _ => None,
        };
        let mask = quad
            .opacity_mask
            .as_ref()
            .and_then(|mask| match &mask.source {
                ImageSource::Live(name) => Some(name),
                _ => None,
            });
        for name in painted.into_iter().chain(mask) {
            if films.len() < MAX_FILMS && !films.contains(name) {
                films.push(Arc::clone(name));
            }
        }
    }
    films
}

fn pack_scene_and_particle_panels(
    list: &DrawList,
    available: OffscreenAvailability,
) -> PackedOffscreenScenes {
    let (scene_packer, scene_places) = place_scene_panels(list);
    let mut particle_packer = ShelfPacker::new(SCENE_PANEL_ATLAS_SIZE, SCENE_PANEL_GUTTER);
    let mut scene_panels = Vec::new();
    let mut scene_regions = BTreeMap::new();
    let mut particle_scenes = Vec::new();
    let mut particle_regions = BTreeMap::new();

    for q in list
        .quads()
        .iter()
        .chain(list.blur_layers().iter().flat_map(|l| l.quads.iter()))
    {
        match &q.source {
            Source::Offscreen(OffscreenSource::ScenePanel { panel, kind, attrs })
                if available.scene_panel =>
            {
                let id = *panel;
                if scene_regions.contains_key(&id) {
                    continue;
                }
                if let Some(&rect) = scene_places.get(&id) {
                    let region = scene_packer.paint_region(OverlayPageId::SCENE_PORTRAIT, rect);
                    scene_regions.insert(id, region);
                    scene_panels.push(DetectedScenePanel {
                        doc_id: id.document().get(),
                        panel_id: id.slot(),
                        kind: kind.to_string(),
                        attrs: attrs.clone(),
                        atlas_rect: rect,
                        aspect: quad_aspect(q.corners),
                    });
                }
            }
            Source::Offscreen(OffscreenSource::ParticleScene {
                panel,
                particle,
                attrs,
            }) if available.particle_scene
                && q.tint[3] > 0
                && (particle.is_some() || attrs.map.is_some()) =>
            {
                let id = *panel;
                if particle_regions.contains_key(&id)
                    || particle_scenes.len() >= MAX_PARTICLE_SCENES
                {
                    continue;
                }
                let size = quad_size_q6(q.corners);
                let cell = scene_panel_atlas_cell(size, SCENE_PANEL_MAX_CELL_SIDE);
                if let Some(rect) = particle_packer.alloc(cell) {
                    let region = particle_packer.paint_region(OverlayPageId::SCENE_PARTICLE, rect);
                    particle_regions.insert(id, region);
                    particle_scenes.push(DetectedParticleScene {
                        doc_id: id.document().get(),
                        panel_id: id.slot(),
                        particle: particle.as_deref().map(str::to_owned),
                        attrs: attrs.clone(),
                        atlas_rect: rect,
                        aspect: quad_aspect(q.corners),
                    });
                }
            }
            _ => {}
        }
    }

    let atlas = scene_packer.atlas;
    PackedOffscreenScenes {
        scene_atlas_size: (atlas != SCENE_PANEL_ATLAS_SIZE).then_some(atlas),
        scene_panels,
        scene_regions,
        particle_scenes,
        particle_regions,
    }
}

pub fn bind_hud_snapshot(
    hud: &mut MatchHud,
    app: &ClientApp<Session>,
    snap: &MatchSnapshot<'_>,
) -> Result<(), ClientError> {
    let quotes = app.quotes_for(snap);
    hud.bind(snap, quotes)?;
    Ok(())
}

fn hash_scene_panel_attrs(h: &mut blake3::Hasher, attrs: &ScenePanelAttrs) {
    if let Some(u) = &attrs.unit {
        h.update(&[1]);
        h.update(&(u.len() as u64).to_le_bytes());
        h.update(u.as_bytes());
    } else {
        h.update(&[0]);
    }
    if let Some(m) = &attrs.map {
        h.update(&[1]);
        h.update(&(m.len() as u64).to_le_bytes());
        h.update(m.as_bytes());
    } else {
        h.update(&[0]);
    }
    if let Some(c) = &attrs.camera_name {
        h.update(&[1]);
        h.update(&(c.len() as u64).to_le_bytes());
        h.update(c.as_bytes());
    } else {
        h.update(&[0]);
    }
    if let Some(o) = attrs.camera_origin_q6 {
        h.update(&[1]);
        for c in o {
            h.update(&c.to_le_bytes());
        }
    } else {
        h.update(&[0]);
    }
    if let Some(l) = attrs.look_at_q6 {
        h.update(&[1]);
        for c in l {
            h.update(&c.to_le_bytes());
        }
    } else {
        h.update(&[0]);
    }
    if let Some(f) = attrs.fov_q6 {
        h.update(&[1]);
        h.update(&f.to_le_bytes());
    } else {
        h.update(&[0]);
    }
    let sq = match attrs.square_pixels {
        None => 0_u8,
        Some(false) => 1_u8,
        Some(true) => 2_u8,
    };
    h.update(&[sq, u8::from(attrs.particle_only), u8::from(attrs.full_body)]);
    h.update(&attrs.yaw_q6.to_le_bytes());
    h.update(&(attrs.started.len() as u64).to_le_bytes());
    for entity in &attrs.started {
        h.update(&(entity.len() as u64).to_le_bytes());
        h.update(entity.as_bytes());
    }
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
                for part in key.shadow.map(ShadowMask::parts).into_iter().flatten() {
                    h.update(&part.to_le_bytes());
                }
                h.update(&cluster.to_le_bytes());
            }
            Source::Offscreen(OffscreenSource::LayerBlur { layer }) => {
                h.update(&[7]);
                h.update(&layer.to_le_bytes());
            }
            Source::Offscreen(OffscreenSource::ScenePanel { panel, kind, attrs }) => {
                h.update(&[8]);
                h.update(&panel.slot().to_le_bytes());
                h.update(&(kind.len() as u64).to_le_bytes());
                h.update(kind.as_bytes());
                hash_scene_panel_attrs(&mut h, attrs);
            }
            Source::Offscreen(OffscreenSource::ParticleScene {
                panel,
                particle,
                attrs,
            }) => {
                h.update(&[9]);
                h.update(&panel.slot().to_le_bytes());
                if let Some(p) = particle {
                    h.update(&[1]);
                    h.update(&(p.len() as u64).to_le_bytes());
                    h.update(p.as_bytes());
                } else {
                    h.update(&[0]);
                }
                hash_scene_panel_attrs(&mut h, attrs);
            }
            Source::Image(ImageSource::Live(name)) => {
                h.update(&[11]);
                h.update(&(name.len() as u64).to_le_bytes());
                h.update(name.as_bytes());
            }
            Source::Offscreen(OffscreenSource::Film { hero }) => {
                h.update(&[10]);
                h.update(&(hero.len() as u64).to_le_bytes());
                h.update(hero.as_bytes());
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
        if let Some(mask) = &q.opacity_mask {
            h.update(&[1, u8::from(mask.modulate_rgba)]);
            match &mask.source {
                ImageSource::Texture(id) => {
                    h.update(&[0]);
                    h.update(&id.get().to_le_bytes());
                }
                ImageSource::Stock(path) => {
                    h.update(&[1]);
                    h.update(&(path.len() as u64).to_le_bytes());
                    h.update(path.as_bytes());
                }
                ImageSource::Live(name) => {
                    h.update(&[2]);
                    h.update(&(name.len() as u64).to_le_bytes());
                    h.update(name.as_bytes());
                }
            }
            for u in mask.uv_q16 {
                h.update(&u.to_le_bytes());
            }
            h.update(&mask.strength.raw().to_le_bytes());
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
        h.update(&layer.sigma_q6.to_le_bytes());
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
