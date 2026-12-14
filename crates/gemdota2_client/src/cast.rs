//! Resident per-`UnitTemplateId` animation rigs and independent `EntityId`-keyed live poses.
//! Pure CPU: zero `wgpu`, zero `heatel` (delegates graph decoding strictly to `hydrate`).
use crate::hydrate::{self, Hydrated};
use dotaoss_proto::{EntityId, Fixed, SlotId, UnitTemplateId};
use gemdota2_anim::{Age, BoneMatrices, BonePose, PoseInputs, PoseSampler, SequenceGraph};
use gemdota2_assets::{Appearance, AssetKey, AssetState, Assets, Link, Model, Pack};
use gemdota2_draw::{
    ActorDraw, Bone, DrawKey, DrawPass, Instance, ResidencyKey, Transform as DrawTransform,
};
use gemdota2_engine::api::{ClientApp, PickMesh, Picker, TerrainGrid, UnitSample, WorldFrame};
use gemdota2_feed::Session;
use gemdota2_gpu_types::{InstanceKey, Transform as BracketTransform};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Fixed per-model GPU instance pool capacity for heroes (including illusions/clones).
pub const HERO_MODEL_POOL_CAPACITY: usize = 8;

/// Fixed per-model GPU instance pool capacity for non-hero units (creeps, structures, summons).
pub const UNIT_MODEL_POOL_CAPACITY: usize = 64;

/// One bone-merged wearable equipment specification attached to a base `ActorRig`.
pub struct WearableSpec {
    pub model: Link<Model>,
    pub skin: u16,
    pub bone_merge: Vec<Option<u16>>,
}

/// Cooked `scripts/npc/portraits.txt` 3D camera, lighting, and background parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortraitSpec {
    pub position: [f32; 3],
    pub angles: [f32; 3],
    pub fov: f32,
    pub far: f32,
    pub light_angles: [f32; 3],
    pub light_color: [f32; 3],
    pub light_scale: f32,
    pub ambient_color: [f32; 3],
    pub ambient_scale: f32,
    pub background_tint: Option<[f32; 3]>,
}

/// Resolved live actor instance targeted by the Match HUD 3D `<DOTAPortrait>` / `<DOTAScenePanel>`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortraitActor {
    pub actor_key: InstanceKey,
    pub model_key: ResidencyKey,
    pub bracket: [BracketTransform; 2],
    pub z_q16: i32,
    pub scale: f32,
    pub spec: Option<PortraitSpec>,
}

/// Shared, immutable-topology CPU animation rig + pick hitboxes per `UnitTemplateId`.
pub struct ActorRig {
    pub appearance_key: Option<AssetKey<Appearance>>,
    pub model: Link<Model>,
    pub skin: u16,
    pub is_hero: bool,
    pub scale: f32,
    pub graph: Arc<SequenceGraph>,
    pub bone_count: usize,
    pub pick_mesh: Option<PickMesh>,
    pub wearables: Vec<WearableSpec>,
    pub portrait: Option<PortraitSpec>,
}

/// Per-entity live pose and skinning palette over a shared `ActorRig`.
/// Keyed by `EntityId` so creeps, illusions, and same-hero units never clobber each other.
pub struct ActorPose {
    pub template: UnitTemplateId,
    pub local: Vec<BonePose>,
    pub matrices: BoneMatrices,
    pub palette: Vec<Bone>,
    pub wearable_palettes: Vec<Vec<Bone>>,
}

