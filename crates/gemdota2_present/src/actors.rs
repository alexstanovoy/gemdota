//! Resident actor rigs (shared per `UnitTemplateId`) and independent per-entity
//! live poses (keyed by `EntityId`), plus the retained Panorama UI publication bridge.
use crate::pack::panorama_image_path;
use bota_proto::{Fixed, UnitTemplateId};
use gemdota2_anim::{Age, BoneMatrices, BonePose, PoseInputs, PoseSampler, SequenceGraph};
use gemdota2_assets::{Appearance, AssetState, Assets, Pack};
use gemdota2_engine::api::{
    ClientApp, MatchHud, OverlayCut, PaintRegion, Panorama, PickMesh, SelectionScreen, UnitSample,
    WorldFrame,
};
use gemdota2_feed::Session;
use gemdota2_render::{Bone, ModelId, Upload, panorama::Publication};
use gemdota2_ui::{
    ImageSource,
    draw::{DrawList, Source},
};
use std::collections::BTreeMap;

pub(crate) const GLYPH_ATLAS_SIDE: u32 = 512;
pub(crate) const DEFAULT_OVERLAY_CAPACITY: u32 = 4096;

/// One bone-merged wearable equipment rig attached to a base `ActorRig`.
pub(crate) struct WearableRig {
    pub model_id: ModelId,
    pub bone_merge: Vec<Option<u16>>,
}

/// Shared, immutable-topology animation rig + pick hitboxes + GPU model pool per `UnitTemplateId`.
pub(crate) struct ActorRig {
    pub model_id: ModelId,
    pub scale: f32,
    pub graph: SequenceGraph,
    pub bone_count: usize,
    pub pick_mesh: Option<PickMesh>,
    pub wearables: Vec<WearableRig>,
}

/// Per-entity live pose and skinning palette over a shared `ActorRig`.
/// Keyed by `EntityId` so creeps, illusions, and same-hero units never clobber each other.
pub(crate) struct ActorPose {
    pub template: UnitTemplateId,
    pub local: Vec<BonePose>,
    pub matrices: BoneMatrices,
    pub palette: Vec<Bone>,
    pub wearable_palettes: Vec<Vec<Bone>>,
}

impl ActorPose {
    pub fn new(template: UnitTemplateId, rig: &ActorRig) -> Self {
        let local = rig.graph.bind_pose().to_vec();
        let matrices = BoneMatrices::new(&rig.graph);
        let palette = vec![Bone::IDENTITY; rig.bone_count];
        let wearable_palettes = rig
            .wearables
            .iter()
            .map(|w| vec![Bone::IDENTITY; w.bone_merge.len()])
            .collect();
        Self {
            template,
            local,
            matrices,
            palette,
            wearable_palettes,
        }
    }

    pub fn evaluate(
        &mut self,
        rig: &ActorRig,
        unit: &UnitSample<'_>,
        frame: &WorldFrame<'_>,
    ) -> &[BonePose] {
        let mut sampler = PoseSampler::new(&rig.graph);
        let inputs = PoseInputs::new(&rig.graph);
        let bracket = unit.bracket();
        let moving = bracket[0].xy != bracket[1].xy;

        let chosen = if let Some(windup) = frame.windup(unit.observation().id) {
            pick_activity(&rig.graph, &["ACT_DOTA_CAST_ABILITY_1", "ACT_DOTA_ATTACK"])
                .map(|seq| (seq, windup.age, false))
        } else {
            let age_micros = frame.game_time().micros().unsigned_abs();
            let names: &[&str] = if moving {
                &["ACT_DOTA_RUN", "ACT_DOTA_IDLE"]
            } else {
                &["ACT_DOTA_IDLE"]
            };
            Age::from_micros(age_micros)
                .and_then(|age| pick_activity(&rig.graph, names).map(|seq| (seq, age, true)))
        };

        if let Some((seq, span, looping)) = chosen
            && let Some(duration) = rig.graph.duration(seq, &inputs)
        {
            let cycle = span.cycle(duration, looping);
            if sampler
                .layer(seq, cycle, gemdota2_anim::Weight::ONE, &inputs)
                .is_err()
            {
                // Fall back to bind pose if sequence layering fails for this graph.
            }
        }
        self.local.clear();
        self.local.extend_from_slice(sampler.local());
        &self.local
    }

    pub fn update_palette(&mut self, rig: &ActorRig) {
        if self.matrices.solve(&rig.graph, &self.local).is_ok() {
            self.palette.clear();
            for m in self.matrices.palette() {
                if let Ok(bone) = Bone::from_columns(m.to_cols_array_2d()) {
                    self.palette.push(bone);
                } else {
                    self.palette.push(Bone::IDENTITY);
                }
            }
            for (wearable, palette) in rig.wearables.iter().zip(&mut self.wearable_palettes) {
                palette.clear();
                for mapped in &wearable.bone_merge {
                    let bone = mapped
                        .and_then(|idx| self.palette.get(usize::from(idx)).copied())
                        .unwrap_or(Bone::IDENTITY);
                    palette.push(bone);
                }
            }
        }
    }
}

