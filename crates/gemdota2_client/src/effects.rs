//! Bounded `EffectStream` lifecycle + GPU-evaluated live particle effect coordinator.
//! Pure CPU: zero `wgpu`, zero direct `heatel` (drives real `dotaoss` spell, buff, and
//! projectile control points for `gemdota2_particles::gpu::compute::Evaluator`).
use crate::hydrate;
use dotaoss_proto::{
    AbilityId, Angle, EntityId, Inflictor, ProjectileModel, ProjectileView, UnitTemplateId, Vec2,
};
use gemdota2_assets::{
    AbilityFxParams, AssetState, Assets, Descriptor, Link, Pack, Texture,
    texture::{Class, Role},
};
use gemdota2_draw::{
    Blend, MAX_PARTICLE_DRAWS, ParticleDraw, ParticleFrame, ParticleRow, ResidencyKey,
    SpriteOrientation,
};
use gemdota2_engine::api::{EffectStream, GameTime, TerrainGrid, TickContext, WorldFrame};
use gemdota2_particles::{
    Action as FxAction, ControlPoint, ControlPoints, CpIndex, CpMask, CpuParticleSim,
    EffectId as FxEffectId, Force as FxForce, Initializer as FxInit, Operator as FxOp, PreEmission,
    Quat, Start as FxStart, Vec3 as FxVec3,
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
    pub orientation: SpriteOrientation,
    pub uv: [f32; 4],
    pub overbright: f32,
    pub radius_scale: f32,
    pub alpha_scale: f32,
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
        ending_sent: bool,
    },
}

/// One active GPU-evaluated spell/projectile effect managed by `EffectStage`.
pub struct LiveEffect {
    pub ability: Option<AbilityId>,
    pub template_hash: u64,
    pub start: FxStart,
    pub definition: Arc<SystemDefinition>,
    pub points: ControlPoints,
    pub sprites: Vec<Option<SystemSpriteSpec>>,
    binding: EffectBinding,
    last_sync_micros: Option<i64>,
    pending_actions: Vec<FxAction>,
}

/// Pure-CPU effect and particle control-point stage feeding the GPU `Evaluator`.
#[derive(Default)]
pub struct EffectStage {
    stream: EffectStream,
    compiled: BTreeMap<AbilityId, Arc<SystemDefinition>>,
    fx_params: BTreeMap<AbilityId, AbilityFxParams>,
    sprite_templates: BTreeMap<AbilityId, Vec<Option<SystemSpriteSpec>>>,
    unit_projectiles: BTreeMap<String, Arc<SystemDefinition>>,
    unit_projectile_sprites: BTreeMap<String, Vec<Option<SystemSpriteSpec>>>,
    entity_templates: BTreeMap<EntityId, UnitTemplateId>,
    active: VecDeque<LiveEffect>,
    next_projectile_id: u64,
    draws_dropped: u64,
    evicted_effects: u64,
}

impl EffectStage {
    pub fn reset_compiled(&mut self) {
        self.stream.clear();
        self.compiled.clear();
        self.fx_params.clear();
        self.sprite_templates.clear();
        self.unit_projectiles.clear();
        self.unit_projectile_sprites.clear();
        self.entity_templates.clear();
        self.active.clear();
        self.draws_dropped = 0;
        self.evicted_effects = 0;
    }

    #[must_use]
    pub fn draws_dropped(&self) -> u64 {
        self.draws_dropped
    }