impl ActorPose {
    #[must_use]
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
        pose_errors: &mut u64,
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
                *pose_errors = pose_errors.saturating_add(1);
            }
        }
        self.local.clear();
        self.local.extend_from_slice(sampler.local());
        &self.local
    }

    pub fn update_palette(&mut self, rig: &ActorRig, pose_errors: &mut u64) {
        if self.matrices.solve(&rig.graph, &self.local).is_err() {
            *pose_errors = pose_errors.saturating_add(1);
            return;
        }
        self.palette.clear();
        for m in self.matrices.palette() {
            if let Ok(bone) = Bone::from_columns(m.to_cols_array_2d()) {
                self.palette.push(bone);
            } else {
                *pose_errors = pose_errors.saturating_add(1);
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

/// CPU actor stage owning shared per-template `ActorRig`s and `EntityId`-keyed `ActorPose`s.
#[derive(Default)]
pub struct Cast {
    rigs: BTreeMap<UnitTemplateId, ActorRig>,
    poses: BTreeMap<EntityId, ActorPose>,
    attempted_templates: BTreeSet<UnitTemplateId>,
    last_residency_version: u64,
    actors_capped: u64,
    pose_errors: u64,
    pick_errors: u64,
}

impl Cast {
    pub fn reset(&mut self) {
        self.rigs.clear();
        self.poses.clear();
        self.attempted_templates.clear();
        self.last_residency_version = 0;
        self.actors_capped = 0;
        self.pose_errors = 0;
        self.pick_errors = 0;
    }

    #[must_use]
    pub fn actors_capped(&self) -> u64 {
        self.actors_capped
    }

    #[must_use]
    pub fn pose_errors(&self) -> u64 {
        self.pose_errors
    }

    #[must_use]
    pub fn pick_errors(&self) -> u64 {
        self.pick_errors
    }

    #[must_use]
    pub fn rig_count(&self) -> usize {
        self.rigs.len()
    }

    #[must_use]
    pub fn pose_count(&self) -> usize {
        self.poses.len()
    }

    #[must_use]
    pub fn pose_palette(&self, id: EntityId) -> Option<&[Bone]> {
        self.poses.get(&id).map(|p| p.palette.as_slice())
    }

    /// Resolve the currently inspected hero's live rig and cooked portrait framing for `<DOTAPortrait>`.
    #[must_use]
    pub fn portrait_target(
        &self,
        frame: &WorldFrame<'_>,
        inspected_seat: Option<SlotId>,
        terrain: &TerrainGrid,
    ) -> Option<PortraitActor> {
        let seat = inspected_seat.or_else(|| frame.players().first().map(|p| p.slot))?;
        let hero = frame.hero(seat)?;
        let obs = hero.observation();
        let template = obs.template?;
        let rig = self.rigs.get(&template)?;
        Some(PortraitActor {
            actor_key: hero.key(),
            model_key: ResidencyKey::from_link(rig.model),
            bracket: hero.bracket(),
            z_q16: terrain.height_at(obs.pos).raw,
            scale: rig.scale,
            spec: rig.portrait,
        })
    }

    /// Iterate resident rigs in canonical, history-independent heroes-first order
    /// for deterministic GPU model staging.
    pub fn ordered_rigs(&self) -> impl Iterator<Item = (UnitTemplateId, &ActorRig)> {
        self.rigs
            .iter()
            .filter(|(_, rig)| rig.is_hero)
            .chain(self.rigs.iter().filter(|(_, rig)| !rig.is_hero))
            .map(|(&tpl, rig)| (tpl, rig))
    }

    /// Ensure CPU `ActorRig`s exist for all currently visible unit templates whose pack
    /// models and sequence graphs are resident. Returns `true` if any new rig was built.
    pub fn sync_rigs(
        &mut self,
        hydrated: &mut Hydrated,
        app: &ClientApp<Session>,
        frame: &WorldFrame<'_>,
    ) -> bool {
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return false;
        };
        let version = app.residency_version();
        if version != self.last_residency_version {
            self.attempted_templates.clear();
            self.last_residency_version = version;
        }
        let mut added = false;
        // Stage hero templates first so heroes (and wearables) always come before creeps/structures.
        for heroes_only in [true, false] {
            for unit in frame.units() {
                if unit.observation().hero.is_some() != heroes_only {
                    continue;
                }
                let Some(template) = unit.observation().template else {
                    continue;
                };
                let chosen_key = template
                    .key()
                    .and_then(|key| app.appearance_key_by_name(key));
                let needs_rebuild = self
                    .rigs
                    .get(&template)
                    .is_none_or(|existing| existing.appearance_key != chosen_key);
                if !needs_rebuild || self.attempted_templates.contains(&template) {
                    continue;
                }
                let appearance = template
                    .key()
                    .and_then(|key| app.appearance_by_name(key))
                    .or_else(|| app.appearance(&unit).ok().map(|art| art.appearance));
                let Some(appearance) = appearance else {
                    continue;
                };
                self.attempted_templates.insert(template);
                if let Some(rig) =
                    build_single_rig(hydrated, pack, assets, template, appearance, chosen_key)
                {
                    if self.rigs.insert(template, rig).is_some() {
                        self.poses.retain(|_, pose| pose.template != template);
                    }
                    added = true;
                }
            }
        }
        added
    }

    /// Evaluate live poses for every visible rigged unit and emit canonical `ActorDraw`s
    /// sorted strictly by `DrawKey`, deterministically capping instances per `(model, skin)`
    /// to its pool capacity so >8 same-model heroes/illusions never overflow GPU model pools.
    pub fn stage_actors(
        &mut self,
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
    ) -> Vec<ActorDraw> {
        let mut active_entities = BTreeSet::new();
        let mut actors = Vec::new();
        let mut per_model_counts: BTreeMap<(Link<Model>, u16), usize> = BTreeMap::new();
        let mut units: Vec<_> = frame.units().collect();
        units.sort_by_key(UnitSample::key);
        for unit in units {
            let obs = unit.observation();
            let Some(template) = obs.template else {
                continue;
            };
            let Some(rig) = self.rigs.get(&template) else {
                continue;
            };
            let pool_cap = if rig.is_hero {
                HERO_MODEL_POOL_CAPACITY
            } else {
                UNIT_MODEL_POOL_CAPACITY
            };
            let base_count = per_model_counts.entry((rig.model, rig.skin)).or_insert(0);
            if *base_count >= pool_cap {
                self.actors_capped = self.actors_capped.saturating_add(1);
                continue;
            }
            *base_count += 1;

            active_entities.insert(obs.id);
            let pose = self
                .poses
                .entry(obs.id)
                .or_insert_with(|| ActorPose::new(template, rig));
            if pose.template != template {
                *pose = ActorPose::new(template, rig);
            }
            pose.evaluate(rig, &unit, frame, &mut self.pose_errors);
            pose.update_palette(rig, &mut self.pose_errors);

            let z: Fixed = terrain.height_at(obs.pos);
            let mut transform = DrawTransform::IDENTITY;
            transform.origin[2] = z.raw;
            transform.scale = rig.scale;
            let instance = Instance {
                from: transform,
                to: transform,
                radius: 256,
                tint: [1.0; 4],
            };
            let key = unit.key();
            let bracket = unit.bracket();

            actors.push(ActorDraw {
                draw_key: DrawKey {
                    pass: DrawPass::Opaque,
                    variant: rig.skin,
                    material_key: ResidencyKey::ZERO,
                    mesh_key: ResidencyKey::from_link(rig.model),
                    instance_key: key,
                    part: 0,
                },
                model: rig.model,
                skin: rig.skin,
                bracket,
                instance,
                palette: pose.palette.clone(),
            });
            for (idx, (wearable, palette)) in rig
                .wearables
                .iter()
                .zip(&pose.wearable_palettes)
                .enumerate()
            {
                let w_count = per_model_counts
                    .entry((wearable.model, wearable.skin))
                    .or_insert(0);
                if *w_count >= pool_cap {
                    self.actors_capped = self.actors_capped.saturating_add(1);
                    continue;
                }
                *w_count += 1;
                actors.push(ActorDraw {
                    draw_key: DrawKey {
                        pass: DrawPass::Opaque,
                        variant: wearable.skin,
                        material_key: ResidencyKey::ZERO,
                        mesh_key: ResidencyKey::from_link(wearable.model),
                        instance_key: key,
                        part: (idx + 1) as u32,
                    },
                    model: wearable.model,
                    skin: wearable.skin,
                    bracket,
                    instance,
                    palette: palette.clone(),
                });
            }
        }
        self.poses.retain(|id, _| active_entities.contains(id));
        actors.sort_by_key(|a| a.draw_key);
        actors
    }

    /// Feed posed pick meshes for all visible units into `picker`.
    pub fn consider_posed_units(
        &mut self,
        picker: &mut Picker<'_, '_>,
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
    ) {
        let rigs = &mut self.rigs;
        let poses = &mut self.poses;
        let pose_errors = &mut self.pose_errors;
        let pick_errors = &mut self.pick_errors;
        for unit in frame.units() {
            let obs = unit.observation();
            let Some(template) = obs.template else {
                continue;
            };
            let Some(rig) = rigs.get_mut(&template) else {
                continue;
            };
            let pose_entry = poses
                .entry(obs.id)
                .or_insert_with(|| ActorPose::new(template, rig));
            if pose_entry.template != template {
                *pose_entry = ActorPose::new(template, rig);
            }
            let local_pose = pose_entry.evaluate(rig, &unit, frame, pose_errors);
            if let Some(mesh) = &mut rig.pick_mesh {
                let z: Fixed = terrain.height_at(obs.pos);
                if picker.consider(obs.id, mesh, local_pose, z, 0).is_err() {
                    *pick_errors = pick_errors.saturating_add(1);
                }
            }
        }
    }
}

fn build_single_rig(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    template: UnitTemplateId,
    appearance: &Appearance,
    appearance_key: Option<AssetKey<Appearance>>,
) -> Option<ActorRig> {
    let model_key = pack.key(appearance.base.model)?;
    let AssetState::Ready(model) = assets.get(model_key) else {
        return None;
    };
    let source = model.source?;
    let graph = hydrate::sequence_graph(hydrated, pack, assets, source)?;
    let lod = model.levels().next()?;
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
                let Some(w_key) = pack.key(part.model) else {
                    continue;
                };
                let w_model = match assets.get(w_key) {
                    AssetState::Ready(w_model) => w_model,
                    AssetState::Pending => return None,
                    AssetState::Missing(_) => continue,
                };
                if w_model.levels().next().is_none() {
                    continue;
                }
                let merge = if part.bone_merge.is_empty() {
                    vec![None; w_model.bones.len()]
                } else {
                    part.bone_merge.clone()
                };
                wearables.push(WearableSpec {
                    model: part.model,
                    skin: part.skin,
                    bone_merge: merge,
                });
            }
        }
    }

    let portrait = appearance.portrait.as_ref().map(|p| PortraitSpec {
        position: p.position,
        angles: p.angles,
        fov: p.fov,
        far: p.far,
        light_angles: p.light.angles,
        light_color: p.light.color,
        light_scale: p.light.scale,
        ambient_color: p.light.ambient,
        ambient_scale: p.light.ambient_scale,
        background_tint: p.background.as_ref().map(|b| b.tints[0]),
    });

    Some(ActorRig {
        appearance_key,
        model: appearance.base.model,
        skin: appearance.base.skin,
        is_hero: appearance.hero.is_some(),
        scale: appearance.scale.q16() as f32 / 65536.0,
        graph,
        bone_count: model.bones.len(),
        pick_mesh,
        wearables,
        portrait,
    })
}
