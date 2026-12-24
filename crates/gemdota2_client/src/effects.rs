//! Bounded `EffectStream` lifecycle + GPU-evaluated live particle effect coordinator.
//! Pure CPU: zero `wgpu`, zero direct `heatel` (drives real `dotaoss` spell, buff, and
//! projectile control points for `gemdota2_particles::gpu::compute::Evaluator`).
use crate::{
    cast::{ActorPoses, AttachmentPose, WindupCue, root_of},
    hydrate::{self, Hydrated, ParticleTree, WindupEffect},
    trees::{Fall, Trees},
    world_overlay,
};
use dotaoss_proto::{
    AbilityId, Angle, EntityId, Fixed, Inflictor, ProjectileModel, ProjectileView, SlotId, Team,
    UnitKind, UnitView, Vec2,
};
use gemdota2_assets::{
    Assets, Link, MatchDescriptor, Pack, Texture, UnitCombatMeta,
    dota_7029_constants::{
        SELECTION_RING_ACTIVE_CP1, SELECTION_RING_CP2_ALPHA, SELECTION_RING_CP2_HERO_FLAG,
        SELECTION_RING_CP2_NON_HERO_FLAG, SELECTION_RING_HOVER_ALLY_CP1,
        SELECTION_RING_HOVER_ENEMY_CP1, SELECTION_RING_HOVER_SELECTED_CP1,
        SELECTION_RING_SECONDARY_CP1, SELECTION_SELECTED_RING_PARTICLE, SELECTION_UNIT_PARTICLE,
    },
    texture::Class,
};
use gemdota2_draw::{
    MAX_PARTICLE_DRAWS, ParticleDraw, ParticleFrame, ParticleRow, ResidencyKey, SpriteShape,
};
use gemdota2_engine::api::{
    CastAim, EffectStream, GameTime, TerrainGrid, TickContext, WorldFrame, WorldPoint,
};
use gemdota2_particles::{
    Action as FxAction, ControlPoint, ControlPoints, CpIndex, CpMask, CpuParticleSim,
    EffectId as FxEffectId, Force as FxForce, Initializer as FxInit, Operator as FxOp, PreEmission,
    Quat, Start as FxStart, Vec3 as FxVec3,
    bridge::{SystemDefinition, Update as FxUpdate},
    emit::Mode as EmitMode,
    geometry::{Terrain as FxTerrain, Trace as FxTrace},
    gpu::{Particle, State as FxGpuState},
    turn_about,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

mod aim;
mod cast_range;
mod flight;
mod missile;
mod windup;

pub(crate) use aim::face_the_ends;
pub use cast_range::CastRange;
pub(crate) use cast_range::{RING_PIECES, lay_reach};
use missile::{Figures, Homing};
use windup::{Surroundings, Windup};

const MAX_ACTIVE_CAST_EFFECTS: usize = 48;
const MAX_ACTIVE_PROJECTILE_EFFECTS: usize = 64;
const MAX_ACTIVE_WINDUP_EFFECTS: usize = 64;
const MAX_ACTIVE_SELECTION_EFFECTS: usize = 32;
/// More than the towers and camps of a map.
const MAX_ACTIVE_MARKERS: usize = 64;
/// Longer than any mark takes to come up: a second and a half for the box of a camp.
const MARK_SETTLES_MICROS: i64 = 1_600_000;
const MAX_ACTIVE_BURSTS: usize = 32;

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
        /// How a homing missile gets from hand to target. None for any other.
        homing: Option<Homing>,
        ending_sent: bool,
    },
    Windup(Windup),
    Selection {
        unit_id: EntityId,
        ending_sent: bool,
    },
    SelectionFlash {
        unit_id: EntityId,
    },
    CastRange(CastRange),
    /// What a cast that is aimed by a drag covers.
    Aim,
    Marker {
        key: (&'static str, u64),
        ending_sent: bool,
    },
    /// Of something that happened to the world itself, over by itself.
    Burst,
}

/// An effect laid over the world for as long as every frame asks for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    /// Tells it from all others of the same system.
    pub key: u64,
    pub system: &'static str,
    /// Its control points by number.
    pub points: Vec<(u8, [f32; 3])>,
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
    pub selection: SelectionRingInputs<'a>,
    pub cast_range: Option<CastRange>,
    pub cast_aim: Option<CastAim>,
    pub poses: &'a ActorPoses<'a>,
    /// What windups have started since the last frame.
    pub cues: Vec<WindupCue>,
    pub markers: Vec<Marker>,
    /// The trees that came down since the last frame.
    pub falls: Vec<Fall>,
}

