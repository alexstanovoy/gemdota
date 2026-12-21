//! Bounded `EffectStream` lifecycle + GPU-evaluated live particle effect coordinator.
//! Pure CPU: zero `wgpu`, zero direct `heatel` (drives real `dotaoss` spell, buff, and
//! projectile control points for `gemdota2_particles::gpu::compute::Evaluator`).
use crate::{hydrate, world_overlay};
use dotaoss_proto::{
    AbilityId, Angle, EntityId, Fixed, Inflictor, ProjectileModel, ProjectileView, SlotId, Team,
    UnitKind, UnitView, Vec2,
};
use gemdota2_assets::{
    AssetState, Assets, Link, MatchDescriptor, Pack, Texture, UnitCombatMeta,
    dota_7029_constants::{
        SELECTION_RING_ACTIVE_CP1, SELECTION_RING_CP2_ALPHA, SELECTION_RING_CP2_HERO_FLAG,
        SELECTION_RING_CP2_NON_HERO_FLAG, SELECTION_RING_HOVER_ALLY_CP1,
        SELECTION_RING_HOVER_ENEMY_CP1, SELECTION_RING_HOVER_SELECTED_CP1,
        SELECTION_RING_SECONDARY_CP1, SELECTION_SELECTED_RING_PARTICLE, SELECTION_UNIT_PARTICLE,
    },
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
    geometry::{Terrain as FxTerrain, Trace as FxTrace},
    gpu::{Particle, State as FxGpuState},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

const MAX_ACTIVE_CAST_EFFECTS: usize = 48;
const MAX_ACTIVE_PROJECTILE_EFFECTS: usize = 64;
const MAX_ACTIVE_SELECTION_EFFECTS: usize = 32;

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
    pub ignore_fow: bool,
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
    Selection {
        unit_id: EntityId,
        ending_sent: bool,
    },
    SelectionFlash {
        unit_id: EntityId,
    },
}

/// Active unit selection/hover inputs used to drive stock Dota 7029 selection ring `.vpcf`s.
pub struct SelectionRingInputs<'a> {
    pub seat: Option<SlotId>,
    pub viewer_team: Option<Team>,
    pub primary_unit: Option<EntityId>,
    pub selected_units: &'a [EntityId],
    pub hovered_unit: Option<EntityId>,
    pub combat_meta: &'a BTreeMap<String, UnitCombatMeta>,
}

/// Per-frame parameters for `EffectStage::sync_frame`.
pub struct EffectSyncContext<'a> {
    pub frame: Option<&'a WorldFrame<'a>>,
    pub terrain: &'a TerrainGrid,
    pub game_micros: i64,
    pub pack: Option<&'a Pack>,
    pub assets: Option<&'a Assets>,
    pub tracked_textures: &'a BTreeSet<Link<Texture>>,
    pub selection: SelectionRingInputs<'a>,
}

/// One active GPU-evaluated spell/projectile effect managed by `EffectStage`.
pub struct LiveEffect {
    pub ability: Option<AbilityId>,
    pub template: Option<&'static str>,
    pub start: FxStart,
    pub definition: Arc<SystemDefinition>,
    pub points: ControlPoints,
    pub sprites: Vec<Option<SystemSpriteSpec>>,
    binding: EffectBinding,
    last_sync_micros: Option<i64>,
    pending_actions: Vec<FxAction>,
}

impl LiveEffect {
    #[must_use]
    pub fn is_projectile(&self) -> bool {
        matches!(self.binding, EffectBinding::Projectile { .. })
    }

    #[must_use]
    pub fn is_selection(&self) -> bool {
        matches!(
            self.binding,
            EffectBinding::Selection { .. } | EffectBinding::SelectionFlash { .. }
        )
    }

    #[must_use]
    pub fn is_cast(&self) -> bool {
        matches!(self.binding, EffectBinding::Cast { .. })
    }
}

/// Heightfield-backed `gemdota2_particles::geometry::Terrain` implementation for ground-placed
/// and world-colliding stock `.vpcf` particle operators (`C_OP_MovementPlaceOnGround`,
/// `C_INIT_PositionPlaceOnGround`, `C_OP_WorldTraceConstraint`).
#[derive(Debug)]
struct TerrainGridTrace(TerrainGrid);

impl TerrainGridTrace {
    fn fixed_xy(x: f32, y: f32) -> Vec2 {
        const MIN_RAW: f32 = i32::MIN as f32;
        const MAX_RAW: f32 = i32::MAX as f32;
        Vec2 {
            x: Fixed {
                raw: libm::roundf(x * 65536.0).clamp(MIN_RAW, MAX_RAW) as i32,
            },
            y: Fixed {
                raw: libm::roundf(y * 65536.0).clamp(MIN_RAW, MAX_RAW) as i32,
            },
        }
    }

