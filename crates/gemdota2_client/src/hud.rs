//! Mode-blind Panorama HUD stage, retained `UiSurface`, and canonical `DrawList` hashing.
use crate::{ClientError, hydrate::panorama_image_path};
use gemdota2_draw::{OverlayFrame, ResidencyKey, overlay::Publication};
use gemdota2_engine::api::{ClientApp, MatchHud, MatchSnapshot, OverlayCut, PaintRegion, Panorama};
use gemdota2_feed::Session;
use gemdota2_gpu_types::overlay::{BlendMode, OverlayGradient, ShadowMode};
use gemdota2_ui::{
    ImageSource, Ui, Viewport,
    draw::{DrawList, Op, Source},
};
use std::collections::BTreeMap;

pub const GLYPH_ATLAS_SIDE: u32 = 512;
pub const DEFAULT_OVERLAY_CAPACITY: u32 = 4096;

/// Retained Panorama document -> `gemdota2_draw::overlay::Publication` converter
/// shared across HUD and Menu/Selection screens.
pub struct UiSurface {
    list: DrawList,
    adapter: Panorama,
    raw: OverlayCut,
    pub publication: Publication,
    pub paths: Vec<String>,
    pub texture_regions: Vec<Option<PaintRegion>>,
    pub regions: BTreeMap<String, PaintRegion>,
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
            texture_regions: Vec::new(),
            regions,
        })
    }

    pub fn invalidate(&mut self, ui: &Ui) -> Result<(), String> {
        self.list = ui.draw_list();
        self.adapter = Panorama::new(&self.list, GLYPH_ATLAS_SIDE).map_err(|e| e.to_string())?;
        self.publication = Publication::default();
        Ok(())
    }

    pub fn refresh(&mut self, ui: &Ui) -> Result<(), String> {
        self.list.refresh(ui);
        let paths = &self.paths;
        let texture_regions = &self.texture_regions;
        let regions = &self.regions;
        self.adapter
            .refresh(&mut self.raw, &self.list, |source| match source {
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
                _ => None,
            })
            .map_err(|e| e.to_string())?;
        self.publication
            .update(self.raw.summary(), self.raw.masks(), self.raw.ranges());
        Ok(())
    }

    #[must_use]
    pub fn draw_list(&self) -> &DrawList {
        &self.list
    }

    #[must_use]
    pub fn overlay_frame(&self) -> OverlayFrame {
        self.publication.overlay_frame(hash_draw_list(&self.list))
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

    pub fn refresh_surface(&mut self) -> Result<Option<OverlayFrame>, ClientError> {
        let Some((hud, surface)) = &mut self.hud else {
            return Ok(None);
        };
        surface.refresh(hud.ui()).map_err(ClientError::Ui)?;
        Ok(Some(surface.overlay_frame()))
    }

    pub fn bind_and_refresh(
        &mut self,
        app: &ClientApp<Session>,
        snap: &MatchSnapshot<'_>,
    ) -> Result<Option<OverlayFrame>, ClientError> {
        if !self.bind_snapshot(app, snap)? {
            return Ok(None);
        }
        self.refresh_surface()
    }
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

/// Canonical BLAKE3 digest of a `gemdota2_ui::draw::DrawList` (ops, clips, quads, glyph keys, text).
#[must_use]
pub fn hash_draw_list(list: &DrawList) -> ResidencyKey {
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
                h.update(&[2]);
                h.update(&id.get().to_le_bytes());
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
    ResidencyKey(*h.finalize().as_bytes())
}