/// One active GPU-evaluated spell/projectile effect managed by `EffectStage`.
pub struct LiveEffect {
    pub ability: Option<AbilityId>,
    pub template: Option<&'static str>,
    pub start: FxStart,
    pub tree: ParticleTree,
    /// The points it started with, if they had moved on by the first frame it was seen on.
    pub launch: Option<Box<ControlPoints>>,
    pub points: ControlPoints,
    binding: EffectBinding,
    last_sync_micros: Option<i64>,
    pending_actions: Vec<FxAction>,
}

impl LiveEffect {
    #[must_use]
    pub fn is_projectile(&self) -> bool {
        matches!(self.binding, EffectBinding::Projectile { .. })
    }

    fn follows(&self, missile: EntityId) -> bool {
        matches!(
            self.binding,
            EffectBinding::Projectile { projectile_id, .. } if projectile_id == missile
        )
    }

    /// Where its control points 0 to 3 and 9 stand. Those of a missile are where it was launched,
    /// where it is to land, its speed along X, the missile itself and the hand it left.
    #[must_use]
    pub fn missile_points(&self) -> [[f32; 3]; 5] {
        [0, 1, 2, 3, 9].map(|index| {
            CpIndex::new(index).map_or([0.0; 3], |point| self.points[point].pos.to_array())
        })
    }

    #[must_use]
    pub fn is_windup(&self) -> bool {
        matches!(self.binding, EffectBinding::Windup(_))
    }

    #[must_use]
    pub fn is_selection(&self) -> bool {
        matches!(
            self.binding,
            EffectBinding::Selection { .. }
                | EffectBinding::SelectionFlash { .. }
                | EffectBinding::CastRange(_)
                | EffectBinding::Aim
        )
    }

    #[must_use]
    pub fn is_marker(&self) -> bool {
        matches!(self.binding, EffectBinding::Marker { .. })
    }

    #[must_use]
    pub fn is_burst(&self) -> bool {
        matches!(self.binding, EffectBinding::Burst)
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

    fn ground(&self, x: f32, y: f32) -> f32 {
        self.0.height_at(Self::fixed_xy(x, y)).raw as f32 / 65536.0
    }

    fn surface(&self, x: f32, y: f32) -> f32 {
        self.0.surface_at(Self::fixed_xy(x, y)).raw as f32 / 65536.0
    }

    fn normal(height: impl Fn(f32, f32) -> f32, x: f32, y: f32) -> FxVec3 {
        const STEP: f32 = 16.0;
        const INV_2STEP: f32 = 1.0 / (2.0 * STEP);
        let dz_dx = (height(x + STEP, y) - height(x - STEP, y)) * INV_2STEP;
        let dz_dy = (height(x, y + STEP) - height(x, y - STEP)) * INV_2STEP;
        let nx = -dz_dx;
        let ny = -dz_dy;
        let inv_len = 1.0 / libm::sqrtf(nx * nx + ny * ny + 1.0);
        FxVec3::new(nx * inv_len, ny * inv_len, inv_len)
    }

    /// Where the way from `start` to `end` first meets a surface this high.
    fn meet(height: impl Fn(f32, f32) -> f32, start: FxVec3, end: FxVec3) -> FxTrace {
        if !start.is_finite() || !end.is_finite() {
            return FxTrace::Miss;
        }
        let delta = end - start;
        let horiz_sq = delta.x * delta.x + delta.y * delta.y;
        if horiz_sq < 1e-6 {
            let z_ground = height(start.x, start.y);
            let z_lo = start.z.min(end.z) - 1e-2;
            let z_hi = start.z.max(end.z) + 1e-2;
            if z_ground >= z_lo && z_ground <= z_hi {
                return FxTrace::Hit {
                    position: FxVec3::new(start.x, start.y, z_ground),
                    normal: Self::normal(&height, start.x, start.y),
                };
            }
            return FxTrace::Miss;
        }
        let steps = (libm::ceilf(libm::sqrtf(horiz_sq) / 32.0) as usize).clamp(1, 64);
        let mut prev_t = 0.0_f32;
        let mut prev_diff = start.z - height(start.x, start.y);
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let p = start + delta * t;
            let diff = p.z - height(p.x, p.y);
            let crossed =
                (prev_diff >= -1e-2 && diff <= 1e-2) || (prev_diff <= 1e-2 && diff >= -1e-2);
            if crossed {
                let mut lo = prev_t;
                let mut hi = t;
                let mut lo_diff = prev_diff;
                for _ in 0..6 {
                    let mid = 0.5 * (lo + hi);
                    let mp = start + delta * mid;
                    let mid_diff = mp.z - height(mp.x, mp.y);
                    if (lo_diff >= 0.0 && mid_diff <= 0.0) || (lo_diff <= 0.0 && mid_diff >= 0.0) {
                        hi = mid;
                    } else {
                        lo = mid;
                        lo_diff = mid_diff;
                    }
                }
                let hit_t = 0.5 * (lo + hi);
                let hp = start + delta * hit_t;
                let z = height(hp.x, hp.y);
                return FxTrace::Hit {
                    position: FxVec3::new(hp.x, hp.y, z),
                    normal: Self::normal(&height, hp.x, hp.y),
                };
            }
            prev_t = t;
            prev_diff = diff;
        }
        FxTrace::Miss
    }
}

