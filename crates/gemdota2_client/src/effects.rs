//! Bounded `EffectStream` lifecycle + GPU-evaluated live particle effect coordinator.
//! Pure CPU: zero `wgpu`, zero direct `heatel` (drives real `dotaoss` spell, buff, and
//! projectile control points for `gemdota2_particles::gpu::compute::Evaluator`).
use crate::hydrate;
use dotaoss_proto::{AbilityId, Angle, EntityId, Inflictor, Vec2};
use gemdota2_assets::{
    AbilitySpecials, AssetState, Assets, Descriptor, Link, Pack, Texture,
    texture::{Class, Role},
};
use gemdota2_draw::{
    Blend, MAX_PARTICLE_DRAWS, ParticleDraw, ParticleFrame, ParticleRow, ResidencyKey,
};
use gemdota2_engine::api::{EffectStream, GameTime, TerrainGrid, TickContext, WorldFrame};
use gemdota2_particles::{
    Action as FxAction, ControlPoint, ControlPoints, CpIndex, CpMask, CpuParticleSim,
    EffectId as FxEffectId, Force as FxForce, GameTime as FxTime, Initializer as FxInit,
    Operator as FxOp, PreEmission, Quat, Start as FxStart, Vec3 as FxVec3,
    bridge::{SystemDefinition, Update as FxUpdate},
    emit::Mode as EmitMode,
    gpu::{Particle, State as FxGpuState},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

const MAX_ACTIVE_EFFECTS: usize = 48;

/// Resolved sprite metadata for one preorder system node in a `SystemDefinition`.
#[derive(Clone, Copy, Debug)]
pub struct SystemSpriteSpec {
    pub texture: Link<Texture>,
    pub blend: Blend,
    pub uv: [f32; 4],
}

/// Authored level-indexed spell spatial/duration parameters read from cooked `AbilitySpecials`.
#[derive(Clone, Debug, Default)]
struct AbilityFxMeta {
    radius: Vec<f32>,
    duration_micros: Vec<i64>,
}

impl AbilityFxMeta {
    fn from_specials(specials: &AbilitySpecials, key: &str) -> Self {
        let parse_f32s = |names: &[&str]| -> Vec<f32> {
            for &name in names {
                if let Some(levels) = specials.value(key, name) {
                    let parsed: Vec<f32> = levels
                        .iter()
                        .filter_map(|s| s.trim().parse::<f32>().ok())
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .collect();
                    if !parsed.is_empty() {
                        return parsed;
                    }
                }
            }
            Vec::new()
        };
        let radius = parse_f32s(&[
            "radius",
            "area_of_effect",
            "aoe_radius",
            "blast_radius",
            "search_radius",
            "effect_radius",
        ]);
        let duration_secs = parse_f32s(&[
            "duration",
            "buff_duration",
            "abilityduration",
            "debuff_duration",
            "channel_time",
            "slow_duration",
            "stun_duration",
        ]);
        let duration_micros = duration_secs
            .into_iter()
            .map(|s| libm::roundf(s * 1_000_000.0) as i64)
            .filter(|&us| us > 0)
            .collect();
        Self {
            radius,
            duration_micros,
        }
    }

    fn radius_for(&self, level: Option<u8>) -> Option<f32> {
        let idx = level
            .and_then(|l| usize::from(l).checked_sub(1))
            .unwrap_or(0);
        self.radius
            .get(idx)
            .or_else(|| self.radius.first())
            .copied()
    }

    fn duration_for(&self, level: Option<u8>) -> Option<i64> {
        let idx = level
            .and_then(|l| usize::from(l).checked_sub(1))
            .unwrap_or(0);
        self.duration_micros
            .get(idx)
            .or_else(|| self.duration_micros.first())
            .copied()
    }
}

#[derive(Clone, Debug)]
enum EffectBinding {
    Cast {
        caster: EntityId,
        target: Option<EntityId>,
        point: Option<Vec2>,
        ability: AbilityId,
        radius: Option<f32>,
        spatial_cps: CpMask,
        end_at: Option<i64>,
        ending_sent: bool,
    },
    Projectile {
        projectile_id: EntityId,
        last_pos: [f32; 3],
        last_time_micros: i64,
        ending_sent: bool,
    },
}

/// One active GPU-evaluated spell/projectile effect managed by `EffectStage`.
pub struct LiveEffect {
    pub ability: AbilityId,
    pub start: FxStart,
    pub definition: Arc<SystemDefinition>,
    pub points: ControlPoints,
    pub sprites: Vec<Option<SystemSpriteSpec>>,
    binding: EffectBinding,
    last_sync_micros: i64,
    pending_actions: Vec<FxAction>,
}

/// Pure-CPU effect and particle control-point stage feeding the GPU `Evaluator`.
#[derive(Default)]
pub struct EffectStage {
    stream: EffectStream,
    compiled: BTreeMap<AbilityId, Arc<SystemDefinition>>,
    meta: BTreeMap<AbilityId, AbilityFxMeta>,
    sprite_templates: BTreeMap<AbilityId, Vec<Option<SystemSpriteSpec>>>,
    active: VecDeque<LiveEffect>,
    next_projectile_id: u64,
    draws_dropped: u64,
}

impl EffectStage {
    pub fn reset_compiled(&mut self) {
        self.compiled.clear();
        self.meta.clear();
        self.sprite_templates.clear();
        self.active.clear();
        self.draws_dropped = 0;
    }

    #[must_use]
    pub fn draws_dropped(&self) -> u64 {
        self.draws_dropped
    }

    pub fn clear_active(&mut self) {
        self.stream.clear();
        self.active.clear();
    }

    pub fn retire_before(&mut self, game_time: GameTime) {
        let retired = self.stream.retire_before(game_time);
        if !retired.is_empty() {
            self.active.retain(|item| !retired.contains(&item.start.id));
        }
    }

    #[must_use]
    pub fn active_effect_count(&self) -> usize {
        self.active.len().max(self.stream.active().len())
    }

    #[must_use]
    pub fn def_count(&self) -> usize {
        self.compiled.len()
    }

    #[must_use]
    pub fn active_particle_count(&self) -> usize {
        self.active.len()
    }

    /// Borrow all currently active GPU-evaluated effects for `LiveParticleEngine` dispatch.
    pub fn live_effects(&self) -> impl Iterator<Item = &LiveEffect> {
        self.active.iter()
    }

    /// Drain queued lifecycle actions (`EndCap`, `Release`, etc.) to submit on the next GPU dispatch.
    pub fn take_pending_actions(&mut self) -> Vec<(FxEffectId, FxAction)> {
        let mut out = Vec::new();
        for effect in &mut self.active {
            for action in effect.pending_actions.drain(..) {
                out.push((effect.start.id, action));
            }
        }
        out
    }

    /// Retire effects whose GPU `Evaluator` lifecycle has reached `Phase::Dead`.
    pub fn retire_effects(&mut self, finished: &[FxEffectId]) {
        if finished.is_empty() {
            return;
        }
        self.active
            .retain(|item| !finished.contains(&item.start.id));
    }

    pub fn hydrate(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        desc: &Descriptor,
        cache: Option<&hydrate::HydrationCache>,
        textures_out: &mut BTreeSet<Link<Texture>>,
    ) -> bool {
        let saw_pending = hydrate::compile_ability_particles_cached(
            pack,
            assets,
            desc,
            cache,
            &mut self.compiled,
            textures_out,
        );
        for (&ab_id, def) in &self.compiled {
            if !self.meta.contains_key(&ab_id)
                && let Some(ab_def) = dotaoss_core::ability_def(ab_id)
            {
                self.meta.insert(
                    ab_id,
                    AbilityFxMeta::from_specials(&desc.ability_specials, ab_def.key),
                );
            }
            self.sprite_templates.entry(ab_id).or_insert_with(|| {
                let mut sprites = Vec::new();
                collect_system_sprites(def, pack, assets, &mut sprites);
                sprites
            });
        }
        saw_pending
    }

    pub fn observe_tick(&mut self, terrain: &TerrainGrid, ctx: &TickContext<'_>) {
        if let Some(game_time) = ctx.game_time() {
            self.retire_before(game_time);
        }
        if self.compiled.is_empty() {
            return;
        }
        for cast in ctx.casts() {
            let Some(view) = ctx.view() else {
                continue;
            };
            let Some(caster_unit) = view.unit(cast.caster()) else {
                continue;
            };
            let Some(definition) = self.compiled.get(&cast.ability()).cloned() else {
                continue;
            };
            let meta = self.meta.get(&cast.ability());
            let continuous = has_continuous_emitter(&definition);
            let duration_micros = if continuous {
                meta.and_then(|m| m.duration_for(cast.level()))
            } else {
                None
            };
            let held = continuous;
            let Ok(Some(start)) =
                self.stream
                    .begin(cast.fact(), cast.caster(), 1, duration_micros, held)
            else {
                continue;
            };

            let caster_pos = world_pos(caster_unit.pos, terrain);
            let caster_quat = facing_quat(caster_unit.facing);
            let target_pos = cast
                .target()
                .and_then(|tid| view.unit(tid))
                .map(|u| (world_pos(u.pos, terrain), facing_quat(u.facing)));
            let point_pos = cast.point().map(|pt| world_pos(pt, terrain));
            let radius = meta.and_then(|m| m.radius_for(cast.level()));
            let spatial_cps = spatial_cp_mask(&definition);

            let mut points = ControlPoints::default();
            if let Some((t_pos, t_quat)) = target_pos {
                // Unit-targeted spell: CP0 = caster, CP1 = target unit.
                points.set_transform(CpIndex::ORIGIN, FxVec3::from_array(caster_pos), caster_quat);
                if let Some(cp1) = CpIndex::new(1) {
                    points.set_transform(cp1, FxVec3::from_array(t_pos), t_quat);
                }
            } else if let Some(p_pos) = point_pos {
                // Ground/point-targeted AoE spell: CP0 = cast point; CP1 = caster when used
                // spatially, otherwise authored radius; CP2 = caster.
                points.set_transform(CpIndex::ORIGIN, FxVec3::from_array(p_pos), caster_quat);
                if let Some(cp1) = CpIndex::new(1) {
                    if spatial_cps.contains_all(CpMask::of(cp1)) {
                        points.set_transform(cp1, FxVec3::from_array(caster_pos), caster_quat);
                    } else {
                        let v = radius.map_or(FxVec3::from_array(caster_pos), FxVec3::splat);
                        points.set_transform(cp1, v, Quat::IDENTITY);
                    }
                }
                if let Some(cp2) = CpIndex::new(2) {
                    points.set_transform(cp2, FxVec3::from_array(caster_pos), caster_quat);
                }
            } else {
                // Self / no-target spell: bind CPs according to the compiled particle graph's
                // spatial vs scalar usage so world-space locks/paths anchor to the caster while
                // scalar radius/duration CPs receive authored AbilitySpecials values.
                apply_self_cast_cps(
                    &mut points,
                    FxVec3::from_array(caster_pos),
                    caster_quat,
                    spatial_cps,
                    radius,
                    duration_micros,
                );
            }

            let end_at = duration_micros.map(|d| start.at.micros().saturating_add(d));
            let sprites = self
                .sprite_templates
                .get(&cast.ability())
                .cloned()
                .unwrap_or_default();
            if self.active.len() >= MAX_ACTIVE_EFFECTS {
                self.active.pop_front();
            }
            self.active.push_back(LiveEffect {
                ability: cast.ability(),
                start,
                definition,
                points,
                sprites,
                binding: EffectBinding::Cast {
                    caster: cast.caster(),
                    target: cast.target(),
                    point: cast.point(),
                    ability: cast.ability(),
                    radius,
                    spatial_cps,
                    end_at,
                    ending_sent: false,
                },
                last_sync_micros: start.at.micros(),
                pending_actions: Vec::new(),
            });
        }
    }

    /// Synchronize live spell, buff, and projectile control points against `frame`
    /// and emit a canonical `ParticleFrame` digest (zero CPU particle stepping).
    pub fn sync_frame(
        &mut self,
        frame: Option<&WorldFrame<'_>>,
        terrain: &TerrainGrid,
        game_micros: i64,
        pack: Option<&Pack>,
        assets: Option<&Assets>,
        tracked_textures: &BTreeSet<Link<Texture>>,
    ) -> ParticleFrame {
        // 1. Spawn / update projectile-bound live effects from real `WorldView.projectiles`.
        let mut live_projectile_ids = BTreeSet::new();
        if let Some(frame) = frame {
            for proj in frame.projectiles() {
                live_projectile_ids.insert(proj.id);
                let Some(Inflictor::Ability(ab)) = proj.inflictor else {
                    continue;
                };
                if !self.compiled.contains_key(&ab) {
                    continue;
                }
                let pos = world_pos(proj.pos, terrain);
                let quat = facing_quat(proj.facing);
                let target_pos = proj.target.and_then(|tid| frame.unit(tid)).map(|u| {
                    (
                        world_pos(u.observation().pos, terrain),
                        facing_quat(u.observation().facing),
                    )
                });
                if let Some(existing) = self.active.iter_mut().find(|item| {
                    matches!(
                        item.binding,
                        EffectBinding::Projectile { projectile_id, .. } if projectile_id == proj.id
                    )
                }) {
                    if let EffectBinding::Projectile {
                        last_pos,
                        last_time_micros,
                        ..
                    } = &mut existing.binding
                    {
                        let dt_us = game_micros.saturating_sub(*last_time_micros);
                        let vel = if dt_us > 0 {
                            let inv_dt = 1_000_000.0 / dt_us as f32;
                            FxVec3::new(
                                (pos[0] - last_pos[0]) * inv_dt,
                                (pos[1] - last_pos[1]) * inv_dt,
                                (pos[2] - last_pos[2]) * inv_dt,
                            )
                        } else {
                            FxVec3::ZERO
                        };
                        *last_pos = pos;
                        *last_time_micros = game_micros;
                        existing.points.set(
                            CpIndex::ORIGIN,
                            ControlPoint {
                                pos: FxVec3::from_array(pos),
                                orientation: quat,
                                entity_velocity: vel,
                                ..ControlPoint::default()
                            },
                        );
                        if let Some((t_pos, t_quat)) = target_pos
                            && let Some(cp1) = CpIndex::new(1)
                        {
                            existing
                                .points
                                .set_transform(cp1, FxVec3::from_array(t_pos), t_quat);
                        }
                    }
                } else if let Some(definition) = self.compiled.get(&ab).cloned() {
                    self.next_projectile_id = self.next_projectile_id.saturating_add(1);
                    let raw_id = (1_u64 << 62) | self.next_projectile_id;
                    if let Some(id) = FxEffectId::new(raw_id) {
                        let start = FxStart {
                            at: FxTime::from_micros(game_micros),
                            id,
                            variation: (u64::from(proj.id.generation) << 32)
                                | u64::from(proj.id.idx),
                            held: true,
                        };
                        let mut points = ControlPoints::default();
                        points.set_transform(CpIndex::ORIGIN, FxVec3::from_array(pos), quat);
                        if let Some(cp1) = CpIndex::new(1) {
                            let (p1, q1) = target_pos.unwrap_or((pos, quat));
                            points.set_transform(cp1, FxVec3::from_array(p1), q1);
                        }
                        let sprites = self.sprite_templates.get(&ab).cloned().unwrap_or_default();
                        if self.active.len() >= MAX_ACTIVE_EFFECTS {
                            self.active.pop_front();
                        }
                        self.active.push_back(LiveEffect {
                            ability: ab,
                            start,
                            definition,
                            points,
                            sprites,
                            binding: EffectBinding::Projectile {
                                projectile_id: proj.id,
                                last_pos: pos,
                                last_time_micros: game_micros,
                                ending_sent: false,
                            },
                            last_sync_micros: game_micros,
                            pending_actions: Vec::new(),
                        });
                    }
                }
            }
        }

        // 2. Refresh unit-anchored CPs, retire backward/oversized time jumps, and end expired bindings.
        self.active.retain_mut(|item| {
            if game_micros < item.start.at.micros() || game_micros < item.last_sync_micros {
                return false;
            }
            let max_step = min_step_limit(&item.definition).max(1);
            let gap = game_micros.abs_diff(item.last_sync_micros);
            if gap / max_step > 4000 {
                return false;
            }
            item.last_sync_micros = game_micros;

            match &mut item.binding {
                EffectBinding::Cast {
                    caster,
                    target,
                    point,
                    ability,
                    radius,
                    spatial_cps,
                    end_at,
                    ending_sent,
                } => {
                    if let Some(frame) = frame {
                        if let Some(c_unit) = frame.unit(*caster) {
                            let obs = c_unit.observation();
                            let c_pos = FxVec3::from_array(world_pos(obs.pos, terrain));
                            let c_quat = facing_quat(obs.facing);
                            if point.is_none() {
                                if target.is_some() {
                                    item.points.set_transform(CpIndex::ORIGIN, c_pos, c_quat);
                                } else {
                                    apply_self_cast_cps(
                                        &mut item.points,
                                        c_pos,
                                        c_quat,
                                        *spatial_cps,
                                        *radius,
                                        None,
                                    );
                                }
                            }
                            if !*ending_sent && item.start.held {
                                let has_buff = obs.effects.iter().any(|e| {
                                    e.inflictor == Some(Inflictor::Ability(*ability))
                                        && e.caster.is_none_or(|c| c == *caster)
                                });
                                let timed_out = end_at.is_some_and(|end| game_micros >= end);
                                let dead = obs.hp <= 0;
                                if dead || (timed_out && !has_buff) {
                                    item.pending_actions.push(FxAction::EndCap);
                                    item.pending_actions.push(FxAction::Release);
                                    *ending_sent = true;
                                }
                            }
                        } else if !*ending_sent && item.start.held {
                            item.pending_actions.push(FxAction::EndCap);
                            item.pending_actions.push(FxAction::Release);
                            *ending_sent = true;
                        }
                        if let Some(tid) = *target
                            && let Some(t_unit) = frame.unit(tid)
                            && let Some(cp1) = CpIndex::new(1)
                        {
                            let tobs = t_unit.observation();
                            item.points.set_transform(
                                cp1,
                                FxVec3::from_array(world_pos(tobs.pos, terrain)),
                                facing_quat(tobs.facing),
                            );
                        }
                    } else if !*ending_sent && end_at.is_some_and(|end| game_micros >= end) {
                        item.pending_actions.push(FxAction::EndCap);
                        item.pending_actions.push(FxAction::Release);
                        *ending_sent = true;
                    }
                }
                EffectBinding::Projectile {
                    projectile_id,
                    ending_sent,
                    ..
                } => {
                    if !*ending_sent && !live_projectile_ids.contains(projectile_id) {
                        item.pending_actions.push(FxAction::EndCap);
                        item.pending_actions.push(FxAction::Release);
                        *ending_sent = true;
                    }
                }
            }
            true
        });

        // 3. Refresh sprite sheet UVs once textures become resident.
        if let (Some(pack), Some(assets)) = (pack, assets) {
            for item in &mut self.active {
                for slot in item.sprites.iter_mut().flatten() {
                    if tracked_textures.contains(&slot.texture) {
                        slot.uv = texture_sheet_uv(pack, assets, slot.texture);
                    }
                }
            }
        }

        let live_effects_digest = hash_live_effects(&self.active);
        ParticleFrame {
            rows: Vec::new(),
            draws: Vec::new(),
            live_effects_digest,
        }
    }
}

fn world_pos(xy: Vec2, terrain: &TerrainGrid) -> [f32; 3] {
    let z = terrain.height_at(xy);
    [
        xy.x.raw as f32 / 65536.0,
        xy.y.raw as f32 / 65536.0,
        z.raw as f32 / 65536.0,
    ]
}

fn facing_quat(angle: Angle) -> Quat {
    let half = (f32::from(angle.brads) * core::f32::consts::PI) / 65536.0;
    Quat::from_xyzw(0.0, 0.0, libm::sinf(half), libm::cosf(half))
}

fn apply_self_cast_cps(
    points: &mut ControlPoints,
    caster_pos: FxVec3,
    caster_quat: Quat,
    spatial_cps: CpMask,
    radius: Option<f32>,
    duration_micros: Option<i64>,
) {
    points.set_transform(CpIndex::ORIGIN, caster_pos, caster_quat);
    let cp1 = CpIndex::new(1);
    let cp1_spatial = cp1.is_some_and(|cp| spatial_cps.contains_all(CpMask::of(cp)));
    if let Some(cp1) = cp1 {
        if cp1_spatial {
            points.set_transform(cp1, caster_pos, caster_quat);
        } else {
            let v = radius.map_or(caster_pos, FxVec3::splat);
            points.set_transform(cp1, v, Quat::IDENTITY);
        }
    }
    if let Some(cp2) = CpIndex::new(2) {
        if spatial_cps.contains_all(CpMask::of(cp2)) {
            let pos = match (cp1_spatial, radius) {
                (true, Some(reach)) => caster_pos + (caster_quat * FxVec3::X) * reach,
                _ => caster_pos,
            };
            points.set_transform(cp2, pos, caster_quat);
        } else if let Some(dur) = duration_micros {
            points.set_transform(
                cp2,
                FxVec3::new(dur as f32 / 1_000_000.0, 0.0, 0.0),
                Quat::IDENTITY,
            );
        }
    }
}

/// Inspect a compiled particle tree to identify every control point referenced as a
/// world-space position/transform (paths, locks, spheres, boxes, rings, attractors)
/// rather than a scalar parameter vector.
fn spatial_cp_mask(def: &SystemDefinition) -> CpMask {
    let mut mask = CpMask::EMPTY;
    let mark_path = |path: &gemdota2_particles::geometry::Path, mask: &mut CpMask| {
        *mask = mask.with(path.start).with(path.end);
        if let Some(mid) = path.mid {
            *mask = mask.with(mid);
        }
    };
    for stage in &def.initializers {
        match &stage.function {
            FxInit::Sphere(s) => {
                if let Some(cp) = s.point {
                    mask = mask.with(cp);
                }
            }
            FxInit::CreateWithinBox { cp, .. }
            | FxInit::RingWave { cp, .. }
            | FxInit::CreateInEpitrochoid { cp, .. }
            | FxInit::PositionWarp { cp, .. }
            | FxInit::DistanceToCp { cp, .. }
            | FxInit::NormalAlignToCp { cp, .. }
            | FxInit::NormalOffsetVec { cp, .. }
            | FxInit::Orient2dRelToCp { cp, .. }
            | FxInit::VelocityRandom { cp, .. }
            | FxInit::InheritVelocity { cp, .. }
            | FxInit::InitialDirection { cp, .. } => {
                mask = mask.with(*cp);
            }
            FxInit::SpiralSphere { origin, .. } => {
                mask = mask.with(*origin);
            }
            FxInit::CreateSequentialPath { path, .. } | FxInit::AlongPath { path, .. } => {
                mark_path(path, &mut mask);
            }
            _ => {}
        }
    }
    for stage in &def.operators {
        if let FxUpdate::Particle(op) = &stage.function {
            match op.as_ref() {
                FxOp::PositionLock { cp, .. }
                | FxOp::SetToControlPoint { cp, .. }
                | FxOp::DistanceToCp { cp, .. }
                | FxOp::RotateAroundAxis { cp, .. }
                | FxOp::DampenToCp { cp, .. }
                | FxOp::Direction { cp, .. } => {
                    mask = mask.with(*cp);
                }
                FxOp::Orient2dRelToCp { cp: Some(cp), .. }
                | FxOp::MaintainOffset { cp: Some(cp), .. } => {
                    mask = mask.with(*cp);
                }
                FxOp::LockPath { path, .. } | FxOp::MaintainPath { path, .. } => {
                    mark_path(path, &mut mask);
                }
                _ => {}
            }
        }
    }
    for stage in &def.forces {
        match &stage.function {
            FxForce::Twist { cp, .. }
            | FxForce::Attract { cp, .. }
            | FxForce::DrivenAttract { cp, .. } => {
                mask = mask.with(*cp);
            }
            _ => {}
        }
    }
    for child in &def.children {
        mask = mask.union(spatial_cp_mask(&child.definition));
    }
    mask
}

fn has_continuous_emitter(def: &SystemDefinition) -> bool {
    let has_stop = def
        .pre_emission
        .iter()
        .any(|s| matches!(s.function, PreEmission::StopAfter { .. }));
    let local_continuous = !has_stop
        && def.emitters.iter().any(|s| {
            matches!(
                s.function.mode,
                EmitMode::Continuous(_) | EmitMode::Maintain { .. } | EmitMode::Noise(_)
            )
        });
    local_continuous
        || def
            .children
            .iter()
            .any(|c| !c.end_cap && has_continuous_emitter(&c.definition))
}

fn min_step_limit(def: &SystemDefinition) -> u64 {
    def.children.iter().fold(def.max_step_us, |acc, c| {
        acc.min(min_step_limit(&c.definition))
    })
}

fn collect_system_sprites(
    def: &SystemDefinition,
    pack: &Pack,
    assets: &Assets,
    out: &mut Vec<Option<SystemSpriteSpec>>,
) {
    let mut found = None;
    for stage in &def.renderers {
        if let Some((path, blend)) = hydrate::sprite_renderer_info(&stage.function)
            && let Ok(link) = Link::<Texture>::texture(path, Class::Hero, Role::Colour)
        {
            let uv = texture_sheet_uv(pack, assets, link);
            found = Some(SystemSpriteSpec {
                texture: link,
                blend,
                uv,
            });
            break;
        }
    }
    out.push(found);
    for child in &def.children {
        collect_system_sprites(&child.definition, pack, assets, out);
    }
}

fn hash_f32(h: &mut blake3::Hasher, v: f32) {
    let bits = if v == 0.0 {
        0.0_f32.to_bits()
    } else {
        v.to_bits()
    };
    h.update(&bits.to_le_bytes());
}

fn hash_live_effects(active: &VecDeque<LiveEffect>) -> ResidencyKey {
    if active.is_empty() {
        return ResidencyKey::ZERO;
    }
    let mut h = blake3::Hasher::new();
    h.update(b"gemdota2.live_effects.v1");
    h.update(&(active.len() as u64).to_le_bytes());
    for item in active {
        h.update(&item.start.id.get().to_le_bytes());
        h.update(&item.start.at.micros().to_le_bytes());
        h.update(&item.start.variation.to_le_bytes());
        h.update(&[u8::from(item.start.held)]);
        h.update(&item.ability.0.to_le_bytes());
        for cp_raw in 0..4usize {
            if let Some(cp) = CpIndex::new(cp_raw) {
                let point = &item.points[cp];
                for c in point.pos.to_array() {
                    hash_f32(&mut h, c);
                }
                for c in point.orientation.to_array() {
                    hash_f32(&mut h, c);
                }
                for c in point.entity_velocity.to_array() {
                    hash_f32(&mut h, c);
                }
            }
        }
        h.update(&(item.pending_actions.len() as u32).to_le_bytes());
        for &action in &item.pending_actions {
            let tag: u8 = match action {
                FxAction::StopEmission => 1,
                FxAction::Drain => 2,
                FxAction::EndCap => 3,
                FxAction::Destroy => 4,
                FxAction::Release => 5,
                FxAction::Freeze(false) => 6,
                FxAction::Freeze(true) => 7,
            };
            h.update(&[tag]);
        }
    }
    ResidencyKey(*h.finalize().as_bytes())
}

pub(crate) struct ParticleRenderSink<'a> {
    pub state: &'a mut FxGpuState,
    pub birth_index: &'a mut Vec<(u64, usize)>,
    pub rows: &'a mut Vec<ParticleRow>,
    pub draws: &'a mut Vec<ParticleDraw>,
    pub draws_dropped: Option<&'a mut u64>,
}