fn pick_activity(graph: &SequenceGraph, names: &[&str]) -> Option<gemdota2_anim::SequenceId> {
    for &name in names {
        if let Some(act) = graph.activity(name)
            && let Some(variants) = graph.variants(act)
            && let Some(first) = variants
                .iter()
                .find(|v| v.required.is_empty())
                .or_else(|| variants.first())
        {
            return Some(first.sequence);
        }
    }
    None
}

/// Build shared `ActorRig` pools directly from `ClientApp`'s single resident pack
/// for all visible unit templates, respecting `max_buckets`.
pub(crate) fn build_actor_rigs<'a>(
    upload: &mut Upload<'a>,
    app: &'a ClientApp<Session>,
    frame: &WorldFrame<'_>,
    max_buckets: usize,
) -> BTreeMap<UnitTemplateId, ActorRig> {
    let mut rigs = BTreeMap::new();
    let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
        return rigs;
    };
    // Stage hero templates first so heroes (and wearables) always fit before creeps/structures.
    for heroes_only in [true, false] {
        for unit in frame.units() {
            if (unit.observation().hero.is_some()) != heroes_only {
                continue;
            }
            let Some(template) = unit.observation().template else {
                continue;
            };
            if rigs.contains_key(&template) {
                continue;
            }
            if upload.bucket_count() >= max_buckets {
                break;
            }
            let appearance = template
                .key()
                .and_then(|key| app.appearance_by_name(key))
                .or_else(|| app.appearance(&unit).ok().map(|art| art.appearance));
            let Some(appearance) = appearance else {
                continue;
            };
            if let Some(rig) =
                build_single_rig(upload, pack, assets, template, appearance, max_buckets)
            {
                rigs.insert(template, rig);
            }
        }
    }
    rigs
}

fn build_single_rig<'a>(
    upload: &mut Upload<'a>,
    pack: &'a Pack,
    assets: &'a Assets,
    template: UnitTemplateId,
    appearance: &'a Appearance,
    max_buckets: usize,
) -> Option<ActorRig> {
    let model_key = pack.key(appearance.base.model)?;
    let AssetState::Ready(model) = assets.get(model_key) else {
        return None;
    };
    let source_key = pack.key(model.source?)?;
    let AssetState::Ready(source) = assets.get(source_key) else {
        return None;
    };
    let lod = model.levels().next()?;
    let capacity = if appearance.hero.is_some() { 8 } else { 64 };
    let model_id = upload
        .model(
            model,
            lod,
            model.default_mask,
            usize::from(appearance.base.skin),
            capacity,
        )
        .ok()?;
    let resource = heatel::Resource::parse(&source.bytes).ok()?;
    let graph = SequenceGraph::read(&resource).ok()?;
    let scale_q16 = appearance.scale.q16();
    let pick_mesh = PickMesh::from_model(
        template,
        scale_q16,
        model,
        &graph,
        lod,
        model.default_mask,
        "default",
    )
    .or_else(|_| {
        PickMesh::from_model(
            template,
            scale_q16,
            model,
            &graph,
            lod,
            model.default_mask,
            "select_low",
        )
    })
    .ok();

    let mut wearables = Vec::new();
    if appearance.hero.is_some() {
        for item in &appearance.equipment {
            for part in item.wearable.iter().chain(&item.additional) {
                if upload.bucket_count() + 4 >= max_buckets {
                    break;
                }
                let Some(w_key) = pack.key(part.model) else {
                    continue;
                };
                let AssetState::Ready(w_model) = assets.get(w_key) else {
                    continue;
                };
                let Some(w_lod) = w_model.levels().next() else {
                    continue;
                };
                if let Ok(w_id) = upload.model(
                    w_model,
                    w_lod,
                    w_model.default_mask,
                    usize::from(part.skin),
                    capacity,
                ) {
                    let merge = if part.bone_merge.is_empty() {
                        vec![None; w_model.bones.len()]
                    } else {
                        part.bone_merge.clone()
                    };
                    wearables.push(WearableRig {
                        model_id: w_id,
                        bone_merge: merge,
                    });
                }
            }
        }
    }

    Some(ActorRig {
        model_id,
        scale: appearance.scale.q16() as f32 / 65536.0,
        graph,
        bone_count: model.bones.len(),
        pick_mesh,
        wearables,
    })
}

/// Retained Panorama document -> `Publication` converter shared across HUD and Selection screens.
pub(crate) struct UiSurface {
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
            texture_regions: Vec::new(),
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
