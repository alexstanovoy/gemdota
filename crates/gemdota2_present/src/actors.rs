//! Resident actor pose/pick cache and retained Panorama UI publication bridge.
use bota_proto::{Fixed, UnitTemplateId};
use gemdota2_anim::{BoneMatrices, BonePose, PoseInputs, PoseSampler, SequenceGraph};
use gemdota2_engine::api::{
    MatchHud, OverlayCut, PaintRegion, Panorama, PickMesh, SelectionScreen, UnitSample, WorldFrame,
};
use gemdota2_render::{
    Bone, ModelId, Upload,
    panorama::Publication,
};
use gemdota2_ui::{
    ImageSource,
    draw::{DrawList, Source},
};
use std::collections::BTreeMap;

pub(crate) const GLYPH_ATLAS_SIDE: u32 = 512;
pub(crate) const DEFAULT_OVERLAY_CAPACITY: u32 = 4096;

/// Resident CPU animation rig + pick hitboxes + GPU model pool for one template.
pub(crate) struct ActorEntry {
    pub model_id: ModelId,
    pub scale: f32,
    pub graph: SequenceGraph,
    pub local: Vec<BonePose>,
    pub matrices: BoneMatrices,
    pub pick_mesh: Option<PickMesh>,
    pub palette: Vec<Bone>,
}

impl ActorEntry {
    pub fn evaluate_pose(&mut self, unit: &UnitSample<'_>, frame: &WorldFrame<'_>) -> &[BonePose] {
        let mut sampler = PoseSampler::new(&self.graph);
        let inputs = PoseInputs::new(&self.graph);
        if let Some(windup) = frame.windup(unit.observation().id)
            && let Some(act) = self.graph.activity("ACT_DOTA_CAST_ABILITY_1")
            && let Some(variants) = self.graph.variants(act)
            && let Some(first) = variants.first()
            && let Some(duration) = self.graph.duration(first.sequence, &inputs)
        {
            let cycle = windup.age.cycle(duration, false);
            let _ = sampler.layer(first.sequence, cycle, gemdota2_anim::Weight::ONE, &inputs);
        }
        self.local.clear();
        self.local.extend_from_slice(sampler.local());
        &self.local
    }

    pub fn update_palette(&mut self) {
        if self.matrices.solve(&self.graph, &self.local).is_ok() {
            self.palette.clear();
            for m in self.matrices.palette() {
                if let Ok(bone) = Bone::from_columns(m.to_cols_array_2d()) {
                    self.palette.push(bone);
                } else {
                    self.palette.push(Bone::IDENTITY);
                }
            }
        }
    }
}

/// Builds resident actor pools from the currently mounted pack and visible templates.
pub(crate) fn build_actors<'a>(
    upload: &mut Upload<'a>,
    app: &'a gemdota2_engine::api::ClientApp<gemdota2_feed::Session>,
    frame: &WorldFrame<'_>,
) -> BTreeMap<UnitTemplateId, ActorEntry> {
    let mut actors = BTreeMap::new();
    for unit in frame.units() {
        let Some(template) = unit.observation().template else {
            continue;
        };
        if actors.contains_key(&template) {
            continue;
        }
        let Ok(art) = app.appearance(&unit) else {
            continue;
        };
        let Some(lod) = art.model.levels().next() else {
            continue;
        };
        let Ok(model_id) = upload.model(
            art.model,
            lod,
            art.model.default_mask,
            usize::from(art.appearance.base.skin),
            16,
        ) else {
            continue;
        };
        let Ok(resource) = heatel::Resource::parse(&art.source.bytes) else {
            continue;
        };
        let Ok(graph) = SequenceGraph::read(&resource) else {
            continue;
        };
        let pick_mesh = art
            .pick_mesh(&graph, lod, art.model.default_mask, "default")
            .ok();
        let local = graph.bind_pose().to_vec();
        let matrices = BoneMatrices::new(&graph);
        let palette = vec![Bone::IDENTITY; art.model.bones.len()];
        actors.insert(
            template,
            ActorEntry {
                model_id,
                scale: art.appearance.scale.q16() as f32 / 65536.0,
                graph,
                local,
                matrices,
                pick_mesh,
                palette,
            },
        );
    }
    actors
}

/// Retained Panorama document -> `Publication` converter shared across HUD and Selection screens.
pub(crate) struct UiSurface {
    list: DrawList,
    adapter: Panorama,
    raw: OverlayCut,
    pub publication: Publication,
    pub paths: Vec<String>,
    pub regions: BTreeMap<String, PaintRegion>,
}

impl UiSurface {
    pub fn new(
        ui: &gemdota2_ui::Ui,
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
            regions,
        })
    }

    pub fn invalidate(&mut self, ui: &gemdota2_ui::Ui) -> Result<(), String> {
        self.list = ui.draw_list();
        self.adapter = Panorama::new(&self.list, GLYPH_ATLAS_SIDE).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn refresh(&mut self, ui: &gemdota2_ui::Ui) -> Result<(), String> {
        self.list.refresh(ui);
        let paths = &self.paths;
        let regions = &self.regions;
        self.adapter
            .refresh(&mut self.raw, &self.list, |source| match source {
                Source::Gradient(expr) => regions.get(expr.as_ref()).copied(),
                Source::Image(ImageSource::Texture(id)) => paths
                    .get((id.get() as usize).saturating_sub(1))
                    .and_then(|p| regions.get(p).copied()),
                Source::Image(ImageSource::Stock(path)) => regions.get(path.as_ref()).copied(),
                _ => None,
            })
            .map_err(|e| e.to_string())?;
        self.publication.update(
            self.raw.side(),
            self.raw.length,
            self.raw.complex_clips,
            &self.raw.missing,
            self.raw.clips(),
            self.raw.clips_changed(),
            self.raw.masks(),
            self.raw.ranges(),
        );
        Ok(())
    }
}

/// Active UI documents owned by the shared presenter.
#[derive(Default)]
pub(crate) struct UiStage {
    pub hud: Option<(MatchHud, UiSurface)>,
    pub selection: Option<(SelectionScreen, UiSurface)>,
}

/// Convert fixed-point Q16.16 Z height to raw integer coordinate.
pub(crate) fn height_q16(height: Fixed) -> i32 {
    height.raw
}