/// CPU sprite-row extractor used solely by offscreen `<DOTAParticleScenePanel>` widgets.
pub(crate) fn render_sim_into(
    sim: &CpuParticleSim,
    pack: &Pack,
    assets: &Assets,
    tracked_textures: &BTreeSet<Link<Texture>>,
    sink: &mut ParticleRenderSink<'_>,
) {
    sim.root().render(|batch| {
        if sink.draws.len() >= MAX_PARTICLE_DRAWS {
            if let Some(counter) = sink.draws_dropped.as_deref_mut() {
                *counter = counter.saturating_add(1);
            }
            return;
        }
        let Some((path, blend)) = hydrate::sprite_renderer_info(batch.renderer) else {
            return;
        };
        let Ok(link) = Link::<Texture>::texture(path, Class::Hero, Role::Colour) else {
            return;
        };
        if !tracked_textures.contains(&link) {
            return;
        }
        let uv = texture_sheet_uv(pack, assets, link);
        sink.state.capture(batch.system);
        let captured =
            &sink.state.particles[..batch.particles.len().min(sink.state.particles.len())];
        sink.birth_index.clear();
        sink.birth_index.extend(
            captured
                .iter()
                .enumerate()
                .map(|(i, p)| (u64::from(p.id[0]) | (u64::from(p.id[1]) << 32), i)),
        );
        sink.birth_index.sort_unstable_by_key(|&(birth, _)| birth);
        let start_len = sink.rows.len();
        for sample in batch.samples() {
            let Ok(pos) = sink
                .birth_index
                .binary_search_by_key(&sample.birth, |&(b, _)| b)
            else {
                continue;
            };
            let mut row = captured[sink.birth_index[pos].1];
            row.position = sample.position.to_array();
            row.radius = sample.radius.clamp(0.0, 16384.0);
            row.color = sample
                .color
                .to_array()
                .map(|x| x * sample.paint.map_or(1.0, |p| p.overbright));
            row.alpha = sample.alpha;
            row.alpha2 = 1.0;
            row.rotation = sample.roll;
            if row
                .position
                .iter()
                .chain(&row.previous)
                .all(|x| (-32768.0..32768.0).contains(x))
            {
                sink.rows.push(to_particle_row(row));
            }
        }
        let added = (sink.rows.len() - start_len) as u32;
        if added > 0 {
            sink.draws.push(ParticleDraw {
                texture: link,
                texture_key: ResidencyKey::from_link(link),
                count: added,
                blend,
                uv,
            });
        }
    });
}

fn texture_sheet_uv(pack: &Pack, assets: &Assets, link: Link<Texture>) -> [f32; 4] {
    pack.key(link)
        .and_then(|key| match assets.get(key) {
            AssetState::Ready(tex) => tex
                .sequences()
                .first()
                .and_then(|s| s.frames.first())
                .and_then(|f| f.images.first())
                .map(|i| i.cropped),
            _ => None,
        })
        .unwrap_or([0.0, 0.0, 1.0, 1.0])
}

fn to_particle_row(p: Particle) -> ParticleRow {
    ParticleRow {
        id: p.id,
        parent: p.parent,
        position: p.position,
        radius: p.radius,
        previous: p.previous,
        trail_length: p.trail_length,
        velocity: p.velocity,
        age: p.age,
        color: p.color,
        alpha: p.alpha,
        normal: p.normal,
        alpha2: p.alpha2,
        rotation: p.rotation,
        roll_speed: p.roll_speed,
        yaw: p.yaw,
        pitch: p.pitch,
        sequence: p.sequence,
        second_sequence: p.second_sequence,
        lifetime: p.lifetime,
        specular: p.specular,
    }
}