    fn height(&self, x: f32, y: f32) -> f32 {
        self.0.height_at(Self::fixed_xy(x, y)).raw as f32 / 65536.0
    }

    fn normal(&self, x: f32, y: f32) -> FxVec3 {
        const STEP: f32 = 16.0;
        const INV_2STEP: f32 = 1.0 / (2.0 * STEP);
        let dz_dx = (self.height(x + STEP, y) - self.height(x - STEP, y)) * INV_2STEP;
        let dz_dy = (self.height(x, y + STEP) - self.height(x, y - STEP)) * INV_2STEP;
        let nx = -dz_dx;
        let ny = -dz_dy;
        let inv_len = 1.0 / libm::sqrtf(nx * nx + ny * ny + 1.0);
        FxVec3::new(nx * inv_len, ny * inv_len, inv_len)
    }
}

impl FxTerrain for TerrainGridTrace {
    fn trace(&self, start: FxVec3, end: FxVec3) -> FxTrace {
        if !start.is_finite() || !end.is_finite() {
            return FxTrace::Miss;
        }
        let delta = end - start;
        let horiz_sq = delta.x * delta.x + delta.y * delta.y;
        if horiz_sq < 1e-6 {
            let z_ground = self.height(start.x, start.y);
            let z_lo = start.z.min(end.z) - 1e-2;
            let z_hi = start.z.max(end.z) + 1e-2;
            if z_ground >= z_lo && z_ground <= z_hi {
                return FxTrace::Hit {
                    position: FxVec3::new(start.x, start.y, z_ground),
                    normal: self.normal(start.x, start.y),
                };
            }
            return FxTrace::Miss;
        }
        let steps = (libm::ceilf(libm::sqrtf(horiz_sq) / 32.0) as usize).clamp(1, 64);
        let mut prev_t = 0.0_f32;
        let mut prev_diff = start.z - self.height(start.x, start.y);
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let p = start + delta * t;
            let diff = p.z - self.height(p.x, p.y);
            let crossed =
                (prev_diff >= -1e-2 && diff <= 1e-2) || (prev_diff <= 1e-2 && diff >= -1e-2);
            if crossed {
                let mut lo = prev_t;
                let mut hi = t;
                let mut lo_diff = prev_diff;
                for _ in 0..6 {
                    let mid = 0.5 * (lo + hi);
                    let mp = start + delta * mid;
                    let mid_diff = mp.z - self.height(mp.x, mp.y);
                    if (lo_diff >= 0.0 && mid_diff <= 0.0) || (lo_diff <= 0.0 && mid_diff >= 0.0) {
                        hi = mid;
                    } else {
                        lo = mid;
                        lo_diff = mid_diff;
                    }
                }
                let hit_t = 0.5 * (lo + hi);
                let hp = start + delta * hit_t;
                let z = self.height(hp.x, hp.y);
                return FxTrace::Hit {
                    position: FxVec3::new(hp.x, hp.y, z),
                    normal: self.normal(hp.x, hp.y),
                };
            }
            prev_t = t;
            prev_diff = diff;
        }
        FxTrace::Miss
    }
}

/// Pure-CPU effect and particle control-point stage feeding the GPU `Evaluator`.
#[derive(Default)]
pub struct EffectStage {
    stream: EffectStream,
    compiled: BTreeMap<AbilityId, Arc<SystemDefinition>>,
    sprite_templates: BTreeMap<AbilityId, Vec<Option<SystemSpriteSpec>>>,
    unit_projectiles: BTreeMap<String, Arc<SystemDefinition>>,
    unit_projectile_sprites: BTreeMap<String, Vec<Option<SystemSpriteSpec>>>,
    selection_defs: BTreeMap<String, Arc<SystemDefinition>>,
    selection_sprites: BTreeMap<String, Vec<Option<SystemSpriteSpec>>>,
    terrain_handle: Option<Arc<dyn FxTerrain>>,
    pending_selection_flashes: Vec<EntityId>,
    active: VecDeque<LiveEffect>,
    next_projectile_id: u64,
    next_selection_id: u64,
    draws_dropped: u64,
    evicted_effects: u64,
}

/// Filter scope for [`EffectStage::hydrate_scoped`] so 1-hero Demo / Match compiles only
/// active/planned heroes' abilities and observed/planned units' projectiles.
#[derive(Clone, Copy, Default)]
pub struct EffectHydrationScope<'a> {
    pub abilities: Option<&'a BTreeSet<AbilityId>>,
    pub units: Option<&'a BTreeSet<&'a str>>,
}

