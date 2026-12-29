//! Bounded lifecycle of every live particle effect, which the GPU evaluates.
//! Pure CPU: zero `wgpu`, zero direct `heatel` (drives real `dotaoss` spell, buff, and
//! projectile control points for `gemdota2_particles::gpu::compute::Evaluator`).
use crate::{
    cast::{ActorPoses, AttachmentPose, WindupCue, root_of},
    hydrate::{self, AttachedEffect, Hydrated, ParticleTree},
    trees::{Fall, Trees},
    world_overlay,
};
use dotaoss_proto::{
    AbilityId, Angle, EntityId, Fixed, Inflictor, ItemId, ProjectileModel, ProjectileView, SlotId,
    Team, UnitKind, UnitView, Vec2,
};
use gemdota2_assets::{
    AssetState, Assets, Link, MatchDescriptor, Pack, PingLook, Texture, Trigger, UnitCombatMeta,
    constants::{
        SELECTION_CLICKED_UNIT_PARTICLE, SELECTION_RING_ACTIVE_CP1, SELECTION_RING_CP2_ALPHA,
        SELECTION_RING_CP2_HERO_FLAG, SELECTION_RING_CP2_NON_HERO_FLAG,
        SELECTION_RING_HIT_PARTICLE, SELECTION_RING_HOVER_ALLY_CP1, SELECTION_RING_HOVER_ENEMY_CP1,
        SELECTION_RING_HOVER_SELECTED_CP1, SELECTION_RING_SECONDARY_CP1,
        SELECTION_SELECTED_RING_PARTICLE, SELECTION_UNIT_PARTICLE,
    },
    texture::Class,
};
use gemdota2_draw::{
    MAX_PARTICLE_DRAWS, ParticleDraw, ParticleFrame, ParticleRow, ResidencyKey, SpriteClock,
    SpriteShape,
};
use gemdota2_engine::api::{CastAim, GameTime, TerrainGrid, TickContext, WorldFrame, WorldPoint};
use gemdota2_particles::{
    Action as FxAction, Batch, ControlPoint, ControlPoints, CpIndex, CpuParticleSim, Cue as FxCue,
    EffectId as FxEffectId, Quat, Start as FxStart, Vec3 as FxVec3, Visibility,
    bridge::SystemDefinition,
    geometry::{Terrain as FxTerrain, Trace as FxTrace},
    gpu::{Particle, State as FxGpuState},
    turn_about,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

mod acts;
mod aim;
mod ambient;
mod arms;
mod book;
mod cast_range;
#[cfg(test)]
#[path = "effects/tests/every_cue_fires.rs"]
mod every_cue_fires;
mod flight;
mod missile;
mod news;
mod rest;
mod view;
mod windup;
mod worn;

use acts::{
    Aims, CUT, Cause, Causes, FADE, PendingFanOut, PendingRepeat, PendingSpread, Reading, Tie,
};
pub(crate) use acts::{level_of, levels_by_scepter};
use ambient::{Ambient, MAX_ACTIVE_AMBIENT};
use arms::Arms;
use book::Book;
pub use cast_range::CastRange;
pub(crate) use cast_range::lay_reach;
use missile::{Figures, Homing, Path, Stance};
pub use news::HeardPing;
pub(crate) use news::{Fallen, Hitters};
pub use view::MapView;
use windup::{Surroundings, Windup};
pub use worn::WornSystem;
use worn::{MAX_ACTIVE_WORN, Worn};

const MAX_ACTIVE_ACT_EFFECTS: usize = 48;
/// Held timed/flight act effects (walls, waves, delayed zones, orbits) isolated from transient
/// one-shot bursts so attack hits or spread ripples never evict a live wall or zone.
const MAX_ACTIVE_HELD_ACT_EFFECTS: usize = 64;
/// What ten heroes and their creeps wear in a fight.
const MAX_ACTIVE_LASTING_EFFECTS: usize = 128;
/// What everything on a map may wear, most of it out of view: a glyph is on every building and creep
/// of a side.
const MAX_FOLLOWED_LASTING_EFFECTS: usize = 1024;
const MAX_ACTIVE_PROJECTILE_EFFECTS: usize = 64;
const MAX_ACTIVE_WINDUP_EFFECTS: usize = 64;
const MAX_ACTIVE_SELECTION_EFFECTS: usize = 32;
/// More than the towers and camps of a map.
const MAX_ACTIVE_MARKERS: usize = 64;
/// Bounded simultaneous ambient particles for visible runes, dropped ground items, and Lotus Pools.
const MAX_ACTIVE_WORLD_PROPS: usize = 128;
/// Longer than any mark takes to come up: a second and a half for the box of a camp.
const MARK_SETTLES_MICROS: i64 = 1_600_000;
const MAX_ACTIVE_BURSTS: usize = 32;

/// How much of a particle a viewer sees. The game counts its pixels that nothing hides, which is all
/// of them for nearly everything below a camera that looks down on it.
#[derive(Debug)]
struct InTheOpen;

impl Visibility for InTheOpen {
    fn fraction(&self, _: FxVec3, _: f32) -> f32 {
        1.0
    }
}

#[derive(Clone, Debug)]
enum EffectBinding {
    /// Of an ability, an item, a modifier or a unit.
    Act(Box<Tie>),
    Projectile {
        projectile_id: EntityId,
        path: Path,
        #[cfg(test)]
        entry_number: Option<u64>,
    },
    Windup(Windup),
    /// Of what a unit wears.
    Worn(Worn),
    Selection {
        unit_id: EntityId,
    },
    SelectionFlash {
        unit_id: EntityId,
    },
    CastRange(CastRange),
    /// What a cast that is aimed by a drag covers.
    Aim,
    Marker {
        key: (&'static str, u64),
    },
    /// Ambient particle owned by a visible rune, dropped item, or Lotus Pool.
    WorldProp {
        key: (String, u64),
    },
    /// Of the map, by its number there.
    Ambient {
        source: u32,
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

/// An ambient world-prop particle (rune, dropped item, Lotus Pool, or ready Wisdom Shrine) kept
/// active while the backing world entity remains visible.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldPropEffect {
    pub key: u64,
    pub system: String,
    pub pos: [f32; 3],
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
    pub cast_aims: Vec<CastAim>,
    pub poses: &'a ActorPoses<'a>,
    /// What windups have started since the last frame.
    pub cues: Vec<WindupCue>,
    pub markers: Vec<Marker>,
    pub world_props: Vec<WorldPropEffect>,
    pub view: MapView<'a>,
    /// The trees that came down since the last frame.
    pub falls: Vec<Fall>,
    /// The marks players have set since then.
    pub pings: Vec<HeardPing>,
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
    run: Run,
}

/// How an effect runs, and what the engine that works it out is yet to be told of it.
#[derive(Debug, Default)]
struct Run {
    /// It is far from the view, and nothing of it is worked out until the view comes near.
    rests: bool,
    /// It has been told to end, once and for all, and what is left of it fades.
    is_let_go: bool,
    /// The microsecond of the match since which what it goes on with is gone. A frame may be drawn
    /// long after that, as when the window was covered meanwhile.
    over_since: Option<i64>,
    /// Each with the microsecond of the match it came about at.
    actions: Vec<(FxAction, i64)>,
}

impl Run {
    /// When it ended, if that is found out only at `micros`.
    fn ended_by(&self, micros: i64) -> i64 {
        self.over_since.map_or(micros, |since| since.min(micros))
    }

    /// Tells the effect to end, unless it has been told already.
    fn let_go(&mut self, actions: [FxAction; 2], micros: i64) {
        let micros = self.ended_by(micros);
        if !std::mem::replace(&mut self.is_let_go, true) {
            self.actions.extend(actions.map(|action| (action, micros)));
        }
    }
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

    /// Whether it has been told to end. It cannot be started again: it would begin anew.
    #[must_use]
    pub fn is_let_go(&self) -> bool {
        self.run.is_let_go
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
    pub fn is_world_prop(&self) -> bool {
        matches!(self.binding, EffectBinding::WorldProp { .. })
    }

    /// What of the map it is of.
    fn source(&self) -> Option<u32> {
        match self.binding {
            EffectBinding::Ambient { source, .. } => Some(source),
            _ => None,
        }
    }

    #[must_use]
    pub fn is_ambient(&self) -> bool {
        self.source().is_some()
    }

    #[must_use]
    pub fn is_burst(&self) -> bool {
        matches!(self.binding, EffectBinding::Burst)
    }

    #[must_use]
    pub fn is_act(&self) -> bool {
        matches!(self.binding, EffectBinding::Act(_))
    }

    #[cfg(test)]
    pub(super) fn fired_entry_number(&self) -> Option<u64> {
        match &self.binding {
            EffectBinding::Act(tie) if tie.placed => Some(tie.entry.number),
            EffectBinding::Projectile { entry_number, .. } => *entry_number,
            _ => None,
        }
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
        self.0.height_at(Self::fixed_xy(x, y)).to_f32()
    }

    fn surface(&self, x: f32, y: f32) -> f32 {
        self.0.surface_at(Self::fixed_xy(x, y)).to_f32()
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
            let position = FxVec3::new(start.x, start.y, z_ground);
            let normal = Self::normal(&height, start.x, start.y);
            return if (z_lo..=z_hi).contains(&z_ground) {
                FxTrace::Hit { position, normal }
            } else {
                FxTrace::Beside { position, normal }
            };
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClickFlashKind {
    /// Left-click unit selection (`select_unit.vpcf`).
    Select,
    /// Unit-targeted order (`clicked_unit_select.vpcf` + `selected_ring_hit.vpcf`): move-to-target,
    /// attack, cast-on-target, use-item-on-target, or give-item.
    UnitOrder,
}

/// Pure-CPU effect and particle control-point stage feeding the GPU `Evaluator`.
#[derive(Default)]
pub struct EffectStage {
    book: Book,
    /// What the frame before showed. None at the beginning and after a cut.
    causes: Option<Causes>,
    /// Last observed `Parties` for each live `Cause::Ground` (keyed by `zone.id`), so
    /// `Trigger::GroundEnd` fires at the zone's final geometry when it ends.
    ground_parties: BTreeMap<Cause, acts::Parties>,
    /// Periodic re-emissions scheduled by `Cue.repeat`.
    repeats: Vec<PendingRepeat>,
    /// Wall-spread emissions deferred until newly cast walls have been placed this frame.
    pending_spreads: Vec<PendingSpread>,
    /// Cast-time enemy-in-radius fan-out emissions resolved once the frame's visible units exist.
    pending_fan_outs: Vec<PendingFanOut>,
    /// What that was read off.
    read: Option<Reading>,
    /// The units of the last frame, by which one that comes into view differs from a new one, and
    /// where each stood. A unit that is struck dead is gone by the time its bolt is drawn.
    known_units: BTreeMap<EntityId, Stance>,
    /// Per-seat permanent upgrade state `(has_scepter, has_shard)` seen so far, to trigger
    /// `Trigger::Bought` acquisition cues on upgrade transitions without re-firing on join/seek.
    known_upgrades: BTreeMap<SlotId, (bool, bool)>,
    aims: Aims,
    arms: Arms,
    /// The timeline all of it belongs to.
    epoch: Option<u64>,
    ambient: Ambient,
    unit_projectiles: BTreeMap<String, ParticleTree>,
    /// Those that hold on to a body, whether windups start them or items have them.
    attached: BTreeMap<String, AttachedEffect>,
    selection_defs: BTreeMap<String, ParticleTree>,
    pings: Vec<PingLook>,
    pings_set: u64,
    terrain_handle: Option<Arc<dyn FxTerrain>>,
    /// Where the origin of the game's map is in a match.
    map_origin: FxVec3,
    pending_selection_flashes: Vec<(EntityId, ClickFlashKind)>,
    active: VecDeque<LiveEffect>,
    next_act_id: u64,
    next_worn_id: u64,
    /// The units of the last frame.
    worn_units: BTreeSet<EntityId>,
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
    pub items: Option<&'a BTreeSet<ItemId>>,
    pub units: Option<&'a BTreeSet<&'a str>>,
    /// The particle systems that windups may start or bodies have about them. There are none without
    /// a list.
    pub attached: Option<&'a BTreeSet<&'a str>>,
    /// Whose falls have effects of their own.
    pub trees: Option<&'a Trees>,
}

impl EffectHydrationScope<'_> {
    /// Whether it has what is of an ability, item, or unit template. What is of none belongs to
    /// every match.
    fn has(&self, of: Option<Inflictor>, on: Trigger, subject: &str) -> bool {
        match of {
            Some(Inflictor::Ability(ability)) => {
                self.abilities.is_none_or(|some| some.contains(&ability))
            }
            Some(Inflictor::Item(item)) => self.items.is_none_or(|some| some.contains(&item)),
            Some(Inflictor::MapRule(_)) => true,
            None if on == Trigger::Unit => self.units.is_none_or(|some| some.contains(subject)),
            None => true,
        }
    }
}

impl EffectStage {
    pub fn reset_compiled(&mut self) {
        self.clear_active();
        self.book = Book::default();
        self.unit_projectiles.clear();
        self.attached.clear();
        self.selection_defs.clear();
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
        let entry = (unit_id, ClickFlashKind::Select);
        if !self.pending_selection_flashes.contains(&entry) {
            self.pending_selection_flashes.push(entry);
        }
    }

    /// Queue stock `clicked_unit_select.vpcf` + `selected_ring_hit.vpcf` confirmation rings for
    /// `unit_id` on a unit-targeted order (move-to-target/follow, attack, cast-on-target,
    /// use-item-on-target, or give-item), matching build 7029 client order feedback.
    pub fn queue_unit_order_flash(&mut self, unit_id: EntityId) {
        let entry = (unit_id, ClickFlashKind::UnitOrder);
        if !self.pending_selection_flashes.contains(&entry) {
            self.pending_selection_flashes.push(entry);
        }
    }

    /// Forgets everything that was going on, as when the match is left or cut to another time.
    pub fn clear_active(&mut self) {
        self.pending_selection_flashes.clear();
        self.active.clear();
        self.causes = None;
        self.ground_parties.clear();
        self.repeats.clear();
        self.pending_spreads.clear();
        self.pending_fan_outs.clear();
        self.known_units.clear();
        self.known_upgrades.clear();
        self.worn_units.clear();
        self.aims.clear();
        self.arms = Arms::default();
        self.last_sync = None;
    }

    /// Forgets the match with its timeline. Another one begins its own at the same number.
    pub fn leave_match(&mut self) {
        self.clear_active();
        self.epoch = None;
    }

    /// Begins another timeline, unless it is the one that goes on already. The facts of its first
    /// ticks come before its first frame.
    pub fn enter_epoch(&mut self, epoch: u64) {
        if self
            .epoch
            .replace(epoch)
            .is_some_and(|before| before != epoch)
        {
            self.clear_active();
        }
    }

    /// Drops what was over long ago, which the GPU does by itself where there is one.
    pub fn retire_before(&mut self, game_time: GameTime) {
        self.active
            .retain(|item| !item.was_over(game_time.micros()));
    }

    #[must_use]
    pub fn active_effect_count(&self) -> usize {
        self.active.len()
    }

    #[must_use]
    pub fn def_count(&self) -> usize {
        self.book.abilities()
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
    pub fn active_world_prop_effect_count(&self) -> usize {
        self.active
            .iter()
            .filter(|e| e.is_world_prop() && !e.is_let_go())
            .count()
    }

    #[must_use]
    pub fn active_particle_count(&self) -> usize {
        self.active.len()
    }

    /// The effects to evaluate and draw: all but those that rest out of view.
    pub fn live_effects(&self) -> impl Iterator<Item = &LiveEffect> {
        self.active.iter().filter(|effect| !effect.run.rests)
    }

    /// Drain queued lifecycle actions (`EndCap`, `Release`, etc.) for effects whose start time
    /// has been reached at `game_micros`.
    pub fn take_pending_actions_at(&mut self, game_micros: i64) -> Vec<FxCue> {
        let mut out = Vec::new();
        for effect in &mut self.active {
            if effect.start.at.micros() <= game_micros {
                let id = effect.start.id;
                out.extend(effect.run.actions.drain(..).map(|(action, at)| FxCue {
                    effect: id,
                    action,
                    at: GameTime::from_micros(at),
                }));
            }
        }
        out
    }

    /// Retire effects whose GPU `Evaluator` lifecycle has reached `Phase::Dead` or failed spawn.
    pub fn retire_effects(&mut self, finished: &[FxEffectId]) {
        if finished.is_empty() {
            return;
        }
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
        let wanted = |of, on, subject: &str| scope.has(of, on, subject);
        let saw_pending = self.book.read(pack, assets, desc, wanted, hydrated);
        let proj_pending = hydrate::compile_unit_projectiles_scoped(
            pack,
            assets,
            desc,
            scope.units,
            &mut self.unit_projectiles,
            hydrated,
        );
        let mut attached_pending = false;
        for &system in scope.attached.into_iter().flatten() {
            if self.attached.contains_key(system) {
                continue;
            }
            let (effect, pending) =
                hydrate::compile_attached_effect(pack, assets, system, hydrated);
            attached_pending |= pending;
            self.attached
                .extend(effect.map(|effect| (system.to_owned(), effect)));
        }
        let defs = &mut self.selection_defs;
        let marks = &desc.selection_particles;
        self.pings.clone_from(&desc.pings);
        let falls = scope.trees.into_iter().flat_map(Trees::effects);
        let of_map = falls.chain(self.ambient.effects());
        let named_pending =
            hydrate::compile_named_particles(pack, assets, marks, Class::Hero, defs, hydrated)
                | hydrate::compile_named_particles(
                    pack,
                    assets,
                    of_map,
                    Class::World,
                    defs,
                    hydrated,
                );
        // An effect stays compiled while what it draws with may be given up and loaded again.
        let trees: Vec<_> = self.trees_in(scope).collect();
        let textures = trees.iter().flat_map(|tree| tree.textures());
        let textures = textures.filter(|&link| hydrate::is_page(pack, assets, link));
        hydrated.particle_textures.extend(textures);
        let models = trees.iter().flat_map(|tree| tree.models.iter());
        let models = models.map(|&(_, model)| model);
        let models = models.filter(|model| {
            let covers = model.material.iter();
            hydrate::is_loaded(pack, assets, model.link)
                && covers
                    .copied()
                    .all(|link| hydrate::is_loaded(pack, assets, link))
        });
        hydrated.particle_models = models.collect();
        let mut model_anim_pending = false;
        let ready_links: Vec<_> = hydrated
            .particle_models
            .iter()
            .map(|model| model.link)
            .collect();
        for link in ready_links {
            let Some(key) = pack.key(link) else {
                continue;
            };
            let AssetState::Ready(model) = assets.get(key) else {
                continue;
            };
            let Some(source) = model.source else {
                continue;
            };
            if hydrate::sequence_graph(hydrated, pack, assets, model).is_none()
                && pack
                    .key(source)
                    .is_some_and(|src_key| matches!(assets.get(src_key), AssetState::Pending))
            {
                model_anim_pending = true;
            }
        }
        saw_pending || proj_pending || attached_pending || named_pending || model_anim_pending
    }

    /// The effects in `scope`, of all that were compiled for this and earlier matches.
    fn trees_in<'a>(
        &'a self,
        scope: EffectHydrationScope<'a>,
    ) -> impl Iterator<Item = &'a ParticleTree> {
        let acts = self
            .book
            .trees(move |of, on, subject| scope.has(of, on, subject));
        let projectiles = self
            .unit_projectiles
            .iter()
            .filter(move |(name, _)| scope.units.is_none_or(|some| some.contains(name.as_str())));
        let attached = scope.attached.into_iter().flatten();
        let attached = attached.filter_map(|&system| Some(&self.attached.get(system)?.tree));
        let projectiles = projectiles.map(|(_, tree)| tree);
        let selections = self.selection_defs.values();
        acts.chain(projectiles).chain(attached).chain(selections)
    }

    fn runs(&self, id: FxEffectId) -> bool {
        self.active.iter().any(|effect| effect.start.id == id)
    }

    fn push_live_effect(&mut self, mut effect: LiveEffect) {
        effect.points.set_visibility(Arc::new(InTheOpen));
        effect.points.set_map_origin(self.map_origin);
        if let Some(launch) = &mut effect.launch {
            launch.set_visibility(Arc::new(InTheOpen));
            launch.set_map_origin(self.map_origin);
        }
        if let Some(handle) = &self.terrain_handle {
            effect.points.set_terrain(Arc::clone(handle));
            if let Some(launch) = &mut effect.launch {
                launch.set_terrain(Arc::clone(handle));
            }
        }
        let (cap, same_category): (usize, fn(&LiveEffect) -> bool) = match effect.binding {
            EffectBinding::Act(_) if effect.is_lasting() => {
                (MAX_FOLLOWED_LASTING_EFFECTS, LiveEffect::is_lasting)
            }
            EffectBinding::Act(_) if effect.start.held => (MAX_ACTIVE_HELD_ACT_EFFECTS, |item| {
                item.is_act() && !item.is_lasting() && item.start.held && !item.run.rests
            }),
            EffectBinding::Act(_) => (MAX_ACTIVE_ACT_EFFECTS, |item| {
                item.is_act() && !item.is_lasting() && !item.start.held && !item.run.rests
            }),
            EffectBinding::Projectile { .. } => (MAX_ACTIVE_PROJECTILE_EFFECTS, |item| {
                item.is_projectile() && !item.run.rests
            }),
            EffectBinding::Windup(_) => (MAX_ACTIVE_WINDUP_EFFECTS, |item| {
                item.is_windup() && !item.run.rests
            }),
            EffectBinding::Worn(_) => (MAX_ACTIVE_WORN, LiveEffect::is_worn),
            EffectBinding::Selection { .. }
            | EffectBinding::SelectionFlash { .. }
            | EffectBinding::CastRange(_)
            | EffectBinding::Aim => (MAX_ACTIVE_SELECTION_EFFECTS, LiveEffect::is_selection),
            EffectBinding::Marker { .. } => (MAX_ACTIVE_MARKERS, LiveEffect::is_marker),
            EffectBinding::WorldProp { .. } => (MAX_ACTIVE_WORLD_PROPS, LiveEffect::is_world_prop),
            EffectBinding::Ambient { .. } => (MAX_ACTIVE_AMBIENT, LiveEffect::is_ambient),
            EffectBinding::Burst => (MAX_ACTIVE_BURSTS, LiveEffect::is_burst),
        };
        self.keep_newest(cap - 1, same_category);
        self.active.push_back(effect);
    }

    /// Drops the oldest effects of a kind that are over so many.
    fn keep_newest(&mut self, most: usize, is_one: fn(&LiveEffect) -> bool) {
        let count = self.active.iter().filter(|item| is_one(item)).count();
        let mut over = count.saturating_sub(most);
        if over == 0 {
            return;
        }
        self.evicted_effects = self.evicted_effects.saturating_add(over as u64);
        self.active.retain(|item| {
            let goes = over > 0 && is_one(item);
            over -= usize::from(goes);
            !goes
        });
    }

    pub fn observe_tick(&mut self, terrain: &TerrainGrid, ctx: &TickContext<'_>) {
        self.enter_epoch(ctx.epoch());
        if self.terrain_handle.is_none() {
            self.set_terrain(terrain);
        }
        if let Some(game_time) = ctx.game_time() {
            self.retire_before(game_time);
        }
        self.observe_facts(terrain, ctx);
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
            cast_aims,
            poses,
            cues,
            markers,
            world_props,
            view,
            falls,
            pings,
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

        // 1. Windups, missiles and all that lasts, attached to the models their units are drawn
        //    with.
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
            self.sync_lasting(figures, view, game_micros);
            self.sync_repeats(game_micros);
            self.sync_worn(figures, view, game_micros);
            let now = GameTime::from_micros(game_micros);
            self.start_pings(&pings, figures.around.frame, terrain, now);
        }
        self.sync_cast_range(
            cast_range,
            figures.map(|figures| figures.around),
            game_micros,
        );
        let cast_aims = frame.map_or(&[][..], |_| &cast_aims);
        self.sync_cast_aims(cast_aims, terrain, game_micros);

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
                if obs.hp <= 0 || !crate::cast::has_body(obs) {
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
                    !item.run.is_let_go
                        && matches!(
                            item.binding,
                            EffectBinding::Selection { unit_id } if unit_id == uid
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
                            binding: EffectBinding::Selection { unit_id: uid },
                            last_sync_micros: Some(game_micros),
                            run: Run::default(),
                        });
                    }
                }
            }

            // One-shot click rings: `select_unit.vpcf` for selection clicks, and stock
            // `clicked_unit_select.vpcf` + `selected_ring_hit.vpcf` for unit-targeted orders.
            if !pending_flashes.is_empty() {
                for (uid, kind) in pending_flashes {
                    let Some(unit) = frame.unit(uid) else {
                        continue;
                    };
                    let obs = unit.observation();
                    if obs.hp <= 0 || !crate::cast::has_body(obs) {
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
                    let templates: &[&'static str] = match kind {
                        ClickFlashKind::Select => &[SELECTION_UNIT_PARTICLE],
                        ClickFlashKind::UnitOrder => {
                            &[SELECTION_CLICKED_UNIT_PARTICLE, SELECTION_RING_HIT_PARTICLE]
                        }
                    };
                    for &template in templates {
                        let Some(flash) = self.selection_defs.get(template).cloned() else {
                            continue;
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
                            // `clicked_unit_select_b.vpcf` aligns sprite normal to CP4 on spawn.
                            if template == SELECTION_CLICKED_UNIT_PARTICLE
                                && let Some(cp4) = CpIndex::new(4)
                            {
                                points.set_transform(cp4, position, rotation);
                            }
                            self.push_live_effect(LiveEffect {
                                ability: None,
                                template: Some(template),
                                start,
                                tree: flash,
                                launch: None,
                                points,
                                binding: EffectBinding::SelectionFlash { unit_id: uid },
                                last_sync_micros: Some(game_micros),
                                run: Run::default(),
                            });
                        }
                    }
                }
            }
        }

        let live_markers = self.sync_markers(&markers, marked_at);
        let live_world_props = self.sync_world_props(&world_props, marked_at);
        self.start_falls(&falls, terrain);
        self.sync_ambient(
            frame.map(|frame| (view, frame.night())),
            GameTime::from_micros(game_micros),
        );

        // 2. Refresh unit-anchored CPs, preserve future buffered casts until `start.at <= game_micros`,
        //    retire backward/oversized time jumps, and end expired bindings.
        self.active.retain_mut(|item| {
            if item.last_sync_micros.is_some_and(|prev| game_micros < prev) {
                return false;
            }
            if game_micros < item.start.at.micros() {
                return true;
            }
            let prev = item.last_sync_micros.unwrap_or(item.start.at.micros());
            let max_step = min_step_limit(&item.tree.definition).max(1);
            if game_micros.abs_diff(prev) / max_step > 4000 {
                return false;
            }
            item.last_sync_micros = Some(game_micros);
            if item.is_act() {
                return item.follow_act(figures, game_micros);
            }

            match &mut item.binding {
                EffectBinding::Act(_) => {}
                EffectBinding::Windup(windup) => {
                    if let Some(figures) = figures {
                        let actions = windup.follow(&mut item.points, figures.around);
                        item.run.is_let_go |= actions.contains(&FxAction::Release);
                        let actions = actions.iter().map(|action| (*action, game_micros));
                        item.run.actions.extend(actions);
                    }
                }
                EffectBinding::Worn(worn) => {
                    if let Some(figures) = figures
                        && let Some(end) = worn.follow(&mut item.points, figures)
                    {
                        item.run.let_go(end, game_micros);
                    }
                }
                EffectBinding::Projectile {
                    projectile_id,
                    path,
                    ..
                } => {
                    if let (Path::Homing(homing), Some(figures)) = (&path, figures) {
                        figures.tie(homing, &mut item.points);
                    }
                    if !item.run.is_let_go && !live_projectile_ids.contains(projectile_id) {
                        let interval = frame.map_or(0.0, missile::snapshot_interval);
                        if let Path::Homing(Homing { flight, .. }) = path
                            && flight.landed(game_micros, interval)
                        {
                            flight.land(game_micros, &mut item.points);
                        }
                        item.run.let_go(FADE, game_micros);
                    }
                }
                EffectBinding::Selection { unit_id } => {
                    if !live_selections.contains(unit_id) {
                        item.run.let_go(CUT, game_micros);
                    }
                }
                EffectBinding::CastRange(_) | EffectBinding::Aim => {}
                EffectBinding::Marker { key } => {
                    if !live_markers.contains(key) {
                        item.run.let_go(CUT, game_micros);
                    }
                }
                EffectBinding::WorldProp { key } => {
                    if !live_world_props.contains(key) {
                        item.run.let_go(FADE, game_micros);
                    }
                }
                EffectBinding::Ambient { .. } | EffectBinding::Burst => {}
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
        if let Some(figures) = figures {
            self.drain_spreads(figures, game_micros);
            self.drain_fan_outs(figures, game_micros);
        }
        if frame.is_some() {
            self.active
                .retain_mut(|item| item.follow_view(view, game_micros));
            self.keep_newest(MAX_ACTIVE_LASTING_EFFECTS, |item| {
                item.is_lasting() && !item.run.rests
            });
        }
        let live_effects_digest = hash_live_effects(self.live_effects(), game_micros);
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
                !item.run.is_let_go
                    && matches!(item.binding, EffectBinding::Marker { key: own } if own == key)
            });
            if let Some(shown) = shown {
                set_points(&mut shown.points, &marker.points);
                continue;
            }
            let mut points = ControlPoints::default();
            set_points(&mut points, &marker.points);
            let binding = EffectBinding::Marker { key };
            self.start_named(marker.system, marked_at, marker.key, points, binding);
        }
        markers
            .iter()
            .map(|marker| (marker.system, marker.key))
            .collect()
    }

    /// Keeps world-prop ambient particles (runes, dropped loot, Lotus Pools, ready shrines) alive
    /// at their world positions and returns the active set so vanished props fade cleanly.
    fn sync_world_props(
        &mut self,
        props: &[WorldPropEffect],
        at: GameTime,
    ) -> BTreeSet<(String, u64)> {
        let mut live = BTreeSet::new();
        for prop in props {
            let key = (prop.system.clone(), prop.key);
            live.insert(key.clone());
            let place = FxVec3::from_array(prop.pos);
            let shown = self.active.iter_mut().find(|item| {
                !item.run.is_let_go
                    && matches!(&item.binding, EffectBinding::WorldProp { key: own } if *own == key)
            });
            if let Some(shown) = shown {
                shown
                    .points
                    .set_transform(CpIndex::ORIGIN, place, Quat::IDENTITY);
                continue;
            }
            let mut points = ControlPoints::default();
            points.set_transform(CpIndex::ORIGIN, place, Quat::IDENTITY);
            let binding = EffectBinding::WorldProp { key };
            self.start_named(&prop.system, at, prop.key, points, binding);
        }
        live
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
        let Some(tree) = self
            .selection_defs
            .get(system)
            .or_else(|| self.attached.get(system).map(|e| &e.tree))
            .or_else(|| {
                (!system.ends_with("_c"))
                    .then(|| format!("{system}_c"))
                    .and_then(|compiled| self.attached.get(&compiled).map(|e| &e.tree))
            })
            .cloned()
        else {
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
                held: matches!(
                    binding,
                    EffectBinding::Marker { .. }
                        | EffectBinding::WorldProp { .. }
                        | EffectBinding::Ambient { .. }
                ),
            },
            tree,
            launch: None,
            points,
            binding,
            // It may be ahead of what is on the screen, and must not pass for shown.
            last_sync_micros: None,
            run: Run::default(),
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
    if let Some(vt) = viewer_team {
        return unit.team == vt;
    }
    if seat.is_some_and(|s| frame.unit_controllable_by(unit, s)) {
        return true;
    }
    unit.team == Team::Radiant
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
    if let Some(model) = proj.model {
        return match model {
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
            ProjectileModel::Fountain => {
                dotaoss_core::template_key(&dotaoss_core::FOUNTAIN, proj.team)
            }
        };
    }
    if let Some(inflictor) = proj.inflictor
        && gemdota2_engine::api::is_attack_ability(inflictor)
        && let Inflictor::Ability(ability) = inflictor
    {
        return owner_hero_template_key(ability);
    }
    None
}

fn owner_hero_template_key(ability: AbilityId) -> Option<&'static str> {
    dotaoss_core::HEROES
        .iter()
        .find(|def| def.abilities.contains(&ability) || def.innate == Some(ability))
        .map(|def| def.key)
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

/// History-independent digest over started effects (omits session-counter `EffectId`). What the
/// map sets going is left out: when it started depends on where the camera has been.
fn hash_live_effects<'a>(
    active: impl Iterator<Item = &'a LiveEffect>,
    game_micros: i64,
) -> ResidencyKey {
    let mut visible: Vec<&LiveEffect> = active
        .filter(|item| item.start.at.micros() <= game_micros && !item.is_ambient())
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
        h.update(&(item.run.actions.len() as u32).to_le_bytes());
        for &(action, _) in &item.run.actions {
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
        // A panel has no ground for a decal to lie on.
        if matches!(sprite.draw.look.shape, SpriteShape::Decal(_)) {
            return;
        }
        let tracked = |path| {
            hydrate::particle_texture(path, Class::Hero)
                .filter(|link| tracked_textures.contains(link))
        };
        let Some(link) = tracked(sprite.texture) else {
            return;
        };
        let start = sink.rows.len();
        let mut draw = sprite.draw;
        let scales = batch.common_scales();
        if draw.look.shape == SpriteShape::Card {
            // The rows already carry the renderer's scales.
            push_cards(&batch, sink);
            draw.radius_scale = 1.0;
            draw.alpha_scale = 1.0;
            draw.look.color_scale = [1.0; 3];
        } else {
            // The shader lays out trails and ropes from their particles as they are, as in the world.
            sink.state.capture(batch.system);
            let own = sink.state.particles.iter().take(batch.particles.len());
            push_rows(own.copied(), sink.rows);
            draw.radius_scale *= scales.radius;
            draw.alpha_scale *= batch.strength * scales.alpha;
            draw.tint(scales.tint.to_array());
        }
        draw.count = (sink.rows.len() - start) as u32;
        if draw.count > 0 {
            draw.clock = SpriteClock {
                age: batch.system.age_micros() as f32 / 1e6,
                step: batch.particles.longest_step(),
            };
            if let (Some(proxy), Some(at)) = (&mut draw.look.visibility, batch.sighted_at()) {
                proxy.center = at.to_array();
            }
            sink.draws.push(ParticleDraw {
                texture: link,
                texture_key: ResidencyKey::from_link(link),
                layer: sprite.layer.and_then(tracked),
                draw,
            });
        }
    });
}