impl FxTerrain for TerrainGridTrace {
    fn trace(&self, start: FxVec3, end: FxVec3) -> FxTrace {
        Self::meet(|x, y| self.ground(x, y), start, end)
    }

    fn trace_to_water(&self, start: FxVec3, end: FxVec3) -> FxTrace {
        Self::meet(|x, y| self.surface(x, y), start, end)
    }
}

/// Pure-CPU effect and particle control-point stage feeding the GPU `Evaluator`.
#[derive(Default)]
pub struct EffectStage {
    stream: EffectStream,
    compiled: BTreeMap<AbilityId, ParticleTree>,
    unit_projectiles: BTreeMap<String, ParticleTree>,
    windups: BTreeMap<String, WindupEffect>,
    selection_defs: BTreeMap<String, ParticleTree>,
    terrain_handle: Option<Arc<dyn FxTerrain>>,
    pending_selection_flashes: Vec<EntityId>,
    active: VecDeque<LiveEffect>,
    next_projectile_id: u64,
    next_selection_id: u64,
    /// When the frame before was.
    last_sync: Option<i64>,
    draws_dropped: u64,
    evicted_effects: u64,
}

/// Filter scope for [`EffectStage::hydrate_scoped`] so 1-hero Demo / Match compiles only
/// active/planned heroes' abilities and observed/planned units' projectiles.
#[derive(Clone, Copy, Default)]
pub struct EffectHydrationScope<'a> {
    pub abilities: Option<&'a BTreeSet<AbilityId>>,
    pub units: Option<&'a BTreeSet<&'a str>>,
    /// The particle systems windups may start. There are none without a list.
    pub windups: Option<&'a BTreeSet<&'a str>>,
    /// Whose falls have effects of their own.
    pub trees: Option<&'a Trees>,
}

impl EffectStage {
    pub fn reset_compiled(&mut self) {
        self.stream.clear();
        self.compiled.clear();
        self.unit_projectiles.clear();
        self.windups.clear();
        self.selection_defs.clear();
        self.pending_selection_flashes.clear();
        self.active.clear();
        self.last_sync = None;
        self.draws_dropped = 0;
        self.evicted_effects = 0;
    }

    #[must_use]
    pub fn draws_dropped(&self) -> u64 {
        self.draws_dropped
    }