impl EffectStage {
    pub fn reset_compiled(&mut self) {
        self.stream.clear();
        self.compiled.clear();
        self.sprite_templates.clear();
        self.unit_projectiles.clear();
        self.unit_projectile_sprites.clear();
        self.selection_defs.clear();
        self.selection_sprites.clear();
        self.pending_selection_flashes.clear();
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

    pub fn set_terrain(&mut self, terrain: &TerrainGrid) {
        let handle: Arc<dyn FxTerrain> = Arc::new(TerrainGridTrace(terrain.clone()));
        for effect in &mut self.active {
            effect.points.set_terrain(Arc::clone(&handle));
        }
        self.terrain_handle = Some(handle);
    }

    /// Queue a one-shot stock `select_unit.vpcf` click flash for `unit_id` on explicit selection.
    pub fn queue_selection_flash(&mut self, unit_id: EntityId) {
        if !self.pending_selection_flashes.contains(&unit_id) {
            self.pending_selection_flashes.push(unit_id);
        }
    }

    pub fn clear_active(&mut self) {
        self.stream.clear();
        self.pending_selection_flashes.clear();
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
    pub fn selection_def_count(&self) -> usize {
        self.selection_defs.len()
    }

    #[must_use]
    pub fn active_projectile_effect_count(&self) -> usize {
        self.active.iter().filter(|e| e.is_projectile()).count()
    }

    #[must_use]
    pub fn active_selection_effect_count(&self) -> usize {
        self.active.iter().filter(|e| e.is_selection()).count()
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

    pub fn hydrate_scoped(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        desc: &MatchDescriptor,
        scope: EffectHydrationScope<'_>,
        textures_out: &mut BTreeSet<Link<Texture>>,
    ) -> bool {
        let saw_pending = hydrate::compile_ability_particles_scoped(
            pack,
            assets,
            desc,
            scope.abilities,
            &mut self.compiled,
            textures_out,
        );
        for (&ab_id, def) in &self.compiled {
            self.sprite_templates.entry(ab_id).or_insert_with(|| {
                let mut sprites = Vec::new();
                collect_system_sprites(def, pack, assets, &mut sprites);
                sprites
            });
        }
        let proj_pending = hydrate::compile_unit_projectiles_scoped(
            pack,
            assets,
            desc,
            scope.units,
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
        let sel_pending = hydrate::compile_selection_particles(
            pack,
            assets,
            desc,
            &mut self.selection_defs,
            textures_out,
        );
        for (path, def) in &self.selection_defs {
            self.selection_sprites
                .entry(path.clone())
                .or_insert_with(|| {
                    let mut sprites = Vec::new();
                    collect_system_sprites(def, pack, assets, &mut sprites);
                    for spec in sprites.iter_mut().flatten() {
                        spec.ignore_fow = true;
                    }
                    sprites
                });
        }
        saw_pending || proj_pending || sel_pending
    }

    fn push_live_effect(&mut self, mut effect: LiveEffect) {
        if let Some(handle) = &self.terrain_handle {
            effect.points.set_terrain(Arc::clone(handle));
        }
        let (cap, same_category): (usize, fn(&LiveEffect) -> bool) = match effect.binding {
            EffectBinding::Cast { .. } => (MAX_ACTIVE_CAST_EFFECTS, LiveEffect::is_cast),
            EffectBinding::Projectile { .. } => {
                (MAX_ACTIVE_PROJECTILE_EFFECTS, LiveEffect::is_projectile)
            }
            EffectBinding::Selection { .. } | EffectBinding::SelectionFlash { .. } => {
                (MAX_ACTIVE_SELECTION_EFFECTS, LiveEffect::is_selection)
            }
        };
        let count = self.active.iter().filter(|e| same_category(e)).count();
        if count >= cap
            && let Some(idx) = self.active.iter().position(same_category)
            && let Some(evicted) = self.active.remove(idx)
        {
            self.stream.retire(&[evicted.start.id]);
            self.evicted_effects = self.evicted_effects.saturating_add(1);
        }
        self.active.push_back(effect);
    }

    pub fn observe_tick(&mut self, terrain: &TerrainGrid, ctx: &TickContext<'_>) {
        if self.terrain_handle.is_none() {
            self.set_terrain(terrain);
        }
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
            let continuous = has_continuous_emitter(&definition);
            let duration_micros = if continuous {
                ability_fx_duration_secs(cast.ability(), cast.level())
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
            let radius = ability_fx_radius(cast.ability(), cast.level());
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
                template: None,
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

    /// Synchronize live spell, buff, projectile, and selection-ring control points against
    /// `frame` and emit a canonical `ParticleFrame` digest (zero CPU particle stepping).
    pub fn sync_frame(&mut self, ctx: EffectSyncContext<'_>) -> ParticleFrame {
        let EffectSyncContext {
            frame,
            terrain,
            game_micros,
            pack,
            assets,
            tracked_textures,
            selection,
        } = ctx;
        let combat_meta = selection.combat_meta;
        if self.terrain_handle.is_none() {
            self.set_terrain(terrain);
        }

        // 1. Spawn / update projectile-bound live effects from real `WorldView.projectiles`
        //    (interpolated by `header().fraction`, using cooked `.vmdl_c` attachment heights).
        let mut live_projectile_ids = BTreeSet::new();
        if let Some(frame) = frame {
            let frac = f32::from(frame.header().fraction) / 65536.0;
            for proj in frame.projectiles() {
                live_projectile_ids.insert(proj.id);
                let src_tpl = projectile_template_key(proj, frame);
                let z_lift = src_tpl
                    .and_then(|k| combat_meta.get(k))
                    .and_then(|m| m.attack_attach_z.or_else(|| m.bounds_height.map(|h| h / 2)))
                    .map_or(0.0, f32::from);
                let next_info = frame.projectile_next(proj.id);
                let interp_xy = match next_info {
                    Some((next_xy, dt_ticks)) if dt_ticks > 0 && frac > 0.0 => {
                        let t = (frac / dt_ticks as f32).clamp(0.0, 1.0);
                        let dx = (next_xy.x.raw - proj.pos.x.raw) as f32 * t;
                        let dy = (next_xy.y.raw - proj.pos.y.raw) as f32 * t;
                        Vec2 {
                            x: Fixed {
                                raw: proj.pos.x.raw.saturating_add(libm::roundf(dx) as i32),
                            },
                            y: Fixed {
                                raw: proj.pos.y.raw.saturating_add(libm::roundf(dy) as i32),
                            },
                        }
                    }
                    _ => proj.pos,
                };
                let raw_pos = world_pos(interp_xy, terrain);
                let pos = [raw_pos[0], raw_pos[1], raw_pos[2] + z_lift];
                let quat = facing_quat(proj.facing);
                let vel = if let Some((next_xy, dt_ticks)) = next_info {
                    let base_raw = world_pos(proj.pos, terrain);
                    let next_raw = world_pos(next_xy, terrain);
                    let scale = f32::from(frame.rate().per_second()) / dt_ticks.max(1) as f32;
                    FxVec3::new(
                        (next_raw[0] - base_raw[0]) * scale,
                        (next_raw[1] - base_raw[1]) * scale,
                        (next_raw[2] - base_raw[2]) * scale,
                    )
                } else {
                    FxVec3::ZERO
                };
                let speed = libm::sqrtf(vel.x * vel.x + vel.y * vel.y + vel.z * vel.z);
                let target_pos = proj.target.and_then(|tid| frame.unit(tid)).map(|u| {
                    let obs = u.observation();
                    let t_xy = world_overlay::interpolated_unit_xy(&u);
                    let tp = world_pos(t_xy, terrain);
                    let hit_z = obs
                        .template
                        .and_then(|t| t.key())
                        .and_then(|k| combat_meta.get(k))
                        .and_then(|m| m.hitloc_z.or_else(|| m.bounds_height.map(|h| h / 2)))
                        .map_or(0.0, f32::from);
                    (
                        [tp[0], tp[1], tp[2] + hit_z],
                        facing_quat(Angle {
                            brads: u.transform().facing,
                        }),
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
                    continue;
                }
                let resolved = match proj.inflictor {
                    Some(Inflictor::Ability(ab)) => self.compiled.get(&ab).map(|def| {
                        (
                            Some(ab),
                            None,
                            Arc::clone(def),
                            self.sprite_templates.get(&ab).cloned().unwrap_or_default(),
                        )
                    }),
                    None => src_tpl.and_then(|k| {
                        self.unit_projectiles.get(k).map(|def| {
                            (
                                None,
                                Some(k),
                                Arc::clone(def),
                                self.unit_projectile_sprites
                                    .get(k)
                                    .cloned()
                                    .unwrap_or_default(),
                            )
                        })
                    }),
                    _ => None,
                };
                let Some((ability_opt, template, definition, sprites)) = resolved else {
                    continue;
                };
                self.next_projectile_id = self.next_projectile_id.saturating_add(1);
                let raw_id = (1_u64 << 62) | self.next_projectile_id;
                if let Some(id) = FxEffectId::new(raw_id) {
                    let start = FxStart {
                        at: GameTime::from_micros(game_micros),
                        id,
                        variation: (u64::from(proj.id.generation()) << 32)
                            | u64::from(proj.id.index()),
                        held: true,
                    };
                    let mut points = ControlPoints::default();
                    apply_proj_cps(&mut points);
                    self.push_live_effect(LiveEffect {
                        ability: ability_opt,
                        template,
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

        // 1b. Spawn / update stock Dota 7029 steady selection & hover rings (`selected_ring.vpcf`)
        //     plus one-shot click flashes (`select_unit.vpcf`) on explicit selection clicks.
        let mut live_selections: BTreeSet<EntityId> = BTreeSet::new();
        let pending_flashes = core::mem::take(&mut self.pending_selection_flashes);
        if let Some(frame) = frame
            && !self.selection_defs.is_empty()
        {
            let mut desired: Vec<(EntityId, bool, bool)> = Vec::new();
            for &uid in selection.selected_units {
                if !desired.iter().any(|&(id, _, _)| id == uid) {
                    desired.push((uid, true, selection.hovered_unit == Some(uid)));
                }
            }
            if let Some(hid) = selection.hovered_unit
                && !desired.iter().any(|&(id, _, _)| id == hid)
            {
                desired.push((hid, false, true));
            }
            for (uid, is_selected, is_hovered) in desired {
                let Some(unit) = frame.unit(uid) else {
                    continue;
                };
                let obs = unit.observation();
                if obs.hp <= 0 {
                    continue;
                }
                live_selections.insert(uid);
                let xy = world_overlay::interpolated_unit_xy(&unit);
                let ring_radius = world_overlay::unit_ring_radius(obs, combat_meta);
                let pos = world_pos(xy, terrain);
                let yaw_quat = facing_quat(Angle {
                    brads: unit.transform().facing,
                });
                let is_primary = selection.primary_unit.map_or(
                    selection.selected_units.first().copied() == Some(uid),
                    |p| p == uid,
                );
                let cp1_rgb = selection_ring_cp1(
                    frame,
                    obs,
                    selection.seat,
                    selection.viewer_team,
                    is_selected,
                    is_primary,
                    is_hovered,
                );
                let cp2_flag = if obs.kind == UnitKind::Hero {
                    SELECTION_RING_CP2_HERO_FLAG
                } else {
                    SELECTION_RING_CP2_NON_HERO_FLAG
                };
                let apply_sel_cps = |points: &mut ControlPoints| {
                    let origin = FxVec3::from_array(pos);
                    points.set_transform(CpIndex::ORIGIN, origin, yaw_quat);
                    if let Some(cp4) = CpIndex::new(4) {
                        points.set_transform(cp4, origin, yaw_quat);
                    }
                    if let Some(cp5) = CpIndex::new(5) {
                        points.set_transform(cp5, origin, yaw_quat);
                    }
                    if let Some(cp1) = CpIndex::new(1) {
                        points.set(
                            cp1,
                            ControlPoint {
                                pos: FxVec3::from_array(cp1_rgb),
                                ..ControlPoint::default()
                            },
                        );
                    }
                    if let Some(cp2) = CpIndex::new(2) {
                        points.set(
                            cp2,
                            ControlPoint {
                                pos: FxVec3::new(ring_radius, SELECTION_RING_CP2_ALPHA, cp2_flag),
                                ..ControlPoint::default()
                            },
                        );
                    }
                };
                if let Some(existing) = self.active.iter_mut().find(|item| {
                    matches!(
                        item.binding,
                        EffectBinding::Selection {
                            unit_id,
                            ending_sent: false,
                        } if unit_id == uid
                    )
                }) {
                    apply_sel_cps(&mut existing.points);
                    continue;
                }
                if let Some(definition) = self.selection_defs.get(SELECTION_SELECTED_RING_PARTICLE)
                {
                    let definition = Arc::clone(definition);
                    let sprites = self
                        .selection_sprites
                        .get(SELECTION_SELECTED_RING_PARTICLE)
                        .cloned()
                        .unwrap_or_default();
                    self.next_selection_id = self.next_selection_id.saturating_add(1);
                    let raw_id = (1_u64 << 61) | self.next_selection_id;
                    if let Some(id) = FxEffectId::new(raw_id) {
                        let start = FxStart {
                            at: GameTime::from_micros(game_micros),
                            id,
                            variation: (u64::from(uid.generation()) << 32) | u64::from(uid.index()),
                            held: true,
                        };
                        let mut points = ControlPoints::default();
                        apply_sel_cps(&mut points);
                        self.push_live_effect(LiveEffect {
                            ability: None,
                            template: Some(SELECTION_SELECTED_RING_PARTICLE),
                            start,
                            definition,
                            points,
                            sprites,
                            binding: EffectBinding::Selection {
                                unit_id: uid,
                                ending_sent: false,
                            },
                            last_sync_micros: Some(game_micros),
                            pending_actions: Vec::new(),
                        });
                    }
                }
            }

            // One-shot click flash (`select_unit.vpcf`) on explicit selection clicks only.
            if !pending_flashes.is_empty()
                && let Some(flash_def) = self.selection_defs.get(SELECTION_UNIT_PARTICLE).cloned()
            {
                let flash_sprites = self
                    .selection_sprites
                    .get(SELECTION_UNIT_PARTICLE)
                    .cloned()
                    .unwrap_or_default();
                for uid in pending_flashes {
                    let Some(unit) = frame.unit(uid) else {
                        continue;
                    };
                    let obs = unit.observation();
                    if obs.hp <= 0 {
                        continue;
                    }
                    let xy = world_overlay::interpolated_unit_xy(&unit);
                    let ring_radius = world_overlay::unit_ring_radius(obs, combat_meta);
                    let pos = FxVec3::from_array(world_pos(xy, terrain));
                    let yaw_quat = facing_quat(Angle {
                        brads: unit.transform().facing,
                    });
                    let friendly =
                        is_unit_friendly(frame, obs, selection.seat, selection.viewer_team);
                    let flash_rgb = if friendly {
                        SELECTION_RING_HOVER_ALLY_CP1
                    } else {
                        SELECTION_RING_HOVER_ENEMY_CP1
                    };
                    self.next_selection_id = self.next_selection_id.saturating_add(1);
                    let raw_id = (1_u64 << 61) | self.next_selection_id;
                    if let Some(id) = FxEffectId::new(raw_id) {
                        let start = FxStart {
                            at: GameTime::from_micros(game_micros),
                            id,
                            variation: (1_u64 << 63)
                                | (u64::from(uid.generation()) << 32)
                                | u64::from(uid.index()),
                            held: false,
                        };
                        let mut points = ControlPoints::default();
                        points.set_transform(CpIndex::ORIGIN, pos, yaw_quat);
                        if let Some(cp1) = CpIndex::new(1) {
                            points.set(
                                cp1,
                                ControlPoint {
                                    pos: FxVec3::from_array(flash_rgb),
                                    ..ControlPoint::default()
                                },
                            );
                        }
                        if let Some(cp2) = CpIndex::new(2) {
                            points.set(
                                cp2,
                                ControlPoint {
                                    pos: FxVec3::new(
                                        ring_radius,
                                        SELECTION_RING_CP2_ALPHA,
                                        SELECTION_RING_CP2_NON_HERO_FLAG,
                                    ),
                                    ..ControlPoint::default()
                                },
                            );
                        }
                        self.push_live_effect(LiveEffect {
                            ability: None,
                            template: Some(SELECTION_UNIT_PARTICLE),
                            start,
                            definition: Arc::clone(&flash_def),
                            points,
                            sprites: flash_sprites.clone(),
                            binding: EffectBinding::SelectionFlash { unit_id: uid },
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
                            let c_xy = world_overlay::interpolated_unit_xy(&c_unit);
                            let c_pos = FxVec3::from_array(world_pos(c_xy, terrain));
                            let c_quat = facing_quat(Angle {
                                brads: c_unit.transform().facing,
                            });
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
                            let t_xy = world_overlay::interpolated_unit_xy(&t_unit);
                            item.points.set_transform(
                                cp1,
                                FxVec3::from_array(world_pos(t_xy, terrain)),
                                facing_quat(Angle {
                                    brads: t_unit.transform().facing,
                                }),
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
                EffectBinding::Selection {
                    unit_id,
                    ending_sent,
                } => {
                    if !*ending_sent && !live_selections.contains(unit_id) {
                        item.pending_actions.push(FxAction::Destroy);
                        item.pending_actions.push(FxAction::Release);
                        *ending_sent = true;
                    }
                }
                EffectBinding::SelectionFlash { unit_id } => {
                    if let Some(frame) = frame
                        && let Some(unit) = frame.unit(*unit_id)
                    {
                        let xy = world_overlay::interpolated_unit_xy(&unit);
                        item.points.set_transform(
                            CpIndex::ORIGIN,
                            FxVec3::from_array(world_pos(xy, terrain)),
                            facing_quat(Angle {
                                brads: unit.transform().facing,
                            }),
                        );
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

fn is_unit_friendly(
    frame: &WorldFrame<'_>,
    unit: &UnitView,
    seat: Option<SlotId>,
    viewer_team: Option<Team>,
) -> bool {
    if seat.is_some_and(|s| frame.unit_controllable_by(unit, s)) {
        return true;
    }
    match viewer_team {
        Some(vt) => unit.team == vt,
        None => unit.team == Team::Radiant,
    }
}

fn selection_ring_cp1(
    frame: &WorldFrame<'_>,
    unit: &UnitView,
    seat: Option<SlotId>,
    viewer_team: Option<Team>,
    is_selected: bool,
    is_primary: bool,
    is_hovered: bool,
) -> [f32; 3] {
    let friendly = is_unit_friendly(frame, unit, seat, viewer_team);
    if is_selected && is_hovered {
        return if friendly {
            SELECTION_RING_HOVER_SELECTED_CP1
        } else {
            SELECTION_RING_HOVER_ENEMY_CP1
        };
    }
    if is_selected {
        return if is_primary {
            SELECTION_RING_ACTIVE_CP1
        } else {
            SELECTION_RING_SECONDARY_CP1
        };
    }
    if friendly {
        SELECTION_RING_HOVER_ALLY_CP1
    } else {
        SELECTION_RING_HOVER_ENEMY_CP1
    }
}

fn projectile_template_key(proj: &ProjectileView, frame: &WorldFrame<'_>) -> Option<&'static str> {
    if let Some(sid) = proj.source
        && let Some(key) = frame
            .unit(sid)
            .and_then(|u| u.observation().template)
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
    let is_ring_loop = def
        .initializers
        .iter()
        .any(|s| matches!(s.function, FxInit::RingWave { .. }));
    let mut found = None;
    for stage in &def.renderers {
        if let Some(info) = hydrate::sprite_renderer_info(&stage.function).or_else(|| {
            is_ring_loop
                .then(|| hydrate::rope_loop_renderer_info(&stage.function))
                .flatten()
        }) && let Ok(link) = Link::<Texture>::texture(info.path, Class::Hero, Role::Colour)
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
                ignore_fow: false,
            });
            break;
        }
        if let Some(proj) = hydrate::projected_renderer_spec(&stage.function, pack, assets) {
            let mut uv = texture_sheet_uv(pack, assets, proj.texture);
            if proj.flip_horizontal {
                uv.swap(0, 2);
            }
            found = Some(SystemSpriteSpec {
                texture: proj.texture,
                blend: proj.blend,
                orientation: proj.orientation,
                uv,
                overbright: proj.overbright,
                radius_scale: proj.radius_scale,
                alpha_scale: proj.alpha_scale,
                ignore_fow: false,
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
            item.template.unwrap_or(""),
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
        let tpl = item.template.unwrap_or("");
        h.update(&(tpl.len() as u32).to_le_bytes());
        h.update(tpl.as_bytes());
        for cp_raw in 0..6usize {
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
        let tex_opt = pack.key(link).and_then(|key| match assets.get(key) {
            AssetState::Ready(tex) => Some(tex),
            _ => None,
        });
        let seq_uv = |seq: u32| -> [f32; 4] {
            let Some(tex) = tex_opt else {
                return [0.0, 0.0, 1.0, 1.0];
            };
            let seqs = tex.sequences();
            seqs.get(seq as usize)
                .or_else(|| seqs.first())
                .and_then(|s| s.frames.first())
                .and_then(|f| f.images.first())
                .map_or([0.0, 0.0, 1.0, 1.0], |i| i.cropped)
        };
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
        let mut run_uv: Option<[f32; 4]> = None;
        let mut run_count: u32 = 0;
        let flush_run = |draws: &mut Vec<ParticleDraw>,
                         dropped: &mut Option<&mut u64>,
                         uv: [f32; 4],
                         count: u32| {
            if count == 0 {
                return;
            }
            if draws.len() >= MAX_PARTICLE_DRAWS {
                if let Some(counter) = dropped.as_deref_mut() {
                    *counter = counter.saturating_add(1);
                }
                return;
            }
            draws.push(ParticleDraw {
                texture: link,
                texture_key: ResidencyKey::from_link(link),
                count,
                blend: info.blend,
                orientation: info.orientation,
                uv,
                overbright: 1.0,
                radius_scale: 1.0,
                alpha_scale: 1.0,
                ignore_fow: false,
            });
        };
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
            let overbright = sample.paint.map_or(1.0, |p| p.overbright);
            row.color = sample.color.to_array().map(|x| x * overbright);
            row.alpha = sample.alpha;
            row.alpha2 = 1.0;
            row.rotation = sample.roll;
            if row
                .position
                .iter()
                .chain(&row.previous)
                .all(|x| (-32768.0..32768.0).contains(x))
            {
                let uv = seq_uv(sample.sequence);
                if let Some(prev_uv) = run_uv
                    && prev_uv != uv
                {
                    flush_run(sink.draws, &mut sink.draws_dropped, prev_uv, run_count);
                    run_count = 0;
                }
                run_uv = Some(uv);
                sink.rows.push(to_particle_row(row));
                run_count += 1;
            }
        }
        if let Some(uv) = run_uv {
            flush_run(sink.draws, &mut sink.draws_dropped, uv, run_count);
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

fn dec_level_positive(levels: &[dotaoss_core::Dec], level: Option<u8>) -> Option<f32> {
    if levels.is_empty() {
        return None;
    }
    let idx = level
        .and_then(|l| usize::from(l).checked_sub(1))
        .unwrap_or(0);
    let dec = levels.get(idx).or_else(|| levels.last()).copied()?;
    (dec.0 > 0).then(|| dec.0 as f32 / 1000.0)
}

fn ability_fx_radius(ability: AbilityId, level: Option<u8>) -> Option<f32> {
    let key = dotaoss_core::ability_def(ability)?.key;
    let data = dotaoss_core::ability_data(key)?;
    let val = data
        .values
        .iter()
        .find(|v| v.name == "radius" && v.aoe && v.levels.iter().any(|d| d.0 > 0))
        .or_else(|| {
            data.values
                .iter()
                .find(|v| v.aoe && v.levels.iter().any(|d| d.0 > 0))
        })?;
    dec_level_positive(val.levels, level)
}

fn ability_fx_duration_secs(ability: AbilityId, level: Option<u8>) -> Option<f32> {
    let key = dotaoss_core::ability_def(ability)?.key;
    let data = dotaoss_core::ability_data(key)?;
    if let Some(val) = data
        .values
        .iter()
        .find(|v| {
            v.name.eq_ignore_ascii_case("abilityduration") && v.levels.iter().any(|d| d.0 > 0)
        })
        .or_else(|| {
            data.values.iter().find(|v| {
                v.name.eq_ignore_ascii_case("abilitychanneltime")
                    && v.levels.iter().any(|d| d.0 > 0)
            })
        })
    {
        return dec_level_positive(val.levels, level);
    }
    if !data.channel.is_empty() && data.channel.iter().any(|ms| ms.0 > 0) {
        let idx = level
            .and_then(|l| usize::from(l).checked_sub(1))
            .unwrap_or(0);
        let ms = data
            .channel
            .get(idx)
            .or_else(|| data.channel.last())
            .copied()?;
        return (ms.0 > 0).then(|| ms.0 as f32 / 1000.0);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dec_level_positive_preserves_zero_level_alignment() {
        use dotaoss_core::Dec;
        let levels = [Dec::of("0"), Dec::of("250"), Dec::of("325")];
        assert_eq!(dec_level_positive(&levels, Some(1)), None);
        assert_eq!(dec_level_positive(&levels, Some(2)), Some(250.0));
        assert_eq!(dec_level_positive(&levels, Some(3)), Some(325.0));
        assert_eq!(dec_level_positive(&levels, Some(4)), Some(325.0));
        // Real dotaoss_core ability lookup: first registered ability with an AoE radius value.
        let sample = dotaoss_core::ABILITIES
            .iter()
            .find(|a| {
                dotaoss_core::ability_data(a.key).is_some_and(|d| {
                    d.values
                        .iter()
                        .any(|v| v.aoe && v.levels.iter().any(|x| x.0 > 0))
                })
            })
            .expect("at least one AoE ability in dotaoss_core");
        assert!(ability_fx_radius(sample.id, Some(1)).is_some_and(|r| r > 0.0));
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

    #[test]
    fn terrain_grid_trace_hits_flat_and_sloped_ground_with_unit_normals() {
        let flat = TerrainGridTrace(TerrainGrid::flat(Fixed::from_int(128)));
        match flat.trace(
            FxVec3::new(100.0, 200.0, 512.0),
            FxVec3::new(100.0, 200.0, -512.0),
        ) {
            FxTrace::Hit { position, normal } => {
                assert!((position.z - 128.0).abs() < 1e-3);
                assert!((normal - FxVec3::Z).length() < 1e-4);
            }
            other => panic!("expected vertical ground hit, got {other:?}"),
        }
        assert_eq!(
            flat.trace(FxVec3::new(0.0, 0.0, 400.0), FxVec3::new(0.0, 0.0, 200.0)),
            FxTrace::Miss
        );
        // Sloped terrain: z = 128 at x=0, z = 256 at x=256 (slope dz/dx = 0.5).
        let grid = TerrainGrid::from_heights(
            Vec2::from_ints(0, 0),
            Fixed::from_int(256),
            [2, 2],
            vec![
                Fixed::from_int(128).raw,
                Fixed::from_int(256).raw,
                Fixed::from_int(128).raw,
                Fixed::from_int(256).raw,
            ],
        )
        .unwrap();
        let sloped = TerrainGridTrace(grid);
        match sloped.trace(
            FxVec3::new(128.0, 128.0, 400.0),
            FxVec3::new(128.0, 128.0, 0.0),
        ) {
            FxTrace::Hit { position, normal } => {
                assert!((position.z - 192.0).abs() < 1e-2);
                assert!(normal.is_normalized());
                assert!(normal.x < -0.3 && normal.z > 0.8);
            }
            other => panic!("expected sloped ground hit, got {other:?}"),
        }
    }
}