    #[must_use]
    pub fn evicted_effects(&self) -> u64 {
        self.evicted_effects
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
    pub fn unit_projectile_def_count(&self) -> usize {
        self.unit_projectiles.len()
    }

    #[must_use]
    pub fn active_particle_count(&self) -> usize {
        self.active.len()
    }

    /// Borrow all currently active GPU-evaluated effects for `LiveParticleEngine` dispatch.
    pub fn live_effects(&self) -> impl Iterator<Item = &LiveEffect> {
        self.active.iter()
    }

    /// Drain queued lifecycle actions (`EndCap`, `Release`, etc.) for effects whose start time
    /// has been reached at `game_micros`.
    pub fn take_pending_actions_at(&mut self, game_micros: i64) -> Vec<(FxEffectId, FxAction)> {
        let mut out = Vec::new();
        for effect in &mut self.active {
            if effect.start.at.micros() <= game_micros {
                for action in effect.pending_actions.drain(..) {
                    out.push((effect.start.id, action));
                }
            }
        }
        out
    }

    /// Retire effects whose GPU `Evaluator` lifecycle has reached `Phase::Dead` or failed spawn.
    pub fn retire_effects(&mut self, finished: &[FxEffectId]) {
        if finished.is_empty() {
            return;
        }
        self.stream.retire(finished);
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
            if !self.fx_params.contains_key(&ab_id)
                && let Some(ab_def) = dotaoss_core::ability_def(ab_id)
                && let Ok(idx) = desc
                    .ability_fx_params
                    .binary_search_by(|p| p.ability.as_str().cmp(ab_def.key))
            {
                self.fx_params
                    .insert(ab_id, desc.ability_fx_params[idx].clone());
            }
            self.sprite_templates.entry(ab_id).or_insert_with(|| {
                let mut sprites = Vec::new();
                collect_system_sprites(def, pack, assets, &mut sprites);
                sprites
            });
        }
        let proj_pending = hydrate::compile_unit_projectiles(
            pack,
            assets,
            desc,
            &mut self.unit_projectiles,
            textures_out,
        );
        for (name, def) in &self.unit_projectiles {
            self.unit_projectile_sprites
                .entry(name.clone())
                .or_insert_with(|| {
                    let mut sprites = Vec::new();
                    collect_system_sprites(def, pack, assets, &mut sprites);
                    sprites
                });
        }
        saw_pending || proj_pending
    }