    pub fn record_draws_dropped(&mut self, count: u64) {
        self.draws_dropped = self.draws_dropped.saturating_add(count);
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
        self.last_sync = None;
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
        hydrated: &mut Hydrated,
    ) -> bool {
        let saw_pending = hydrate::compile_ability_particles_scoped(
            pack,
            assets,
            desc,
            scope.abilities,
            &mut self.compiled,
            hydrated,
        );
        let proj_pending = hydrate::compile_unit_projectiles_scoped(
            pack,
            assets,
            desc,
            scope.units,
            &mut self.unit_projectiles,
            hydrated,
        );
        let mut windup_pending = false;
        for &system in scope.windups.into_iter().flatten() {
            if self.windups.contains_key(system) {
                continue;
            }
            let (effect, pending) = hydrate::compile_windup_effect(pack, assets, system, hydrated);
            windup_pending |= pending;
            self.windups
                .extend(effect.map(|effect| (system.to_owned(), effect)));
        }
        let defs = &mut self.selection_defs;
        let marks = &desc.selection_particles;
        let falls = scope.trees.into_iter().flat_map(Trees::effects);
        let named_pending =
            hydrate::compile_named_particles(pack, assets, marks, Class::Hero, defs, hydrated)
                | hydrate::compile_named_particles(
                    pack,
                    assets,
                    falls,
                    Class::World,
                    defs,
                    hydrated,
                );
        // An effect stays compiled while what it draws with may be given up and loaded again.
        let trees: Vec<_> = self.trees_in(scope).collect();
        let textures = trees.iter().flat_map(|tree| tree.textures());
        let textures = textures.filter(|&link| hydrate::is_loaded(pack, assets, link));
        hydrated.particle_textures.extend(textures);
        let models = trees.iter().flat_map(|tree| tree.models.iter());
        let models = models.map(|&(_, model)| model);
        let models = models.filter(|model| hydrate::is_loaded(pack, assets, model.link));
        hydrated.particle_models = models.collect();
        saw_pending || proj_pending || windup_pending || named_pending
    }