/// The rows of a batch of cards, with all that its renderer makes of them.
fn push_cards(batch: &Batch<'_>, sink: &mut ParticleRenderSink<'_>) {
    sink.state.capture(batch.system);
    let captured = &sink.state.particles[..batch.particles.len().min(sink.state.particles.len())];
    let births = captured.iter().enumerate();
    let births = births.map(|(i, p)| (u64::from(p.id[0]) | (u64::from(p.id[1]) << 32), i));
    sink.birth_index.clear();
    sink.birth_index.extend(births);
    sink.birth_index.sort_unstable_by_key(|&(birth, _)| birth);
    let cards = batch.samples().filter_map(|sample| {
        let of_birth = sink
            .birth_index
            .binary_search_by_key(&sample.birth, |&(birth, _)| birth);
        let own = captured[sink.birth_index[of_birth.ok()?].1];
        Some(Particle {
            position: sample.position.to_array(),
            radius: sample.radius.clamp(0.0, 16384.0),
            color: sample.color.to_array(),
            alpha: sample.alpha,
            alpha2: 1.0,
            rotation: sample.roll,
            sequence: sample.sequence,
            second_sequence: sample.second_sequence,
            ..own
        })
    });
    push_rows(cards, sink.rows);
}

/// Those that are on the map.
fn push_rows(particles: impl Iterator<Item = Particle>, rows: &mut Vec<ParticleRow>) {
    let is_near = |particle: &Particle| {
        let mut places = particle.position.iter().chain(&particle.previous);
        places.all(|axis| (-32768.0..32768.0).contains(axis))
    };
    rows.extend(particles.filter(is_near).map(to_particle_row));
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // Straight down, whoever asks is told of the ground also where the way ends over it or
        // starts under it.
        for [from, to] in [[400.0, 200.0], [64.0, -64.0]] {
            assert_eq!(
                flat.trace(FxVec3::new(0.0, 0.0, from), FxVec3::new(0.0, 0.0, to)),
                FxTrace::Beside {
                    position: FxVec3::Z * 128.0,
                    normal: FxVec3::Z
                }
            );
        }
        let aslant = flat.trace(FxVec3::new(0.0, 0.0, 400.0), FxVec3::new(64.0, 0.0, 200.0));
        assert_eq!(aslant, FxTrace::Miss);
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