    fn push_live_effect(&mut self, effect: LiveEffect) {
        if self.active.len() >= MAX_ACTIVE_EFFECTS
            && let Some(evicted) = self.active.pop_front()
        {
            self.stream.retire(&[evicted.start.id]);
            self.evicted_effects = self.evicted_effects.saturating_add(1);
        }
        self.active.push_back(effect);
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
            let params = self.fx_params.get(&cast.ability());
            let continuous = has_continuous_emitter(&definition);
            let duration_micros = if continuous {
                params
                    .and_then(|p| p.duration_secs_for(cast.level()))
                    .map(|secs| libm::roundf(secs * 1_000_000.0) as i64)
                    .filter(|&us| us > 0)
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

            let caster_pos = FxVec3::from_array(world_pos(caster_unit.pos, terrain));
            let caster_quat = facing_quat(caster_unit.facing);
            let target_pose = cast.target().and_then(|tid| view.unit(tid)).map(|u| {
                (
                    FxVec3::from_array(world_pos(u.pos, terrain)),
                    facing_quat(u.facing),
                )
            });
            let point_pos = cast
                .point()
                .map(|pt| FxVec3::from_array(world_pos(pt, terrain)));
            let radius = params.and_then(|p| p.radius_for(cast.level()));
            let spatial_cps = spatial_cp_mask(&definition);

            let mut points = ControlPoints::default();
            apply_cast_cps(
                &mut points,
                CastCpArgs {
                    caster_pos,
                    caster_quat,
                    target_pose,
                    point_pos,
                    spatial_cps,
                    radius,
                    duration_micros,
                },
            );

            let end_at = duration_micros.map(|d| start.at.micros().saturating_add(d));
            let sprites = self
                .sprite_templates
                .get(&cast.ability())
                .cloned()
                .unwrap_or_default();
            self.push_live_effect(LiveEffect {
                ability: Some(cast.ability()),
                template_hash: 0,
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
                last_sync_micros: None,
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
        // 1. Spawn / update projectile-bound live effects from real `WorldView.projectiles`
        //    (both ability projectiles and `inflictor == None` auto-attack projectiles).
        let mut live_projectile_ids = BTreeSet::new();
        if let Some(frame) = frame {
            if self.entity_templates.len() > 4096 {
                self.entity_templates.clear();
            }
            for unit in frame.units() {
                let obs = unit.observation();
                if let Some(tpl) = obs.template {
                    self.entity_templates.insert(obs.id, tpl);
                }
            }
            for proj in frame.projectiles() {
                live_projectile_ids.insert(proj.id);
                let resolved = match proj.inflictor {
                    Some(Inflictor::Ability(ab)) => self.compiled.get(&ab).map(|def| {
                        (
                            Some(ab),
                            0_u64,
                            Arc::clone(def),
                            self.sprite_templates.get(&ab).cloned().unwrap_or_default(),
                        )
                    }),
                    None => {
                        let key = projectile_template_key(proj, frame, &self.entity_templates);
                        key.and_then(|k| {
                            self.unit_projectiles.get(k).map(|def| {
                                let hash = u64::from_le_bytes(
                                    *blake3::hash(k.as_bytes())
                                        .as_bytes()
                                        .first_chunk::<8>()
                                        .expect("8 bytes"),
                                );
                                (
                                    None,
                                    hash,
                                    Arc::clone(def),
                                    self.unit_projectile_sprites
                                        .get(k)
                                        .cloned()
                                        .unwrap_or_default(),
                                )
                            })
                        })
                    }
                    _ => None,
                };
                let Some((ability_opt, template_hash, definition, sprites)) = resolved else {
                    continue;
                };
                let z_lift = match proj.model {
                    Some(ProjectileModel::Tower | ProjectileModel::Fountain) => 180.0,
                    _ => 84.0,
                };
                let raw_pos = world_pos(proj.pos, terrain);
                let pos = [raw_pos[0], raw_pos[1], raw_pos[2] + z_lift];
                let quat = facing_quat(proj.facing);
                let vel = if let Some((next_xy, dt_ticks)) = frame.projectile_next(proj.id) {
                    let next_raw = world_pos(next_xy, terrain);
                    let scale = f32::from(frame.rate().per_second()) / dt_ticks as f32;
                    FxVec3::new(
                        (next_raw[0] - raw_pos[0]) * scale,
                        (next_raw[1] - raw_pos[1]) * scale,
                        (next_raw[2] - raw_pos[2]) * scale,
                    )
                } else {
                    FxVec3::ZERO
                };
                let speed = libm::sqrtf(vel.x * vel.x + vel.y * vel.y + vel.z * vel.z).max(900.0);
                let target_pos = proj.target.and_then(|tid| frame.unit(tid)).map(|u| {
                    let tp = world_pos(u.observation().pos, terrain);
                    (
                        [tp[0], tp[1], tp[2] + 72.0],
                        facing_quat(u.observation().facing),
                    )
                });
                let apply_proj_cps = |points: &mut ControlPoints| {
                    let origin_cp = ControlPoint {
                        pos: FxVec3::from_array(pos),
                        orientation: quat,
                        entity_velocity: vel,
                        ..ControlPoint::default()
                    };
                    points.set(CpIndex::ORIGIN, origin_cp.clone());
                    if let Some(cp1) = CpIndex::new(1) {
                        let (p1, q1) = target_pos.unwrap_or((pos, quat));
                        points.set_transform(cp1, FxVec3::from_array(p1), q1);
                    }
                    if let Some(cp2) = CpIndex::new(2) {
                        points.set(
                            cp2,
                            ControlPoint {
                                pos: FxVec3::new(speed, 0.0, 0.0),
                                ..ControlPoint::default()
                            },
                        );
                    }
                    if let Some(cp3) = CpIndex::new(3) {
                        points.set(cp3, origin_cp);
                    }
                };
                if let Some(existing) = self.active.iter_mut().find(|item| {
                    matches!(
                        item.binding,
                        EffectBinding::Projectile { projectile_id, .. } if projectile_id == proj.id
                    )
                }) {
                    apply_proj_cps(&mut existing.points);
                } else {
                    self.next_projectile_id = self.next_projectile_id.saturating_add(1);
                    let raw_id = (1_u64 << 62) | self.next_projectile_id;
                    if let Some(id) = FxEffectId::new(raw_id) {
                        let start = FxStart {
                            at: GameTime::from_micros(game_micros),
                            id,
                            variation: (u64::from(proj.id.generation) << 32)
                                | u64::from(proj.id.idx),
                            held: true,
                        };
                        let mut points = ControlPoints::default();
                        apply_proj_cps(&mut points);
                        self.push_live_effect(LiveEffect {
                            ability: ability_opt,
                            template_hash,
                            start,
                            definition,
                            points,
                            sprites,
                            binding: EffectBinding::Projectile {
                                projectile_id: proj.id,
                                ending_sent: false,
                            },
                            last_sync_micros: Some(game_micros),
                            pending_actions: Vec::new(),
                        });
                    }
                }
            }
        }

        // 2. Refresh unit-anchored CPs, preserve future buffered casts until `start.at <= game_micros`,
        //    retire backward/oversized time jumps, and end expired bindings.
        let mut dropped = Vec::new();
        self.active.retain_mut(|item| {
            if item.last_sync_micros.is_some_and(|prev| game_micros < prev) {
                dropped.push(item.start.id);
                return false;
            }
            if game_micros < item.start.at.micros() {
                return true;
            }
            let prev = item.last_sync_micros.unwrap_or(item.start.at.micros());
            let max_step = min_step_limit(&item.definition).max(1);
            if game_micros.abs_diff(prev) / max_step > 4000 {
                dropped.push(item.start.id);
                return false;
            }
            item.last_sync_micros = Some(game_micros);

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
                                    apply_cast_cps(
                                        &mut item.points,
                                        CastCpArgs {
                                            caster_pos: c_pos,
                                            caster_quat: c_quat,
                                            target_pose: None,
                                            point_pos: None,
                                            spatial_cps: *spatial_cps,
                                            radius: *radius,
                                            duration_micros: None,
                                        },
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
        self.stream.retire(&dropped);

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

        let live_effects_digest = hash_live_effects(&self.active, game_micros);
        ParticleFrame {
            rows: Vec::new(),
            draws: Vec::new(),
            live_effects_digest,
        }
    }
}

fn projectile_template_key(
    proj: &ProjectileView,
    frame: &WorldFrame<'_>,
    entity_templates: &BTreeMap<EntityId, UnitTemplateId>,
) -> Option<&'static str> {
    if let Some(sid) = proj.source
        && let Some(key) = frame
            .unit(sid)
            .and_then(|u| u.observation().template)
            .or_else(|| entity_templates.get(&sid).copied())
            .and_then(|t| t.key())
    {
        return Some(key);
    }
    match proj.model? {
        ProjectileModel::Hero(h) => dotaoss_core::hero_def(h).map(|d| d.key),
        ProjectileModel::Neutral(n) => dotaoss_core::NeutralKind::of(n)
            .and_then(|k| dotaoss_core::template_key(k.def(), proj.team)),
        ProjectileModel::RangedCreep => {
            dotaoss_core::template_key(&dotaoss_core::RANGED_CREEP, proj.team)
        }
        ProjectileModel::SiegeCreep => {
            dotaoss_core::template_key(&dotaoss_core::SIEGE_CREEP, proj.team)
        }
        ProjectileModel::Tower => dotaoss_core::tower_key(proj.team, 0, 1),
        ProjectileModel::Fountain => dotaoss_core::template_key(&dotaoss_core::FOUNTAIN, proj.team),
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

#[derive(Clone, Copy)]
struct CastCpArgs {
    caster_pos: FxVec3,
    caster_quat: Quat,
    target_pose: Option<(FxVec3, Quat)>,
    point_pos: Option<FxVec3>,
    spatial_cps: CpMask,
    radius: Option<f32>,
    duration_micros: Option<i64>,
}

/// Standard Source 2 Dota spell control-point binding table:
/// - Unit-targeted: `CP0 = caster`, `CP1 = target`.
/// - Ground-targeted: `CP0 = point`, `CP1 = caster` (when spatial) or `splat(radius)` (scalar), `CP2 = caster`.
/// - Self / no-target: `CP0 = caster`, `CP1 = caster` (when spatial) or `splat(radius)`,
///   `CP2 = caster + forward * radius` (when spatial) or `(duration_secs, 0, 0)` (scalar).
fn apply_cast_cps(points: &mut ControlPoints, args: CastCpArgs) {
    let CastCpArgs {
        caster_pos,
        caster_quat,
        target_pose,
        point_pos,
        spatial_cps,
        radius,
        duration_micros,
    } = args;
    if let Some((target_pos, target_quat)) = target_pose {
        points.set_transform(CpIndex::ORIGIN, caster_pos, caster_quat);
        if let Some(cp1) = CpIndex::new(1) {
            points.set_transform(cp1, target_pos, target_quat);
        }
        return;
    }
    if let Some(point_pos) = point_pos {
        points.set_transform(CpIndex::ORIGIN, point_pos, caster_quat);
        if let Some(cp1) = CpIndex::new(1) {
            if spatial_cps.contains_all(CpMask::of(cp1)) {
                points.set_transform(cp1, caster_pos, caster_quat);
            } else {
                points.set_transform(
                    cp1,
                    radius.map_or(caster_pos, FxVec3::splat),
                    Quat::IDENTITY,
                );
            }
        }
        if let Some(cp2) = CpIndex::new(2) {
            points.set_transform(cp2, caster_pos, caster_quat);
        }
        return;
    }
    points.set_transform(CpIndex::ORIGIN, caster_pos, caster_quat);
    let cp1 = CpIndex::new(1);
    let cp1_spatial = cp1.is_some_and(|cp| spatial_cps.contains_all(CpMask::of(cp)));
    if let Some(cp1) = cp1 {
        if cp1_spatial {
            points.set_transform(cp1, caster_pos, caster_quat);
        } else {
            points.set_transform(
                cp1,
                radius.map_or(caster_pos, FxVec3::splat),
                Quat::IDENTITY,
            );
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
        if let Some(info) = hydrate::sprite_renderer_info(&stage.function)
            && let Ok(link) = Link::<Texture>::texture(info.path, Class::Hero, Role::Colour)
        {
            let uv = texture_sheet_uv(pack, assets, link);
            found = Some(SystemSpriteSpec {
                texture: link,
                blend: info.blend,
                orientation: info.orientation,
                uv,
                overbright: info.overbright,
                radius_scale: info.radius_scale,
                alpha_scale: info.alpha_scale,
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

/// History-independent digest over started effects (omits session-counter `EffectId`).
fn hash_live_effects(active: &VecDeque<LiveEffect>, game_micros: i64) -> ResidencyKey {
    let mut visible: Vec<&LiveEffect> = active
        .iter()
        .filter(|item| item.start.at.micros() <= game_micros)
        .collect();
    if visible.is_empty() {
        return ResidencyKey::ZERO;
    }
    visible.sort_by_key(|item| {
        (
            item.start.at.micros(),
            item.ability.map_or(u16::MAX, |a| a.0),
            item.template_hash,
            item.start.variation,
        )
    });
    let mut h = blake3::Hasher::new();
    h.update(b"gemdota2.live_effects.v2");
    h.update(&(visible.len() as u64).to_le_bytes());
    for item in visible {
        h.update(&item.start.at.micros().to_le_bytes());
        h.update(&item.start.variation.to_le_bytes());
        h.update(&[u8::from(item.start.held)]);
        h.update(&item.ability.map_or(u16::MAX, |a| a.0).to_le_bytes());
        h.update(&item.template_hash.to_le_bytes());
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
        let Some(info) = hydrate::sprite_renderer_info(batch.renderer) else {
            return;
        };
        let Ok(link) = Link::<Texture>::texture(info.path, Class::Hero, Role::Colour) else {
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
                blend: info.blend,
                orientation: info.orientation,
                uv,
                overbright: 1.0,
                radius_scale: 1.0,
                alpha_scale: 1.0,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ability_fx_params_preserves_zero_level_alignment() {
        let params = AbilityFxParams {
            ability: "test_spell".into(),
            radius: vec![None, Some(250.0), Some(325.0)],
            duration_secs: vec![None, None, Some(2.5), Some(3.5)],
        };
        assert_eq!(params.radius_for(Some(1)), None);
        assert_eq!(params.radius_for(Some(2)), Some(250.0));
        assert_eq!(params.radius_for(Some(3)), Some(325.0));
        assert_eq!(params.radius_for(Some(4)), Some(325.0));
        assert_eq!(params.duration_secs_for(Some(1)), None);
        assert_eq!(params.duration_secs_for(Some(2)), None);
        assert_eq!(params.duration_secs_for(Some(3)), Some(2.5));
        assert_eq!(params.duration_secs_for(Some(4)), Some(3.5));
    }

    #[test]
    fn apply_cast_cps_covers_unit_ground_and_self_bindings() {
        let caster = FxVec3::new(10.0, 20.0, 30.0);
        let target = FxVec3::new(100.0, 200.0, 30.0);
        let point = FxVec3::new(50.0, 60.0, 30.0);
        let cp1 = CpIndex::new(1).unwrap();
        let cp2 = CpIndex::new(2).unwrap();

        let mut unit_pts = ControlPoints::default();
        apply_cast_cps(
            &mut unit_pts,
            CastCpArgs {
                caster_pos: caster,
                caster_quat: Quat::IDENTITY,
                target_pose: Some((target, Quat::IDENTITY)),
                point_pos: None,
                spatial_cps: CpMask::EMPTY,
                radius: Some(300.0),
                duration_micros: None,
            },
        );
        assert_eq!(unit_pts[CpIndex::ORIGIN].pos, caster);
        assert_eq!(unit_pts[cp1].pos, target);

        let mut ground_pts = ControlPoints::default();
        apply_cast_cps(
            &mut ground_pts,
            CastCpArgs {
                caster_pos: caster,
                caster_quat: Quat::IDENTITY,
                target_pose: None,
                point_pos: Some(point),
                spatial_cps: CpMask::EMPTY,
                radius: Some(275.0),
                duration_micros: None,
            },
        );
        assert_eq!(ground_pts[CpIndex::ORIGIN].pos, point);
        assert_eq!(ground_pts[cp1].pos, FxVec3::splat(275.0));
        assert_eq!(ground_pts[cp2].pos, caster);

        let mut self_pts = ControlPoints::default();
        apply_cast_cps(
            &mut self_pts,
            CastCpArgs {
                caster_pos: caster,
                caster_quat: Quat::IDENTITY,
                target_pose: None,
                point_pos: None,
                spatial_cps: CpMask::of(cp1).union(CpMask::of(cp2)),
                radius: Some(315.0),
                duration_micros: Some(2_000_000),
            },
        );
        assert_eq!(self_pts[CpIndex::ORIGIN].pos, caster);
        assert_eq!(self_pts[cp1].pos, caster);
        assert_eq!(self_pts[cp2].pos, caster + FxVec3::new(315.0, 0.0, 0.0));
    }
}