    /// The effects in `scope`, of all that were compiled for this and earlier matches.
    fn trees_in<'a>(
        &'a self,
        scope: EffectHydrationScope<'a>,
    ) -> impl Iterator<Item = &'a ParticleTree> {
        let abilities = self.compiled.iter();
        let abilities =
            abilities.filter(move |(id, _)| scope.abilities.is_none_or(|some| some.contains(id)));
        let projectiles = self
            .unit_projectiles
            .iter()
            .filter(move |(name, _)| scope.units.is_none_or(|some| some.contains(name.as_str())));
        let windups = scope.windups.into_iter().flatten();
        let windups = windups.filter_map(|&system| Some(&self.windups.get(system)?.tree));
        let abilities = abilities.map(|(_, tree)| tree);
        let projectiles = projectiles.map(|(_, tree)| tree);
        let selections = self.selection_defs.values();
        abilities
            .chain(projectiles)
            .chain(windups)
            .chain(selections)
    }

    fn runs(&self, id: FxEffectId) -> bool {
        self.active.iter().any(|effect| effect.start.id == id)
    }

    fn push_live_effect(&mut self, mut effect: LiveEffect) {
        if let Some(handle) = &self.terrain_handle {
            effect.points.set_terrain(Arc::clone(handle));
            if let Some(launch) = &mut effect.launch {
                launch.set_terrain(Arc::clone(handle));
            }
        }
        let (cap, same_category): (usize, fn(&LiveEffect) -> bool) = match effect.binding {
            EffectBinding::Cast { .. } => (MAX_ACTIVE_CAST_EFFECTS, LiveEffect::is_cast),
            EffectBinding::Projectile { .. } => {
                (MAX_ACTIVE_PROJECTILE_EFFECTS, LiveEffect::is_projectile)
            }
            EffectBinding::Windup(_) => (MAX_ACTIVE_WINDUP_EFFECTS, LiveEffect::is_windup),
            EffectBinding::Selection { .. }
            | EffectBinding::SelectionFlash { .. }
            | EffectBinding::CastRange(_)
            | EffectBinding::Aim => (MAX_ACTIVE_SELECTION_EFFECTS, LiveEffect::is_selection),
            EffectBinding::Marker { .. } => (MAX_ACTIVE_MARKERS, LiveEffect::is_marker),
            EffectBinding::Burst => (MAX_ACTIVE_BURSTS, LiveEffect::is_burst),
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
            let Some(tree) = self.compiled.get(&cast.ability()).cloned() else {
                continue;
            };
            let continuous = has_continuous_emitter(&tree.definition);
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

            let pose = |unit: &UnitView| {
                let at = WorldPoint::at(unit.pos, ctx.ground(unit, terrain));
                (world_pos(at), facing_quat(unit.facing))
            };
            let (caster_pos, caster_quat) = pose(caster_unit);
            let target_pose = cast.target().and_then(|tid| view.unit(tid)).map(pose);
            let point_pos = cast
                .point()
                .map(|pt| world_pos(WorldPoint::at(pt, terrain.height_at(pt))));
            let radius = ability_fx_radius(cast.ability(), cast.level());
            let spatial_cps = spatial_cp_mask(&tree.definition);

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
            self.push_live_effect(LiveEffect {
                ability: Some(cast.ability()),
                template: None,
                start,
                tree,
                launch: None,
                points,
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
            selection,
            cast_range,
            cast_aim,
            poses,
            cues,
            markers,
            falls,
        } = ctx;
        let combat_meta = selection.combat_meta;
        if self.terrain_handle.is_none() {
            self.set_terrain(terrain);
        }
        // While the match stands still no mark would fade in or come down to the ground, so what
        // is marked then is shown as if it had been all along.
        let is_frozen = self.last_sync == Some(game_micros);
        let head_start = if is_frozen { MARK_SETTLES_MICROS } else { 0 };
        let marked_at = GameTime::from_micros(game_micros - head_start);

        // 1. Windups and missiles, attached to the models their units are drawn with.
        let figures = frame.map(|frame| Figures {
            around: Surroundings {
                frame,
                terrain,
                poses,
            },
            combat_meta,
        });
        let mut live_projectile_ids = BTreeSet::new();
        if let Some(figures) = figures {
            self.start_windups(&cues, figures.around);
            live_projectile_ids = self.sync_missiles(figures, game_micros);
        }
        self.sync_cast_range(
            cast_range,
            figures.map(|figures| figures.around),
            game_micros,
        );
        self.sync_cast_aim(cast_aim.filter(|_| frame.is_some()), terrain, game_micros);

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
                let ring_radius = world_overlay::unit_ring_radius(obs, combat_meta);
                let AttachmentPose { position, rotation } = root_of(&unit, terrain);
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
                    points.set_transform(CpIndex::ORIGIN, position, rotation);
                    if let Some(cp4) = CpIndex::new(4) {
                        points.set_transform(cp4, position, rotation);
                    }
                    if let Some(cp5) = CpIndex::new(5) {
                        points.set_transform(cp5, position, rotation);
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
                let ring = self.selection_defs.get(SELECTION_SELECTED_RING_PARTICLE);
                if let Some(tree) = ring.cloned() {
                    self.next_selection_id = self.next_selection_id.saturating_add(1);
                    let raw_id = (1_u64 << 61) | self.next_selection_id;
                    if let Some(id) = FxEffectId::new(raw_id) {
                        let start = FxStart {
                            at: marked_at,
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
                            tree,
                            launch: None,
                            points,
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
                && let Some(flash) = self.selection_defs.get(SELECTION_UNIT_PARTICLE).cloned()
            {
                for uid in pending_flashes {
                    let Some(unit) = frame.unit(uid) else {
                        continue;
                    };
                    let obs = unit.observation();
                    if obs.hp <= 0 {
                        continue;
                    }
                    let ring_radius = world_overlay::unit_ring_radius(obs, combat_meta);
                    let AttachmentPose { position, rotation } = root_of(&unit, terrain);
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
                            at: marked_at,
                            id,
                            variation: (1_u64 << 63)
                                | (u64::from(uid.generation()) << 32)
                                | u64::from(uid.index()),
                            held: false,
                        };
                        let mut points = ControlPoints::default();
                        points.set_transform(CpIndex::ORIGIN, position, rotation);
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
                            tree: flash.clone(),
                            launch: None,
                            points,
                            binding: EffectBinding::SelectionFlash { unit_id: uid },
                            last_sync_micros: Some(game_micros),
                            pending_actions: Vec::new(),
                        });
                    }
                }
            }
        }

        let live_markers = self.sync_markers(&markers, marked_at);
        self.start_falls(&falls, terrain);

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
            let max_step = min_step_limit(&item.tree.definition).max(1);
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
                            let AttachmentPose { position, rotation } = root_of(&c_unit, terrain);
                            if point.is_none() {
                                if target.is_some() {
                                    let origin = CpIndex::ORIGIN;
                                    item.points.set_transform(origin, position, rotation);
                                } else {
                                    apply_cast_cps(
                                        &mut item.points,
                                        CastCpArgs {
                                            caster_pos: position,
                                            caster_quat: rotation,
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
                            let AttachmentPose { position, rotation } = root_of(&t_unit, terrain);
                            item.points.set_transform(cp1, position, rotation);
                        }
                    } else if !*ending_sent && end_at.is_some_and(|end| game_micros >= end) {
                        item.pending_actions.push(FxAction::EndCap);
                        item.pending_actions.push(FxAction::Release);
                        *ending_sent = true;
                    }
                }
                EffectBinding::Windup(windup) => {
                    if let Some(figures) = figures {
                        let actions = windup.follow(&mut item.points, figures.around);
                        item.pending_actions.extend_from_slice(actions);
                    }
                }
                EffectBinding::Projectile {
                    projectile_id,
                    homing,
                    ending_sent,
                } => {
                    if let (Some(homing), Some(figures)) = (&homing, figures) {
                        figures.tie(homing, &mut item.points);
                    }
                    if !*ending_sent && !live_projectile_ids.contains(projectile_id) {
                        let interval = frame.map_or(0.0, missile::snapshot_interval);
                        if let Some(Homing { flight, .. }) = homing
                            && flight.landed(game_micros, interval)
                        {
                            flight.land(game_micros, &mut item.points);
                        }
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
                EffectBinding::CastRange(_) | EffectBinding::Aim => {}
                EffectBinding::Marker { key, ending_sent } => {
                    if !*ending_sent && !live_markers.contains(key) {
                        item.pending_actions.push(FxAction::Destroy);
                        item.pending_actions.push(FxAction::Release);
                        *ending_sent = true;
                    }
                }
                EffectBinding::Burst => {}
                EffectBinding::SelectionFlash { unit_id } => {
                    if let Some(frame) = frame
                        && let Some(unit) = frame.unit(*unit_id)
                    {
                        let AttachmentPose { position, rotation } = root_of(&unit, terrain);
                        let origin = CpIndex::ORIGIN;
                        item.points.set_transform(origin, position, rotation);
                    }
                }
            }
            true
        });
        self.stream.retire(&dropped);

        let live_effects_digest = hash_live_effects(&self.active, game_micros);
        ParticleFrame {
            rows: Vec::new(),
            draws: Vec::new(),
            live_effects_digest,
        }
    }

    /// Moves the markers there are, starts those that are new, and tells which are asked for.
    fn sync_markers(
        &mut self,
        markers: &[Marker],
        marked_at: GameTime,
    ) -> BTreeSet<(&'static str, u64)> {
        for marker in markers {
            let key = (marker.system, marker.key);
            let shown = self.active.iter_mut().find(|item| {
                matches!(item.binding, EffectBinding::Marker { key: own, ending_sent: false } if own == key)
            });
            if let Some(shown) = shown {
                set_points(&mut shown.points, &marker.points);
                continue;
            }
            let mut points = ControlPoints::default();
            set_points(&mut points, &marker.points);
            let binding = EffectBinding::Marker {
                key,
                ending_sent: false,
            };
            self.start_named(marker.system, marked_at, marker.key, points, binding);
        }
        markers
            .iter()
            .map(|marker| (marker.system, marker.key))
            .collect()
    }

    fn start_falls(&mut self, falls: &[Fall], terrain: &TerrainGrid) {
        for fall in falls {
            let place = world_pos(WorldPoint::at(fall.at, terrain.height_at(fall.at)));
            let mut points = ControlPoints::default();
            points.set_transform(CpIndex::ORIGIN, place, Quat::IDENTITY);
            // The way the tree faced, its skin, and a tint that is white all over both maps.
            if let Some(faces) = CpIndex::new(1) {
                points.set_transform(faces, place, Quat::from_array(fall.rotation));
            }
            let dress = [(2, [fall.skin as f32, 0.0, 0.0]), (3, [255.0; 3])];
            set_points(&mut points, &dress);
            let variation = (fall.at.x.raw as u32, fall.at.y.raw as u32);
            let variation = u64::from(variation.0) << 32 | u64::from(variation.1);
            let binding = EffectBinding::Burst;
            self.start_named(&fall.system, fall.when, variation, points, binding);
        }
    }

    /// Starts an effect every match has, unless it is not loaded yet.
    fn start_named(
        &mut self,
        system: &str,
        at: GameTime,
        variation: u64,
        points: ControlPoints,
        binding: EffectBinding,
    ) {
        let Some(tree) = self.selection_defs.get(system).cloned() else {
            return;
        };
        self.next_selection_id = self.next_selection_id.saturating_add(1);
        let Some(id) = FxEffectId::new((1_u64 << 61) | self.next_selection_id) else {
            return;
        };
        self.push_live_effect(LiveEffect {
            ability: None,
            template: None,
            start: FxStart {
                at,
                id,
                variation,
                held: matches!(binding, EffectBinding::Marker { .. }),
            },
            tree,
            launch: None,
            points,
            binding,
            // It may be ahead of what is on the screen, and must not pass for shown.
            last_sync_micros: None,
            pending_actions: Vec::new(),
        });
    }
}

