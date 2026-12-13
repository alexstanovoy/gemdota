//! Resident actor pose/pick cache (base body + bone-merged wearables) and retained
//! Panorama UI publication bridge.
use crate::pack::{MountedPack, panorama_image_path};
use bota_proto::{Fixed, UnitTemplateId};
use gemdota2_anim::{Age, BoneMatrices, BonePose, PoseInputs, PoseSampler, SequenceGraph};
use gemdota2_assets::{Appearance, AssetState, Assets, Pack};
use gemdota2_engine::api::{
    MatchHud, OverlayCut, PaintRegion, Panorama, PickMesh, SelectionScreen, UnitSample, WorldFrame,
};
use gemdota2_render::{Bone, ModelId, Upload, panorama::Publication};
use gemdota2_ui::{
    ImageSource,
    draw::{DrawList, Source},
};
use std::collections::BTreeMap;

pub(crate) const GLYPH_ATLAS_SIDE: u32 = 512;
pub(crate) const DEFAULT_OVERLAY_CAPACITY: u32 = 4096;

/// One bone-merged wearable equipment model attached to a base actor.
pub(crate) struct WearablePart {
    pub model_id: ModelId,
    pub bone_merge: Vec<Option<u16>>,
    pub palette: Vec<Bone>,
}

/// Resident CPU animation rig + pick hitboxes + GPU model pool (base + wearables).
pub(crate) struct ActorEntry {
    pub model_id: ModelId,
    pub scale: f32,
    pub graph: SequenceGraph,
    pub local: Vec<BonePose>,
    pub matrices: BoneMatrices,
    pub pick_mesh: Option<PickMesh>,
    pub palette: Vec<Bone>,
    pub wearables: Vec<WearablePart>,
}

impl ActorEntry {
    pub fn evaluate_pose(&mut self, unit: &UnitSample<'_>, frame: &WorldFrame<'_>) -> &[BonePose] {
        let mut sampler = PoseSampler::new(&self.graph);
        let inputs = PoseInputs::new(&self.graph);
        let bracket = unit.bracket();
        let moving = bracket[0].xy != bracket[1].xy;

        let chosen = if let Some(windup) = frame.windup(unit.observation().id) {
            pick_activity(&self.graph, &["ACT_DOTA_CAST_ABILITY_1", "ACT_DOTA_ATTACK"])
                .map(|seq| (seq, windup.age, false))
        } else {
            let age_micros = frame.game_time().micros().unsigned_abs();
            let names: &[&str] = if moving {
                &["ACT_DOTA_RUN", "ACT_DOTA_IDLE"]
            } else {
                &["ACT_DOTA_IDLE"]
            };
            Age::from_micros(age_micros)
                .and_then(|age| pick_activity(&self.graph, names).map(|seq| (seq, age, true)))
        };

        if let Some((seq, span, looping)) = chosen
            && let Some(duration) = self.graph.duration(seq, &inputs)
        {
            let cycle = span.cycle(duration, looping);
            let _ = sampler.layer(seq, cycle, gemdota2_anim::Weight::ONE, &inputs);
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
            for wearable in &mut self.wearables {
                wearable.palette.clear();
                for mapped in &wearable.bone_merge {
                    let bone = mapped
                        .and_then(|idx| self.palette.get(usize::from(idx)).copied())
                        .unwrap_or(Bone::IDENTITY);
                    wearable.palette.push(bone);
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

/// Builds resident actor pools from a `MountedPack` for all visible unit templates
/// (works identically for Live and Replay sessions, respecting `max_buckets`).
pub(crate) fn build_actors_from_pack<'a>(
    upload: &mut Upload<'a>,
    mounted: &'a MountedPack,
    frame: &WorldFrame<'_>,
    max_buckets: usize,
) -> BTreeMap<UnitTemplateId, ActorEntry> {
    let mut actors = BTreeMap::new();
    // Stage hero templates first so heroes (and wearables) always fit before creeps/structures.
    for heroes_only in [true, false] {
        for unit in frame.units() {
            if (unit.observation().hero.is_some()) != heroes_only {
                continue;
            }
            let Some(template) = unit.observation().template else {
                continue;
            };
            if actors.contains_key(&template) {
                continue;
            }
            if upload.bucket_count() >= max_buckets {
                break;
            }
            let Some(key_name) = template.key() else {
                continue;
            };
            let Some(appearance) = mounted.appearance_for(key_name) else {
                continue;
            };
            if let Some(entry) = build_single_actor(
                upload,
                &mounted.pack,
                &mounted.assets,
                template,
                appearance,
                max_buckets,
            ) {
                actors.insert(template, entry);
            }
        }
    }
    actors
}

/// Builds resident actor pools from `ClientApp`'s mounted pack (legacy live path).
pub(crate) fn build_actors_from_app<'a>(
    upload: &mut Upload<'a>,
    app: &'a gemdota2_engine::api::ClientApp<gemdota2_feed::Session>,
    frame: &WorldFrame<'_>,
    max_buckets: usize,
) -> BTreeMap<UnitTemplateId, ActorEntry> {
    let mut actors = BTreeMap::new();
    let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
        return actors;
    };
    for unit in frame.units() {
        let Some(template) = unit.observation().template else {
            continue;
        };
        if actors.contains_key(&template) {
            continue;
        }
        if upload.bucket_count() >= max_buckets {
            break;
        }
        let Ok(art) = app.appearance(&unit) else {
            continue;
        };
        if let Some(entry) =
            build_single_actor(upload, pack, assets, template, art.appearance, max_buckets)
        {
            actors.insert(template, entry);
        }
    }
    actors
}

fn build_single_actor<'a>(
    upload: &mut Upload<'a>,
    pack: &'a Pack,
    assets: &'a Assets,
    template: UnitTemplateId,
    appearance: &'a Appearance,
    max_buckets: usize,
) -> Option<ActorEntry> {
    let model_key = pack.key(appearance.base.model)?;
    let AssetState::Ready(model) = assets.get(model_key) else {
        return None;
    };
    let source_key = pack.key(model.source)?;
    let AssetState::Ready(source) = assets.get(source_key) else {
        return None;
    };
    let lod = model.levels().next()?;
    let capacity = if appearance.hero.is_some() { 4 } else { 32 };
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
    let local = graph.bind_pose().to_vec();
    let matrices = BoneMatrices::new(&graph);
    let palette = vec![Bone::IDENTITY; model.bones.len()];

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
                    let w_palette = vec![Bone::IDENTITY; w_model.bones.len()];
                    wearables.push(WearablePart {
                        model_id: w_id,
                        bone_merge: merge,
                        palette: w_palette,
                    });
                }
            }
        }
    }

    Some(ActorEntry {
        model_id,
        scale: appearance.scale.q16() as f32 / 65536.0,
        graph,
        local,
        matrices,
        pick_mesh,
        palette,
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