fn set_points(points: &mut ControlPoints, values: &[(u8, [f32; 3])]) {
    for &(index, value) in values {
        if let Some(index) = CpIndex::new(index.into()) {
            let pos = FxVec3::from_array(value);
            points.set(
                index,
                ControlPoint {
                    pos,
                    ..ControlPoint::default()
                },
            );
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

fn world_pos(at: WorldPoint) -> FxVec3 {
    at.raw().map(|v| v as f32 / 65536.0).into()
}

pub(crate) fn facing_quat(angle: Angle) -> Quat {
    turn_about(
        FxVec3::Z,
        f32::from(angle.brads) * core::f32::consts::PI / 32768.0,
    )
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
    pub draws_dropped: &'a mut u64,
}

/// CPU sprite-row extractor used solely by offscreen `<DOTAParticleScenePanel>` widgets.
/// Emits one `ParticleDraw` per system batch; per-particle sprite-sheet sequence UV selection
/// happens identically for UI and world particles in `sprite.wgsl` via `sequence_lifetime.x`.
pub(crate) fn render_sim_into(
    sim: &CpuParticleSim,
    tracked_textures: &BTreeSet<Link<Texture>>,
    sink: &mut ParticleRenderSink<'_>,
) {
    sim.root().render(|batch| {
        if sink.draws.len() >= MAX_PARTICLE_DRAWS {
            *sink.draws_dropped = sink.draws_dropped.saturating_add(1);
            return;
        }
        let Some(sprite) = hydrate::renderer_sprite(batch.renderer) else {
            return;
        };
        // A panel's particles are drawn on their own, so only plain cards have a place in it.
        if sprite.draw.look.shape != SpriteShape::Card {
            return;
        }
        let tracked = |path| {
            hydrate::particle_texture(path, Class::Hero)
                .filter(|link| tracked_textures.contains(link))
        };
        let Some(link) = tracked(sprite.texture) else {
            return;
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
        let start = sink.rows.len();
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
            row.color = sample.color.to_array();
            row.alpha = sample.alpha;
            row.alpha2 = 1.0;
            row.rotation = sample.roll;
            row.sequence = sample.sequence;
            row.second_sequence = sample.second_sequence;
            if row
                .position
                .iter()
                .chain(&row.previous)
                .all(|x| (-32768.0..32768.0).contains(x))
            {
                sink.rows.push(to_particle_row(row));
            }
        }
        let count = (sink.rows.len() - start) as u32;
        if count > 0 {
            // The rows already carry the renderer's scales.
            let mut draw = sprite.draw;
            draw.count = count;
            draw.radius_scale = 1.0;
            draw.alpha_scale = 1.0;
            draw.look.color_scale = [1.0; 3];
            sink.draws.push(ParticleDraw {
                texture: link,
                texture_key: ResidencyKey::from_link(link),
                layer: sprite.layer.and_then(tracked),
                draw,
            });
        }
    });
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

    #[test]
    fn water_stops_only_what_is_to_lie_on_it() {
        const DRY: i32 = i32::MIN;
        let [bed, shore, level] = [0, 64, 16].map(|height: i32| height << 16);
        let field = gemdota2_assets::HeightField {
            min_xy: [0, 0],
            cell_q16: 32 << 16,
            size: [3, 2],
            heights: [[bed, bed, shore]; 2].concat(),
            water: [[level, level, DRY]; 2].concat(),
        };
        let river = TerrainGridTrace(TerrainGrid::from_heightfield(&field).unwrap());
        let height = |x: f32, is_marked: bool| {
            let [above, below] = [400.0, -400.0].map(|z| FxVec3::new(x, 16.0, z));
            let hit = if is_marked {
                river.trace_to_water(above, below)
            } else {
                river.trace(above, below)
            };
            match hit {
                FxTrace::Hit { position, .. } => position.z.round() as i32,
                other => panic!("nothing under {x}: {other:?}"),
            }
        };
        // In the river, where the shore is still under water, where it is not, and on land.
        let places = [16.0, 36.0, 48.0, 64.0];
        assert_eq!(places.map(|x| height(x, false)), [0, 8, 32, 64]);
        assert_eq!(places.map(|x| height(x, true)), [16, 16, 32, 64]);
    }
}
