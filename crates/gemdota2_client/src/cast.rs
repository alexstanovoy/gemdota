//! Resident per-`UnitTemplateId` animation rigs and independent `EntityId`-keyed GPU `Animator`s.
//! Pure CPU: zero `wgpu`, zero `heatel` (delegates graph & script decoding strictly to `hydrate`).
use crate::{
    effects::{Fallen, WornSystem, facing_quat},
    forms::{Form, Forms, Look},
    hydrate::{self, Anchor, AnchorPlace, Hydrated},
};
use dotaoss_core::Behavior;
use dotaoss_proto::{
    AbilityId, ActionPhase, ActivityFlags, Angle, Beat, EntityId, EventKind, Fixed, ForcedPhase,
    ForcedView, GameSpan, Inflictor, ItemId, PlayerView, RuneKind, SlotId, StatusFlags, Team,
    TetherView, TickRate, UnitKind, UnitTemplateId, UnitView, Vec2,
};
#[cfg(any(test, feature = "snapshot"))]
use gemdota2_anim::gpu as anim_gpu;
use gemdota2_anim::{
    AbilityAnimation, ActionTime, ActiveAction, ActivityId, ActivityLink, Age, AnimIntent,
    Animator, AttackBinding, AttackDistance, AttackSpeed, BoneMatrices, CastBindings, CastFact,
    CastStage, CuePlacement, CuePoint, DrawKey as AnimDrawKey, GameTime, GestureSlot, GestureSlots,
    InstanceId, Marker, MatchId, ModifierId, OccurrenceId, Perspective, Phase, PoseSampler, Rate,
    Selection, SequenceGraph, Slot, Span, Stop, Swing, Timing,
};
use gemdota2_assets::{
    Appearance, AssetKey, AssetState, Assets, Link, MatchDescriptor, Model, ObjectivePose,
    ObjectiveState, Pack, Scale, UnitCombatMeta,
    constants::{
        ATTACK_ACTIVITY, ATTACK_ATTACHMENT, DROPPED_ITEM_PARTICLE, IDLE_RARE_LEAST_SECS,
        IDLE_RARE_MOST_SECS, IDLE_RARE_TOWER_SCALE, LOTUS_POOL_ORB_MESH_NAMES,
        RUNE_ARCANE_PARTICLE, RUNE_BOUNTY_PARTICLE, RUNE_DOUBLE_DAMAGE_PARTICLE,
        RUNE_HASTE_PARTICLE, RUNE_ILLUSION_PARTICLE, RUNE_INVISIBILITY_PARTICLE,
        RUNE_REGENERATION_PARTICLE, RUNE_SHIELD_PARTICLE, RUNE_WATER_PARTICLE,
        RUNE_WISDOM_PARTICLE, SECOND_ATTACK_ACTIVITY, SECOND_ATTACK_ATTACHMENT,
        WORLD_LOOT_APPEARANCE_PREFIX, WORLD_LOOT_DEFAULT_APPEARANCE, WORLD_LOOT_NEUTRAL_APPEARANCE,
        WORLD_LOOT_RECIPE_APPEARANCE, WORLD_LOTUS_ORB_APPEARANCE, WORLD_LOTUS_POOL_APPEARANCE,
    },
};
#[cfg(any(test, feature = "snapshot"))]
use gemdota2_draw::Bone;
use gemdota2_draw::{
    ActorDraw, DrawKey, DrawPass, Instance, ResidencyKey, Transform as DrawTransform,
    overlay::srgb_to_linear,
};
use gemdota2_engine::api::{
    ClientApp, PickMesh, Picker, PickupKind, RecentCast, TerrainGrid, TickContext, UnitSample,
    WorldFrame, ability_key,
};
use gemdota2_feed::Session;
use gemdota2_gpu_types::{InstanceKey, Transform as BracketTransform};
use gemdota2_particles::{BonePose, CpIndex, Hitboxes};
use glam::{Mat4, Quat, Vec3};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Fixed per-model GPU instance pool capacity for heroes (including illusions/clones).
pub const HERO_MODEL_POOL_CAPACITY: usize = 8;

/// Fixed per-model GPU instance pool capacity for non-hero units (creeps, structures, summons).
pub const UNIT_MODEL_POOL_CAPACITY: usize = 64;

/// Maximum simultaneous retained corpses (oldest evicted deterministically if exceeded).
const MAX_ACTIVE_CORPSES: usize = 64;
/// Bounded per-epoch metadata cache mapping live non-illusion/non-structure units to their
/// template and activity modifiers so `EventKind::UnitDeathPose` spawns the matching rig.
const MAX_TRACKED_UNIT_META: usize = 1024;
/// Ray-picking half-extent for a ground rune (world units).
const RUNE_PICK_RADIUS: i32 = 48;
/// Ray-picking vertical extent for a floating ground rune (world units).
const RUNE_PICK_HEIGHT: i32 = 96;
/// Ray-picking half-extent for a dropped ground item (world units).
const LOOT_PICK_RADIUS: i32 = 40;
/// Ray-picking vertical extent for a dropped ground item (world units).
const LOOT_PICK_HEIGHT: i32 = 64;
/// High-bit tag separating synthetic per-lotus-orb `InstanceKey` generations from live entity ids.
const LOTUS_ORB_INSTANCE_TAG: u32 = 1_u32 << 31;
/// Low 24-bit generation mask kept inside synthetic per-lotus-orb `InstanceKey` generations.
const LOTUS_ORB_GENERATION_MASK: u32 = (1_u32 << 24) - 1;

// Overlay slots 0..=2 belong to CastBindings gestures (Default, Absolute, Attack);
// slot 3 belongs to ACT_DOTA_CONSTANT_LAYER.
const GESTURE_SLOT_DEFAULT: u8 = 0;
const GESTURE_SLOT_ABSOLUTE: u8 = 1;
const GESTURE_SLOT_ATTACK: u8 = 2;
const CONSTANT_OVERLAY_SLOT: u8 = 3;
/// How long before the match clock's zero constant layers began, in microseconds: longer than any
/// time before the horn, so that a layer is as far along whenever its unit comes into view.
const CONSTANT_LAYER_LEAD: i64 = 3_600_000_000;
const _: () = assert!(CONSTANT_OVERLAY_SLOT > GESTURE_SLOT_ATTACK);

/// Q16.16 3×4 affine bind-pose compensation matrix `M_parent_bind[p] * M_wearable_inv_bind[a]`.
pub type BoneBindDelta = [[i32; 4]; 3];

/// The slot of `items_game.txt` for what a hero attacks with.
const WEAPON_SLOT: &str = "weapon";

/// One bone-merged wearable equipment specification attached to a base `ActorRig`.
pub struct WearableSpec {
    pub model: Link<Model>,
    pub skin: u16,
    /// What its hero attacks with and may throw.
    pub is_weapon: bool,
    pub bone_merge: Vec<Option<u16>>,
    pub bind_deltas: Vec<Option<BoneBindDelta>>,
    pub merge_digest: ResidencyKey,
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

/// Standard ASEQ activities and modifiers resolved once per `SequenceGraph`.
#[derive(Clone, Copy, Debug, Default)]
pub struct StandardActivities {
    pub idle: Option<ActivityId>,
    pub idle_rare: Option<ActivityId>,
    pub run: Option<ActivityId>,
    pub die: Option<ActivityId>,
    pub disabled: Option<ActivityId>,
    pub flail: Option<ActivityId>,
    pub perch: Option<ActivityId>,
    pub constant: Option<ActivityId>,
    pub mod_haste: Option<ModifierId>,
    pub mod_injured: Option<ModifierId>,
    pub mod_run_fast: Option<ModifierId>,
    pub mod_walk: Option<ModifierId>,
    pub mod_flying: Option<ModifierId>,
}

impl StandardActivities {
    #[must_use]
    pub fn resolve(graph: &SequenceGraph) -> Self {
        Self {
            idle: graph.activity("ACT_DOTA_IDLE"),
            idle_rare: graph.activity("ACT_DOTA_IDLE_RARE"),
            run: graph.activity("ACT_DOTA_RUN"),
            die: graph.activity("ACT_DOTA_DIE"),
            disabled: graph.activity("ACT_DOTA_DISABLED"),
            flail: graph.activity("ACT_DOTA_FLAIL"),
            perch: graph
                .activity("ACT_DOTA_MK_TREE_SOAR")
                .or_else(|| graph.activity("ACT_DOTA_MK_TREE_PERCH")),
            constant: graph.activity("ACT_DOTA_CONSTANT_LAYER"),
            mod_haste: graph
                .modifier("haste")
                .or_else(|| graph.modifier("run_haste")),
            mod_injured: graph.modifier("injured"),
            mod_run_fast: graph
                .modifier("run_fast")
                .or_else(|| graph.modifier("fast_run"))
                .or_else(|| graph.modifier("sprint")),
            mod_walk: graph
                .modifier("walk")
                .or_else(|| graph.modifier("jog"))
                .or_else(|| graph.modifier("trot")),
            mod_flying: graph.modifier("flying"),
        }
    }

    fn collect_modifiers(&self, flags: ActivityFlags) -> Vec<ModifierId> {
        let bits = flags.bits;
        if bits == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(5);
        let mut push = |opt: Option<ModifierId>| {
            if let Some(m) = opt
                && !out.contains(&m)
            {
                out.push(m);
            }
        };
        if bits & ActivityFlags::HASTE != 0 {
            push(self.mod_haste);
        }
        if bits & ActivityFlags::INJURED != 0 {
            push(self.mod_injured);
        }
        if bits & ActivityFlags::RUN_FAST != 0 {
            push(self.mod_run_fast);
        }
        if bits & ActivityFlags::WALK != 0 {
            push(self.mod_walk);
        }
        if bits & ActivityFlags::FLYING != 0 {
            push(self.mod_flying);
        }
        out
    }
}

/// Shared, immutable-topology CPU animation rig + pick hitboxes per [`Look`].
pub struct ActorRig {
    pub appearance_key: Option<AssetKey<Appearance>>,
    pub model: Link<Model>,
    pub skin: u16,
    pub is_hero: bool,
    pub scale: f32,
    /// How far over the ground it is held, scaled as it is drawn.
    pub lift: f32,
    /// Scaled world-space upper Z extent derived from `.vmdl_c` geometry/hitboxes for terrain sink.
    pub bounds_height: f32,
    pub graph: Arc<SequenceGraph>,
    pub bone_count: usize,
    pub activities: StandardActivities,
    pub cast_bindings: CastBindings<'static>,
    /// Override/leap activities keyed by ability for voluntary airborne leaps (e.g. Aghanim
    /// `ACT_DOTA_OVERRIDE_ABILITY_2` when the model also has a grounded `ACT_DOTA_CAST_ABILITY_2`).
    pub leap_activities: BTreeMap<AbilityId, ActivityId>,
    pub attack_binding: Option<AttackBinding<'static>>,
    /// Every particle system its attack animations start.
    pub attack_particles: BTreeSet<String>,
    /// What goes on about its body for as long as it is drawn.
    pub worn: Arc<[WornSystem]>,
    pub pick_mesh: Option<PickMesh>,
    /// What particles cover its body by, scaled as it is drawn.
    pub hitboxes: Option<Arc<Hitboxes>>,
    pub wearables: Vec<WearableSpec>,
    pub portrait: Option<PortraitSpec>,
    /// Authored bind-pose local `[x, y, z]` offsets of Lotus Pool `mango1..mango6` flower slots.
    pub lotus_orb_slots: Vec<[f32; 3]>,
}

impl ActorRig {
    fn lift_q16(&self) -> i32 {
        libm::roundf(self.lift * 65536.0) as i32
    }

    /// Where its model is, of a unit that stands here.
    fn held(&self, root: AttachmentPose) -> AttachmentPose {
        AttachmentPose {
            position: root.position + Vec3::Z * self.lift,
            ..root
        }
    }
}

/// How a unit stands and runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Manner {
    /// The bits of what modifies all it does.
    flags: u32,
    /// The one an ability of its own gives it.
    posture: Option<ModifierId>,
}

impl Manner {
    fn of(flags: ActivityFlags, posture: Option<ModifierId>) -> Self {
        Self {
            // `ActivityFlags::MOVING` is a locomotion state bit, not a posture modifier
            // consumed by `collect_modifiers`; exclude it so toggling `MOVING` on a
            // stationary/pinned unit does not spuriously restart idle or cancel fidgets.
            flags: flags.bits & !ActivityFlags::MOVING,
            posture,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BaseMode {
    None,
    Idle(Manner),
    Run(Manner),
    Dead,
    Disabled,
    Flail,
    Leap(AbilityId),
    Perch,
    Objective(ObjectiveState),
    FallbackSequence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActionKind {
    Attack {
        began: i64,
        elapsed_beats: u32,
        recovery: bool,
    },
    Cast {
        ability: AbilityId,
        began: i64,
        recovery: bool,
    },
    Channel {
        ability: AbilityId,
    },
    /// The cast is over, and its gesture goes on over whatever the body does.
    Gesture {
        ability: AbilityId,
        line: Line,
    },
}

/// What ties a caster to a weapon it has thrown, such as the chain of a hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    /// Not seen yet, or nothing is thrown.
    None,
    Out,
    /// On its way back.
    Back,
    /// The weapon is in the hand again.
    Gone,
}

impl Line {
    fn next(self, tether: Option<&TetherView>) -> Self {
        let returns = |tether: &TetherView| tether.head.is_some_and(|head| head.returning);
        match (self, tether) {
            (Self::None, None) => Self::None,
            (_, None) => Self::Gone,
            (Self::Back, Some(_)) => Self::Back,
            (_, Some(tether)) if returns(tether) => Self::Back,
            (_, Some(_)) => Self::Out,
        }
    }

    fn is_over(self) -> bool {
        matches!(self, Self::Back | Self::Gone)
    }
}

/// A particle system the windup of an attack starts.
#[derive(Clone, Debug, PartialEq)]
pub struct WindupCue {
    pub unit: EntityId,
    /// The tick its swing began on, and which of the effects of that it is.
    pub swing: i64,
    pub ordinal: u64,
    pub at: GameTime,
    pub effect: CuedEffect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CuedEffect {
    pub system: String,
    pub placement: WindupPlacement,
    /// It ends when the swing's animation does, `at_once` without fading out.
    pub ends_with_sequence: bool,
    pub at_once: bool,
}

/// Where the control points of a cued particle system go.
#[derive(Clone, Debug, PartialEq)]
pub enum WindupPlacement {
    /// As the system's own configuration of this name says.
    Config(String),
    Anchors(Arc<[Anchor]>),
}

impl WindupPlacement {
    fn of(placement: CuePlacement<'_>) -> Self {
        let (origin, second) = match placement {
            CuePlacement::Config(name) => return Self::Config(name.to_owned()),
            CuePlacement::Points(origin, second) => (origin, second),
        };
        let points = [Some(origin), second].into_iter().enumerate();
        let anchors = points.filter_map(|(index, point)| {
            let CuePoint {
                attach_type,
                attachment,
            } = point?;
            let index = CpIndex::new(index)?;
            Some(Anchor::attached(index, attach_type, attachment))
        });
        Self::Anchors(anchors.collect())
    }
}

impl CuedEffect {
    fn of_marker(marker: &Marker) -> Option<Self> {
        let cue = marker.particle()?;
        Some(Self {
            system: cue.system.to_owned(),
            placement: WindupPlacement::of(cue.placement),
            ends_with_sequence: cue.ends_with_sequence,
            at_once: cue.at_once,
        })
    }

    /// One that goes with every windup of its unit's class.
    fn of_class(system: &str) -> Self {
        Self {
            system: system.to_owned(),
            placement: WindupPlacement::Anchors(Arc::from([Anchor {
                place: AnchorPlace::Attachment(ATTACK_ATTACHMENT.to_owned()),
                upright: true,
                ..Anchor::ORIGIN
            }])),
            ends_with_sequence: false,
            at_once: false,
        }
    }
}

/// An effect of a swing still to start: `late` after its animation is `age` along.
struct AwaitedEffect {
    age: Age,
    late: i64,
    ordinal: u64,
    effect: CuedEffect,
}

/// List what a `swing` starts as its animation goes along, each `late` after its time.
fn await_markers(
    awaited: &mut Vec<AwaitedEffect>,
    animator: &Animator<'_>,
    swing: ActiveAction,
    late: i64,
) {
    for (age, marker) in animator.markers(swing.handle) {
        if let Some(effect) = CuedEffect::of_marker(marker) {
            let ordinal = awaited.len() as u64;
            awaited.push(AwaitedEffect {
                age,
                late,
                ordinal,
                effect,
            });
        }
    }
}

/// How a unit goes about when nothing else has its body.
#[derive(Clone, Copy)]
struct Gait {
    entity: EntityId,
    kind: UnitKind,
    manner: Manner,
    moving: bool,
    rate_bp: u32,
}

/// How far a unit is through its present swing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwingState {
    /// The tick of the match it began on, the same whenever it comes into view.
    pub began: i64,
    /// It has let go of its blow or its missile.
    pub released: bool,
}

/// Per-entity persistent GPU `Animator` driver over a shared `ActorRig`.
/// Keyed by `EntityId` so creeps, illusions, and same-hero units never clobber each other.
pub struct ActorAnim {
    pub look: Look,
    pub instance_key: InstanceKey,
    pub animator: Animator<'static>,
    program_revision: u64,
    base_mode: BaseMode,
    base_rate_bp: u32,
    /// When it next does something else for a while than just stand, or is done with it.
    fidget: Option<GameTime>,
    fidgeting: bool,
    action: Option<(ActionKind, ActiveAction)>,
    constant_started: bool,
    occurrence_seq: u64,
    last_time: GameTime,
    staged_wearables: Vec<(u32, usize)>,
    awaited: Vec<AwaitedEffect>,
    /// What this frame's windup started, until the effects take it.
    cues: Vec<WindupCue>,
    /// The attachment the last swing throws from.
    attack_attachment: &'static str,
    /// The animation of that swing as it is seen, once it has let go.
    throw: Option<Timing>,
}

/// Reference to one live animated actor and its staged wearable merge links for GPU submission.
pub struct LiveAnimatedActor<'a> {
    pub instance_key: InstanceKey,
    pub program_revision: u64,
    pub animator: &'a Animator<'static>,
    pub rig: &'a ActorRig,
    pub staged_wearables: &'a [(u32, usize)],
}

/// An authored marker a staged actor's sequence has just passed.
pub struct ReachedMarker<'a> {
    pub entity: EntityId,
    pub at: GameTime,
    /// Distinguishes markers of one actor at one instant.
    pub ordinal: u16,
    pub marker: &'a Marker,
}

impl ActorAnim {
    #[must_use]
    fn new(look: Look, instance_key: InstanceKey, rig: &ActorRig) -> Self {
        Self {
            look,
            instance_key,
            animator: Animator::new_shared(Arc::clone(&rig.graph)),
            program_revision: 1,
            base_mode: BaseMode::None,
            base_rate_bp: dotaoss_proto::ActivityView::NOMINAL_RATE_BP,
            fidget: None,
            fidgeting: false,
            action: None,
            constant_started: false,
            occurrence_seq: 0,
            last_time: GameTime(i64::MIN),
            staged_wearables: Vec::new(),
            awaited: Vec::new(),
            cues: Vec::new(),
            attack_attachment: ATTACK_ATTACHMENT,
            throw: None,
        }
    }

    fn bump_program(&mut self) {
        self.program_revision = self.program_revision.wrapping_add(1);
    }

    fn reset(&mut self, rig: &ActorRig) {
        self.animator = Animator::new_shared(Arc::clone(&rig.graph));
        self.awaited.clear();
        self.throw = None;
        self.bump_program();
        self.base_mode = BaseMode::None;
        self.base_rate_bp = dotaoss_proto::ActivityView::NOMINAL_RATE_BP;
        self.action = None;
        self.constant_started = false;
        self.last_time = GameTime(i64::MIN);
    }

    fn next_draw_key(&mut self, entity: EntityId, role: u32) -> AnimDrawKey {
        self.occurrence_seq = self.occurrence_seq.wrapping_add(1);
        draw_key(entity, role, self.occurrence_seq)
    }

    fn drain_markers(
        &mut self,
        entity: EntityId,
        at: GameTime,
        rig: &ActorRig,
        reached: &mut dyn FnMut(ReachedMarker<'_>),
    ) {
        if at < self.animator.latest_time() {
            self.reset(rig);
            return;
        }
        for ordinal in 0..256 {
            let Some(due) = self.animator.next_marker() else {
                return;
            };
            if due.at >= at {
                return;
            }
            // Marker fires advance `latest_time()` without changing the compiled GPU program.
            let Some(marker) = self.animator.fire(due) else {
                self.reset(rig);
                return;
            };
            reached(ReachedMarker {
                entity,
                at: due.at,
                ordinal,
                marker,
            });
        }
        self.reset(rig);
    }

    fn swing(&self) -> Option<SwingState> {
        match self.action {
            Some((
                ActionKind::Attack {
                    began, recovery, ..
                },
                _,
            )) => Some(SwingState {
                began,
                released: recovery,
            }),
            _ => None,
        }
    }

    /// Cue what the present swing of a `unit` has come to by `at`, its windup going by `windup`
    /// and what follows by `recovery`.
    fn cue_due(&mut self, unit: EntityId, at: GameTime, windup: Timing, recovery: Option<Timing>) {
        let Some(SwingState { began: swing, .. }) = self.swing() else {
            return;
        };
        let cues = &mut self.cues;
        self.awaited.retain(|awaited| {
            let recovery = recovery.and_then(|timing| timing.reaches(awaited.age));
            let reached = recovery.or_else(|| windup.reaches(awaited.age));
            let due = reached.map(|reached| GameTime(reached.0.saturating_add(awaited.late)));
            let Some(due) = due.filter(|due| *due <= at) else {
                return true;
            };
            cues.push(WindupCue {
                unit,
                swing,
                ordinal: awaited.ordinal,
                at: due,
                effect: awaited.effect.clone(),
            });
            false
        });
    }

    fn stop_active_action(&mut self, at: GameTime, pose_errors: &mut u64) {
        self.awaited.clear();
        self.throw = None;
        if let Some((_, active)) = self.action.take()
            && active.handle.slot() != Slot::Base
        {
            match self.animator.stop(active.handle, at, Stop::Authored) {
                Ok(()) => self.bump_program(),
                Err(_) => *pose_errors = pose_errors.saturating_add(1),
            }
        }
    }

    fn start_base_activity(
        &mut self,
        entity: EntityId,
        activity: ActivityId,
        mods: &[ModifierId],
        phase: Phase,
        timing: Timing,
        pose_errors: &mut u64,
    ) -> bool {
        let key = self.next_draw_key(entity, phase as u32);
        match self.animator.start(
            Slot::Base,
            AnimIntent {
                selection: Selection::Activity(activity, mods),
                phase,
                key,
                timing,
            },
        ) {
            Ok(_) => {
                self.bump_program();
                true
            }
            Err(_) => {
                *pose_errors = pose_errors.saturating_add(1);
                false
            }
        }
    }

    fn ensure_constant_layer(&mut self, entity: EntityId, rig: &ActorRig, at: GameTime) {
        if !self.constant_started
            && let Some(constant) = rig.activities.constant
            && let Some(slot) = Slot::overlay(CONSTANT_OVERLAY_SLOT)
        {
            let running = at.0.saturating_add(CONSTANT_LAYER_LEAD);
            let age = u64::try_from(running).ok().and_then(Age::from_micros);
            if self
                .animator
                .start(
                    slot,
                    AnimIntent {
                        selection: Selection::Activity(constant, &[]),
                        phase: Phase::Constant,
                        key: draw_key(entity, 99, 0),
                        timing: Timing {
                            at,
                            age: age.unwrap_or(Age::ZERO),
                            rate: Rate::NORMAL,
                        },
                    },
                )
                .is_ok()
            {
                self.constant_started = true;
                self.bump_program();
            }
        }
    }

    fn force_base(
        &mut self,
        entity: EntityId,
        override_act: (BaseMode, Option<ActivityId>, Phase),
        mods: &[ModifierId],
        at: GameTime,
        pose_errors: &mut u64,
    ) {
        let (mode, activity, phase) = override_act;
        self.stop_active_action(at, pose_errors);
        if self.base_mode != mode
            && let Some(act) = activity
            && self.start_base_activity(
                entity,
                act,
                mods,
                phase,
                Timing {
                    at,
                    age: Age::ZERO,
                    rate: Rate::NORMAL,
                },
                pose_errors,
            )
        {
            self.base_mode = mode;
            self.base_rate_bp = dotaoss_proto::ActivityView::NOMINAL_RATE_BP;
        }
    }

    fn drive_cast_phase(
        &mut self,
        rig: &ActorRig,
        obs: &dotaoss_proto::UnitView,
        mods: &[ModifierId],
        step: ActionStep,
        recent_cast: Option<RecentCast>,
        pose_errors: &mut u64,
    ) -> bool {
        let ActionStep {
            at,
            rate,
            elapsed_beats,
            beats_per_second,
            tick,
            recovery,
            ..
        } = step;
        let elapsed_micros = u64::from(elapsed_beats) * 1_000_000 / beats_per_second;
        let age = Age::from_micros(elapsed_micros).unwrap_or(Age::ZERO);
        let timing = Timing { at, age, rate };
        let backswing_elapsed = Span(u32::try_from(elapsed_micros).unwrap_or(u32::MAX));
        let beats_per_tick = Beat::PER_TICK.max(1);
        let started_tick = tick
            .saturating_sub(i64::try_from(u64::from(elapsed_beats) / beats_per_tick).unwrap_or(0));
        let is_instant_cast = |ab: AbilityId, level: u32| {
            rig.cast_bindings
                .get(ability_key(ab))
                .and_then(|b| b.cast_point(level))
                .is_none_or(|p| p.0 == 0)
        };
        let fresh_recent = recent_cast
            .filter(|rc| at.0 >= rc.start_us && at.0.saturating_sub(rc.start_us) <= 1_500_000);
        let ability = obs
            .action
            .and_then(|a| match a.inflictor {
                Some(Inflictor::Ability(id)) => Some(id),
                _ => None,
            })
            .or_else(|| {
                recovery
                    .then(|| {
                        fresh_recent
                            .filter(|rc| is_instant_cast(rc.ability, rc.level))
                            .map(|rc| rc.ability)
                    })
                    .flatten()
            });
        match (ability, self.action) {
            (
                Some(ab),
                Some((
                    ActionKind::Cast {
                        ability: prev,
                        began,
                        recovery: prev_rec,
                    },
                    active,
                )),
            ) if prev == ab && (recovery || !prev_rec) => {
                if recovery && !prev_rec {
                    match active.enter_recovery(
                        &mut self.animator,
                        at,
                        backswing_elapsed,
                        cast_backswing_span(ab),
                    ) {
                        Ok(()) => self.bump_program(),
                        Err(_) => *pose_errors = pose_errors.saturating_add(1),
                    }
                    self.action = Some((
                        ActionKind::Cast {
                            ability: ab,
                            began,
                            recovery: true,
                        },
                        active,
                    ));
                }
                active.handle.slot() == Slot::Base
            }
            (Some(ab), _) => {
                self.stop_active_action(timing.at, pose_errors);
                let matching_recent = fresh_recent.filter(|rc| rc.ability == ab);
                let level = obs.abilities.iter().find(|slot| slot.id == ab).map_or_else(
                    || matching_recent.map_or(1, |rc| rc.level),
                    |slot| u32::from(slot.level.unwrap_or(1).max(1)),
                );
                let (began, start_timing) = if recovery && let Some(rc) = matching_recent {
                    let elapsed = u64::try_from(at.0.saturating_sub(rc.start_us)).unwrap_or(0);
                    (
                        rc.start_tick,
                        Timing {
                            at,
                            age: Age::from_micros(elapsed).unwrap_or(Age::ZERO),
                            rate,
                        },
                    )
                } else {
                    (started_tick, timing)
                };
                let key = draw_key(obs.id, 10, began as u64);
                if let Ok(active) = rig.cast_bindings.start(
                    &mut self.animator,
                    CastFact {
                        ability: Some(ability_key(ab)),
                        stage: CastStage::Windup(level),
                        modifiers: mods,
                        key,
                        time: ActionTime::Elapsed(start_timing),
                    },
                ) {
                    self.bump_program();
                    let owns_base = active.handle.slot() == Slot::Base;
                    if owns_base {
                        self.base_mode = BaseMode::None;
                    }
                    self.action = Some((
                        ActionKind::Cast {
                            ability: ab,
                            began,
                            recovery,
                        },
                        active,
                    ));
                    owns_base
                } else {
                    false
                }
            }
            (
                None,
                Some((
                    ActionKind::Cast {
                        ability: prev,
                        began,
                        recovery: prev_rec,
                    },
                    active,
                )),
            ) if recovery => {
                if !prev_rec {
                    match active.enter_recovery(
                        &mut self.animator,
                        at,
                        backswing_elapsed,
                        cast_backswing_span(prev),
                    ) {
                        Ok(()) => self.bump_program(),
                        Err(_) => *pose_errors = pose_errors.saturating_add(1),
                    }
                    self.action = Some((
                        ActionKind::Cast {
                            ability: prev,
                            began,
                            recovery: true,
                        },
                        active,
                    ));
                }
                active.handle.slot() == Slot::Base
            }
            _ => {
                self.stop_active_action(timing.at, pose_errors);
                false
            }
        }
    }

    /// Whether the weapon of the unit is out of its hand.
    fn has_thrown(&self) -> bool {
        let kind = self.action.map(|(kind, _)| kind);
        matches!(
            kind,
            Some(ActionKind::Gesture {
                line: Line::Out | Line::Back,
                ..
            })
        )
    }

    /// Whether the gesture of a cast that is over plays on, as all of them do up to their end. That of
    /// a throw gives way to another when the weapon turns back.
    fn go_on_gesturing(
        &mut self,
        rig: &ActorRig,
        (caster, tethers): (EntityId, &[TetherView]),
        mods: &[ModifierId],
        timing: Timing,
    ) -> bool {
        let Some((kind, active)) = self.action else {
            return false;
        };
        let (ability, before) = match kind {
            ActionKind::Cast { ability, .. } => (ability, Line::None),
            ActionKind::Gesture { ability, line } => (ability, line),
            ActionKind::Attack { .. } | ActionKind::Channel { .. } => return false,
        };
        if active.handle.slot() == Slot::Base {
            return false;
        }
        let of = Inflictor::Ability(ability);
        let bound = rig.cast_bindings.get(ability_key(ability));
        let throws = bound.is_some_and(|own| matches!(own.returning, ActivityLink::Model(_)));
        let mut own = tethers.iter().filter(|_| throws);
        let own = own.find(|tether| tether.source == Some(caster) && tether.inflictor == of);
        let line = before.next(own);
        let kind = ActionKind::Gesture { ability, line };
        self.action = Some((kind, active));
        if line.is_over() && !before.is_over() {
            let fact = CastFact {
                ability: Some(ability_key(ability)),
                stage: CastStage::Return,
                modifiers: mods,
                key: self.next_draw_key(caster, 13),
                time: ActionTime::Elapsed(timing),
            };
            if let Ok(active) = rig.cast_bindings.start(&mut self.animator, fact) {
                self.bump_program();
                self.action = Some((kind, active));
            }
        }
        true
    }

    fn drive_channel_phase(
        &mut self,
        rig: &ActorRig,
        obs: &dotaoss_proto::UnitView,
        mods: &[ModifierId],
        step: ActionStep,
        pose_errors: &mut u64,
    ) -> bool {
        let ActionStep {
            at,
            rate,
            elapsed_beats,
            beats_per_second,
            ..
        } = step;
        let Some(ch_ability) = obs
            .action
            .filter(|a| a.phase == ActionPhase::Channel)
            .and_then(|a| match a.inflictor {
                Some(Inflictor::Ability(id)) => Some(id),
                _ => None,
            })
        else {
            self.stop_active_action(at, pose_errors);
            return false;
        };
        let elapsed_micros = u64::from(elapsed_beats) * 1_000_000 / beats_per_second;
        let bound = rig.cast_bindings.get(ability_key(ch_ability));
        let channel_continues_cast = bound.is_some_and(|b| {
            matches!(
                (&b.cast, &b.channel),
                (ActivityLink::Model(cast_act), ActivityLink::Model(chan_act))
                    if cast_act == chan_act
            )
        });
        match self.action {
            Some((ActionKind::Channel { ability: prev }, active)) if prev == ch_ability => {
                active.handle.slot() == Slot::Base
            }
            // When the channel sequence is baked into the cast sequence itself (e.g. Enigma
            // Black Hole 5.4s, Crystal Maiden Freezing Field 10s, Witch Doctor Death Ward 8.5s),
            // promote the active cast seamlessly into Channel without rewinding to frame 0.
            Some((ActionKind::Cast { ability: prev, .. }, active))
                if prev == ch_ability && channel_continues_cast =>
            {
                self.action = Some((
                    ActionKind::Channel {
                        ability: ch_ability,
                    },
                    active,
                ));
                active.handle.slot() == Slot::Base
            }
            _ => {
                self.stop_active_action(at, pose_errors);
                let level = obs
                    .abilities
                    .iter()
                    .find(|slot| slot.id == ch_ability)
                    .map_or(1, |slot| u32::from(slot.level.unwrap_or(1).max(1)));
                let cast_point_us = if channel_continues_cast {
                    bound
                        .and_then(|b| b.cast_point(level))
                        .map_or(0, |p| u64::from(p.0))
                } else {
                    0
                };
                let age = Age::from_micros(elapsed_micros.saturating_add(cast_point_us))
                    .unwrap_or(Age::ZERO);
                let timing = Timing { at, age, rate };
                let key = self.next_draw_key(obs.id, 11);
                if let Ok(active) = rig.cast_bindings.start(
                    &mut self.animator,
                    CastFact {
                        ability: Some(ability_key(ch_ability)),
                        stage: CastStage::Channel,
                        modifiers: mods,
                        key,
                        time: ActionTime::Elapsed(timing),
                    },
                ) {
                    self.bump_program();
                    let owns_base = active.handle.slot() == Slot::Base;
                    if owns_base {
                        self.base_mode = BaseMode::None;
                    }
                    self.action = Some((
                        ActionKind::Channel {
                            ability: ch_ability,
                        },
                        active,
                    ));
                    owns_base
                } else {
                    false
                }
            }
        }
    }

    /// Start a swing, and list what that is to start in turn: the `windups` of its unit's class at
    /// once, and what its animation names as it goes along. In build 7029 the body the simulation
    /// moves swings besides the one that is seen, always with the model's first attack, and starts
    /// what that names on time. What the one that is seen starts comes a tick later.
    fn start_swing(
        &mut self,
        rig: &ActorRig,
        windups: &[String],
        obs: &dotaoss_proto::UnitView,
        mods: &[ModifierId],
        step: ActionStep,
        progress: &SwingProgress,
    ) -> Option<()> {
        let binding = rig.attack_binding.as_ref()?;
        let swing = Swing {
            distance: Some(AttackDistance(obs.attack_range.raw.max(0) as u32)),
            speed: Some(AttackSpeed(obs.attack_speed.raw.max(0) as u32)),
        };
        let key = draw_key(obs.id, 12, progress.began.cast_unsigned());
        let time = ActionTime::Elapsed(Timing {
            at: step.at,
            age: progress.windup_age,
            rate: progress.windup.rate,
        });
        let active = binding.start(&mut self.animator, swing, mods, key, time);
        let active = active.ok()?;
        self.bump_program();
        self.base_mode = BaseMode::None;
        self.action = Some((
            ActionKind::Attack {
                began: progress.began,
                elapsed_beats: step.elapsed_beats,
                recovery: false,
            },
            active,
        ));
        self.attack_attachment = if active.is_alternate() {
            SECOND_ATTACK_ATTACHMENT
        } else {
            ATTACK_ATTACHMENT
        };
        let class = (0..).zip(windups).map(|(ordinal, system)| AwaitedEffect {
            age: Age::ZERO,
            late: 0,
            ordinal,
            effect: CuedEffect::of_class(system),
        });
        self.awaited = class.collect();
        if !rig.attack_particles.is_empty() {
            await_markers(
                &mut self.awaited,
                &self.animator,
                active,
                step.tick_micros(),
            );
            let mut body = Animator::new_shared(Arc::clone(&rig.graph));
            if let Ok(first) = binding.start_first(&mut body, swing, mods, key, time) {
                await_markers(&mut self.awaited, &body, first, 0);
            }
        }
        Some(())
    }

    fn drive_attack_phase(
        &mut self,
        rig: &ActorRig,
        windups: &[String],
        obs: &dotaoss_proto::UnitView,
        mods: &[ModifierId],
        step: ActionStep,
        pose_errors: &mut u64,
    ) -> bool {
        let ActionStep {
            at,
            elapsed_beats,
            recovery,
            ..
        } = step;
        let attack_rate = attack_rate(rig, obs, step.rate);
        let progress = SwingProgress::of(obs, step, attack_rate);
        let restart_swing = match self.action {
            Some((
                ActionKind::Attack {
                    elapsed_beats: prev_elapsed,
                    recovery: prev_rec,
                    ..
                },
                _,
            )) => !recovery && (prev_rec || elapsed_beats < prev_elapsed),
            _ => true,
        };
        if restart_swing {
            self.stop_active_action(at, pose_errors);
            let started = self.start_swing(rig, windups, obs, mods, step, &progress);
            if started.is_none() {
                return false;
            }
        }
        let Some((
            ActionKind::Attack {
                began,
                recovery: prev_rec,
                ..
            },
            active,
        )) = self.action
        else {
            return false;
        };
        if recovery && !prev_rec {
            match active.enter_recovery(&mut self.animator, at, progress.backswing, None) {
                Ok(()) => self.bump_program(),
                Err(_) => *pose_errors = pose_errors.saturating_add(1),
            }
        } else if let Some(current) = self.animator.current(active.handle.slot())
            && current.handle == active.handle
            && current.timing.rate != attack_rate
            && let Some(retimed) = current.timing.retime(at, attack_rate)
        {
            match self
                .animator
                .reanchor(active.handle, current.phase, retimed)
            {
                Ok(()) => self.bump_program(),
                Err(_) => *pose_errors = pose_errors.saturating_add(1),
            }
        }
        self.action = Some((
            ActionKind::Attack {
                began,
                elapsed_beats,
                recovery,
            },
            active,
        ));
        let recovering = progress.released_at.and_then(|released_at| {
            let current = self.animator.current(active.handle.slot())?;
            progress.windup.retime(released_at, current.timing.rate)
        });
        self.cue_due(obs.id, at, progress.windup, recovering);
        self.throw = progress.throw;
        true
    }

    /// Its body as its throw is seen. None when it is not in one.
    fn throwing(&self, at: GameTime) -> Option<Animator<'static>> {
        let Some((ActionKind::Attack { .. }, active)) = self.action else {
            return None;
        };
        let throw = self.throw?;
        let mut body = self.animator.clone();
        let current = body.current(active.handle.slot())?;
        let (phase, rate) = (current.phase, current.timing.rate);
        let age = Timing { rate, ..throw }.age_at(at)?;
        body.reanchor(active.handle, phase, Timing { at, age, rate })
            .ok()?;
        Some(body)
    }

    fn drive_locomotion(
        &mut self,
        rig: &ActorRig,
        gait: Gait,
        mods: &[ModifierId],
        timing: Timing,
        pose_errors: &mut u64,
    ) {
        let Timing { at, rate, .. } = timing;
        let Gait {
            entity,
            manner,
            moving,
            rate_bp,
            ..
        } = gait;
        let desired = if moving {
            BaseMode::Run(manner)
        } else {
            BaseMode::Idle(manner)
        };
        if self.base_mode != desired {
            let (activity, phase_tag) = if moving {
                (rig.activities.run.or(rig.activities.idle), Phase::Walk)
            } else {
                (rig.activities.idle, Phase::Rest)
            };
            if let Some(act) = activity {
                if self.start_base_activity(
                    entity,
                    act,
                    mods,
                    phase_tag,
                    Timing {
                        at,
                        age: Age::ZERO,
                        rate,
                    },
                    pose_errors,
                ) {
                    self.base_mode = desired;
                    self.base_rate_bp = rate_bp;
                    self.await_fidget(rig, gait, at, mods);
                }
            } else if self.base_mode != BaseMode::FallbackSequence
                && let Some((first_seq, _)) = rig.graph.sequences().next()
            {
                let key = self.next_draw_key(entity, 0);
                if self
                    .animator
                    .start(
                        Slot::Base,
                        AnimIntent {
                            selection: Selection::Named(first_seq),
                            phase: Phase::Rest,
                            key,
                            timing: Timing {
                                at,
                                age: Age::ZERO,
                                rate: Rate::NORMAL,
                            },
                        },
                    )
                    .is_ok()
                {
                    self.bump_program();
                    self.base_mode = BaseMode::FallbackSequence;
                    self.base_rate_bp = dotaoss_proto::ActivityView::NOMINAL_RATE_BP;
                }
            }
        } else if self.base_rate_bp != rate_bp
            && let Some(current) = self.animator.current(Slot::Base)
            && let Some(retimed) = current.timing.retime(at, rate)
        {
            let handle = current.handle;
            let phase_tag = current.phase;
            if self.animator.reanchor(handle, phase_tag, retimed).is_ok() {
                self.bump_program();
                self.base_rate_bp = rate_bp;
            }
        }
        if self.base_mode == desired && !moving {
            // If a weighted `ACT_DOTA_IDLE` rolled a non-looping rare variant (e.g. Gyrocopter),
            // advance to the next variation at its cycle boundary so the unit never freezes in-world.
            if !self.fidgeting
                && let Some(current) = self.animator.current(Slot::Base)
                && !current.looping
                && let Some(due) = self.animator.next_variation(Slot::Base)
                && due.at <= at
            {
                let mut due = due;
                for _ in 0..8 {
                    if self.animator.vary(due, mods).is_err() {
                        break;
                    }
                    self.bump_program();
                    let Some(next_cur) = self.animator.current(Slot::Base) else {
                        break;
                    };
                    if next_cur.looping {
                        break;
                    }
                    let Some(next_due) = self.animator.next_variation(Slot::Base) else {
                        break;
                    };
                    if next_due.at > at {
                        break;
                    }
                    due = next_due;
                }
            }
            self.fidget(rig, gait, mods, timing, pose_errors);
        }
    }

    /// Draw how long it stands before it next does something else, if its model has anything for
    /// that.
    fn await_fidget(&mut self, rig: &ActorRig, gait: Gait, at: GameTime, mods: &[ModifierId]) {
        self.fidgeting = false;
        let key = draw_key(gait.entity, 13, self.occurrence_seq);
        let has_any = rig
            .activities
            .idle_rare
            .is_some_and(|rare| rig.graph.select(rare, mods, key).is_some());
        self.fidget =
            has_any.then(|| GameTime(at.0.saturating_add(fidget_interval(gait.kind, &key))));
    }

    /// Break the monotony of standing around when it is time to, and go back to that after.
    fn fidget(
        &mut self,
        rig: &ActorRig,
        gait: Gait,
        mods: &[ModifierId],
        timing: Timing,
        pose_errors: &mut u64,
    ) {
        let at = timing.at;
        if self.fidget.is_none_or(|due| at < due) {
            return;
        }
        let next = if self.fidgeting {
            rig.activities.idle
        } else {
            rig.activities.idle_rare
        };
        let Some(next) = next else {
            return;
        };
        if !self.start_base_activity(gait.entity, next, mods, Phase::Rest, timing, pose_errors) {
            self.fidget = None;
            return;
        }
        if self.fidgeting {
            self.await_fidget(rig, gait, at, mods);
            return;
        }
        let playing = self.animator.current(Slot::Base);
        let length = playing.and_then(|playing| {
            rig.graph
                .duration(playing.sequence, self.animator.drivers())
        });
        self.fidgeting = true;
        self.fidget = length.map(|length| GameTime(at.0.saturating_add(i64::from(length.0))));
    }

    /// Rest as `poses` have the objective of the map that it is, in its state. Whether it is one.
    fn rest_as_objective(
        &mut self,
        rig: &ActorRig,
        poses: &[ObjectivePose],
        unit: &UnitSample<'_>,
        frame: &WorldFrame<'_>,
        pose_errors: &mut u64,
    ) -> bool {
        let obs = unit.observation();
        let last = match self.base_mode {
            BaseMode::Objective(state) => Some(state),
            _ => None,
        };
        let state = objective_state(obs, frame, last);
        let Some(pose) = poses.get(state as usize) else {
            return false;
        };
        let activity = pose.activity.as_deref();
        let activity = activity.map(|name| rig.graph.activity(name));
        if activity == Some(None) {
            return false;
        }
        let modifier = pose.modifier.as_deref();
        let modifier = modifier.and_then(|name| rig.graph.modifier(name));
        let mode = BaseMode::Objective(state);
        if last.is_some_and(|last| poses.get(last as usize) == Some(pose)) {
            // Both states look the same: it goes on as it is.
            self.base_mode = mode;
        }
        self.force_base(
            obs.id,
            (mode, activity.flatten(), Phase::Rest),
            modifier.as_slice(),
            frame.game_time(),
            pose_errors,
        );
        true
    }

    fn drive(
        &mut self,
        (rig, meta): (&ActorRig, Option<&UnitCombatMeta>),
        unit: &UnitSample<'_>,
        frame: &WorldFrame<'_>,
        recent_cast: Option<RecentCast>,
        pose_errors: &mut u64,
        reached: &mut dyn FnMut(ReachedMarker<'_>),
    ) {
        let obs = unit.observation();
        let at = frame.game_time();
        self.instance_key = unit.key();
        self.drain_markers(obs.id, at, rig, reached);
        self.last_time = at;
        self.ensure_constant_layer(obs.id, rig, at);

        let mut mod_buf = rig.activities.collect_modifiers(obs.activity.modifiers);
        let latched = unit.latched_run();
        let posture = match latched {
            Some(run) => rig.graph.modifier(run.modifier),
            None => posture(|name| rig.graph.modifier(name), obs),
        };
        mod_buf.extend(posture);
        let mods = mod_buf.as_slice();
        let rate_bp = latched.map_or(obs.activity.rate_bp, |run| run.rate_bp);
        let rate_bp = rate_bp.max(1);
        let rate = rate_from_bp(rate_bp);

        if obs.hp <= 0 {
            self.force_base(
                obs.id,
                (BaseMode::Dead, rig.activities.die, Phase::Death),
                mods,
                at,
                pose_errors,
            );
            return;
        }
        let mut voluntary_leap = false;
        if let Some(forced) = obs.forced {
            if let Some(ability) = voluntary_leap_ability(obs, forced) {
                voluntary_leap = true;
                if let Some(act) = resolve_leap_activity(rig, ability) {
                    self.force_base(
                        obs.id,
                        (BaseMode::Leap(ability), Some(act), Phase::Cast),
                        mods,
                        at,
                        pose_errors,
                    );
                    return;
                }
            } else if rig.activities.flail.is_some() {
                self.force_base(
                    obs.id,
                    (BaseMode::Flail, rig.activities.flail, Phase::Rest),
                    mods,
                    at,
                    pose_errors,
                );
                return;
            }
        }
        if !voluntary_leap && let Some(leap_ability) = leap_effect_ability(obs) {
            voluntary_leap = true;
            if let Some(act) = resolve_leap_activity(rig, leap_ability) {
                self.force_base(
                    obs.id,
                    (BaseMode::Leap(leap_ability), Some(act), Phase::Cast),
                    mods,
                    at,
                    pose_errors,
                );
                return;
            }
        }
        if is_perched_effect(obs)
            && let Some(perch) = rig.activities.perch.or(rig.activities.idle)
        {
            self.force_base(
                obs.id,
                (BaseMode::Perch, Some(perch), Phase::Rest),
                mods,
                at,
                pose_errors,
            );
            return;
        }
        if !voluntary_leap
            && (obs.statuses.bits & StatusFlags::STUNNED) != 0
            && rig.activities.disabled.is_some()
        {
            self.force_base(
                obs.id,
                (BaseMode::Disabled, rig.activities.disabled, Phase::Rest),
                mods,
                at,
                pose_errors,
            );
            return;
        }

        if let Some(meta) = meta
            && self.rest_as_objective(rig, &meta.objective_poses, unit, frame, pose_errors)
        {
            return;
        }

        let windups = meta.map_or(&[][..], |meta| &meta.windup_particles);
        let tick = frame.game_tick();
        let tick_rate = frame.rate();
        let beats_per_second = Beat::PER_TICK * u64::from(tick_rate.per_second());
        let map_id = frame.map_id();
        let now_tick = dotaoss_proto::Tick::new(frame.header().tick);
        let act_view = obs.action;
        let elapsed_beats = act_view.map_or(0, |a| {
            u32::try_from(a.phase_zero.until(now_tick)).unwrap_or(u32::MAX)
        });

        let [from, to] = unit.bracket();
        let is_moving = latched.is_some() || from.xy != to.xy;
        let action_owns_base = match act_view.map(|a| a.phase) {
            Some(ActionPhase::CastPoint | ActionPhase::CastBackswing) => self.drive_cast_phase(
                rig,
                obs,
                mods,
                ActionStep {
                    at,
                    rate,
                    elapsed_beats,
                    beats_per_second,
                    tick,
                    tick_rate,
                    map_id,
                    recovery: act_view.is_some_and(|a| a.phase == ActionPhase::CastBackswing),
                },
                recent_cast,
                pose_errors,
            ),
            Some(ActionPhase::Channel) => self.drive_channel_phase(
                rig,
                obs,
                mods,
                ActionStep {
                    at,
                    rate,
                    elapsed_beats,
                    beats_per_second,
                    tick,
                    tick_rate,
                    map_id,
                    recovery: false,
                },
                pose_errors,
            ),
            Some(ActionPhase::AttackWindup | ActionPhase::AttackBackswing) => self
                .drive_attack_phase(
                    rig,
                    windups,
                    obs,
                    mods,
                    ActionStep {
                        at,
                        rate,
                        elapsed_beats,
                        beats_per_second,
                        tick,
                        tick_rate,
                        map_id,
                        recovery: act_view.is_some_and(|a| a.phase == ActionPhase::AttackBackswing),
                    },
                    pose_errors,
                ),
            None => {
                let timing = Timing {
                    at,
                    age: Age::ZERO,
                    rate,
                };
                if self.go_on_gesturing(rig, (obs.id, frame.tethers()), mods, timing) {
                    false
                } else if let Some(rc) = recent_cast
                    && !is_moving
                    && obs.pos == rc.cast_pos
                    && let key = draw_key(obs.id, 10, rc.start_tick as u64)
                    && fast_cast_active(rig, self.animator.drivers(), rc, mods, key, at, rate)
                {
                    if let Some((
                        ActionKind::Cast {
                            ability: prev,
                            began,
                            ..
                        },
                        active,
                    )) = self.action
                        && prev == rc.ability
                        && began == rc.start_tick
                    {
                        active.handle.slot() == Slot::Base
                    } else {
                        self.stop_active_action(at, pose_errors);
                        let elapsed_us =
                            u64::try_from(at.0.saturating_sub(rc.start_us)).unwrap_or(0);
                        let cast_timing = Timing {
                            at,
                            age: Age::from_micros(elapsed_us).unwrap_or(Age::ZERO),
                            rate,
                        };
                        if let Ok(active) = rig.cast_bindings.start(
                            &mut self.animator,
                            CastFact {
                                ability: Some(ability_key(rc.ability)),
                                stage: CastStage::Windup(rc.level),
                                modifiers: mods,
                                key,
                                time: ActionTime::Elapsed(cast_timing),
                            },
                        ) {
                            self.bump_program();
                            let owns_base = active.handle.slot() == Slot::Base;
                            if owns_base {
                                self.base_mode = BaseMode::None;
                            }
                            self.action = Some((
                                ActionKind::Cast {
                                    ability: rc.ability,
                                    began: rc.start_tick,
                                    recovery: true,
                                },
                                active,
                            ));
                            owns_base
                        } else {
                            false
                        }
                    }
                } else {
                    self.stop_active_action(at, pose_errors);
                    false
                }
            }
        };

        if !action_owns_base {
            let gait = Gait {
                entity: obs.id,
                kind: obs.kind,
                manner: Manner::of(obs.activity.modifiers, posture),
                moving: is_moving,
                rate_bp,
            };
            let timing = Timing {
                at,
                age: Age::ZERO,
                rate,
            };
            self.drive_locomotion(rig, gait, mods, timing, pose_errors);
        }
    }
}

#[derive(Clone, Copy)]
struct ActionStep {
    at: GameTime,
    rate: Rate,
    elapsed_beats: u32,
    beats_per_second: u64,
    /// Of the match, counted from the horn and without pauses.
    tick: i64,
    tick_rate: TickRate,
    map_id: dotaoss_proto::MapId,
    recovery: bool,
}

impl ActionStep {
    fn tick_micros(self) -> i64 {
        1_000_000 / i64::from(self.tick_rate.per_second())
    }
}

/// How far a swing is, and when it began and let go: the same whenever it comes into view.
struct SwingProgress {
    /// The tick of the match it began on.
    began: i64,
    /// Its animation from then on, up to the release.
    windup: Timing,
    released_at: Option<GameTime>,
    /// How far along that is by now, or was at the release.
    windup_age: Age,
    /// Its animation as it is seen, from the first tick that has it let go. In build 7029 the body
    /// that is seen swings a tick after the one the simulation moves, so it is still a tick short of
    /// the attack point then.
    throw: Option<Timing>,
    backswing: Span,
}

impl SwingProgress {
    /// Of a swing that winds up at `rate`.
    fn of(obs: &dotaoss_proto::UnitView, step: ActionStep, rate: Rate) -> Self {
        let speed = dotaoss_core::exact_attack_speed(obs);
        let gain = i64::from(dotaoss_core::attack_gain(speed)).max(1);
        let base_beats = i64::try_from(Beat::PER_TICK).unwrap_or(1_000);
        let point_clock = || {
            let map = dotaoss_core::map_of(step.map_id);
            let point = dotaoss_core::unit_definition_of_view(map, obs)?.attack_point;
            let point = dotaoss_core::beats_at(GameSpan::from_millis(point), step.tick_rate);
            Some(
                i64::try_from(point)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(base_beats)
                    / gain,
            )
        };
        let elapsed = i64::from(step.elapsed_beats);
        let (windup, backswing) = if step.recovery {
            (point_clock().unwrap_or(0), elapsed)
        } else {
            (elapsed, 0)
        };
        let beats_per_second = i128::from(step.beats_per_second);
        let micros = |beats: i64| {
            let micros = (i128::from(beats) * 1_000_000).div_euclid(beats_per_second);
            i64::try_from(micros).unwrap_or(i64::MAX)
        };
        // Where the match is, in clock beats (Beat::PER_TICK per tick).
        let now = step.tick.saturating_mul(base_beats);
        let released = now.saturating_sub(backswing);
        let began = released.saturating_sub(windup);
        let from = |at| Timing {
            at,
            age: Age::ZERO,
            rate,
        };
        let windup_age = |micros| {
            let age = from(GameTime(0)).age_at(GameTime(micros));
            age.unwrap_or(Age::ZERO)
        };
        let throw = || {
            let first_tick = -(-released).div_euclid(base_beats);
            Timing {
                age: windup_age(micros(windup) - step.tick_micros()),
                ..from(GameTime(micros(first_tick.saturating_mul(base_beats))))
            }
        };
        Self {
            began: began.div_euclid(base_beats),
            windup: from(GameTime(micros(began))),
            released_at: step.recovery.then(|| GameTime(micros(released))),
            windup_age: windup_age(micros(windup)),
            throw: step.recovery.then(throw),
            backswing: Span(u32::try_from(micros(backswing)).unwrap_or(u32::MAX)),
        }
    }
}

/// How fast a swing plays for its authored point to fall where the unit's does, falling back
/// to the unit's authoritative attack-speed gain when `AttackAnimationPoint` is absent.
fn attack_rate(rig: &ActorRig, obs: &dotaoss_proto::UnitView, otherwise: Rate) -> Rate {
    let authored = rig.attack_binding.as_ref().and_then(AttackBinding::point);
    authored
        .filter(|point| point.0 > 0 && !obs.attack_point.is_zero())
        .and_then(|point| {
            let own = Span(obs.attack_point.millis().saturating_mul(1_000));
            Rate::fit(point, own)
        })
        .or_else(|| {
            let speed = dotaoss_core::exact_attack_speed(obs);
            let gain = u64::from(dotaoss_core::attack_gain(speed));
            let base = u64::from(dotaoss_core::BEATS_PER_TICK);
            (gain > 0).then(|| Rate::ratio(gain, base)).flatten()
        })
        .unwrap_or(otherwise)
}

/// How long a unit stands around, in microseconds, before it does something else once.
fn fidget_interval(kind: UnitKind, key: &AnimDrawKey) -> i64 {
    let [least, most] = [IDLE_RARE_LEAST_SECS, IDLE_RARE_MOST_SECS];
    let [least, most] = [least, most].map(|seconds| i64::from(seconds) * 1_000_000);
    let mut hasher = blake3::Hasher::new();
    hasher.update(&key.instance.0.to_le_bytes());
    hasher.update(&key.occurrence.0.to_le_bytes());
    let mut drawn = [0; 4];
    hasher.finalize_xof().fill(&mut drawn);
    let interval = least + i64::from(u32::from_le_bytes(drawn)) % (most - least);
    if dotaoss_core::kind_def(kind).structure {
        interval * i64::from(IDLE_RARE_TOWER_SCALE)
    } else {
        interval
    }
}

fn draw_key(entity: EntityId, role: u32, occurrence: u64) -> AnimDrawKey {
    AnimDrawKey {
        match_id: MatchId(0),
        perspective: Perspective(0),
        instance: InstanceId((u64::from(entity.generation()) << 32) | u64::from(entity.index())),
        occurrence: OccurrenceId(occurrence),
        role,
        path: 0,
        ordinal: 0,
    }
}

fn cast_backswing_span(ab: AbilityId) -> Option<Span> {
    let ms = dotaoss_core::ability_def(ab)?.backswing;
    (ms > 0).then(|| Span(ms.saturating_mul(1_000)))
}

/// Deterministic canonical digest of an `Animator`'s sampled layers at `at`.
#[must_use]
pub fn animator_digest(
    model: Link<Model>,
    bone_count: u16,
    animator: &Animator<'_>,
    at: GameTime,
) -> ResidencyKey {
    let mut h = blake3::Hasher::new();
    h.update(b"gemdota2.anim_state.v1");
    h.update(&model.digest());
    h.update(&bone_count.to_le_bytes());
    if let Some(state) = animator.state(at) {
        h.update(&[1]);
        for slot in Slot::all() {
            h.update(&[slot.index() as u8]);
            for layer in state.layers(slot) {
                h.update(&(layer.sequence.index() as u32).to_le_bytes());
                h.update(&layer.cycle.bits().to_le_bytes());
                h.update(&layer.weight.bits().to_le_bytes());
                h.update(&[layer.phase as u8]);
            }
        }
        for val in state.drivers().values() {
            h.update(&val.0.to_le_bytes());
        }
    } else {
        h.update(&[0]);
    }
    ResidencyKey(*h.finalize().as_bytes())
}

#[must_use]
pub fn wearable_anim_digest(
    parent_digest: ResidencyKey,
    wearable_model: Link<Model>,
    merge_digest: ResidencyKey,
) -> ResidencyKey {
    let mut h = blake3::Hasher::new();
    h.update(b"gemdota2.wearable_anim.v1");
    h.update(parent_digest.as_bytes());
    h.update(&wearable_model.digest());
    h.update(merge_digest.as_bytes());
    ResidencyKey(*h.finalize().as_bytes())
}

fn bind_world_matrices(bones: &[gemdota2_assets::model::Bone]) -> Vec<glam::Mat4> {
    let mut world = Vec::with_capacity(bones.len());
    for bone in bones {
        let raw_rot = glam::Quat::from_array(bone.rotation);
        let rot = if raw_rot.is_finite() && raw_rot.length_squared() > 0.0 {
            raw_rot.normalize()
        } else {
            glam::Quat::IDENTITY
        };
        let local = glam::Mat4::from_scale_rotation_translation(
            glam::Vec3::splat(bone.scale),
            rot,
            glam::Vec3::from_array(bone.position),
        );
        let parent = bone
            .parent
            .and_then(|p| world.get(usize::from(p)).copied())
            .unwrap_or(glam::Mat4::IDENTITY);
        world.push(parent * local);
    }
    world
}

fn mat4_to_q16_delta(m: glam::Mat4) -> Option<BoneBindDelta> {
    if !m.is_finite() {
        return None;
    }
    let cols = m.to_cols_array_2d();
    // Skip multiply (exact fast copy) when bind matrices already agree within export noise.
    let mut needs_delta = false;
    for r in 0..3 {
        for (c, col) in cols.iter().enumerate().take(3) {
            let expected = if r == c { 1.0 } else { 0.0 };
            if (col[r] - expected).abs() > 1e-3 {
                needs_delta = true;
            }
        }
        if cols[3][r].abs() > 0.05 {
            needs_delta = true;
        }
    }
    if !needs_delta {
        return None;
    }
    let mut rows = [[0_i32; 4]; 3];
    for (r, row) in rows.iter_mut().enumerate() {
        for (c, col) in cols.iter().enumerate() {
            let scaled = (f64::from(col[r]) * 65536.0).round();
            if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&scaled) {
                return None;
            }
            row[c] = scaled as i32;
        }
    }
    Some(rows)
}

/// Resolved per-bone parent mapping and optional Q16.16 bind-pose compensation deltas.
pub struct ResolvedWearableMerge {
    pub bone_merge: Vec<Option<u16>>,
    pub bind_deltas: Vec<Option<BoneBindDelta>>,
}

/// Resolve per-bone parent mapping and static Q16.16 bind-pose compensation
/// `D = M_parent_bind[p] * M_wearable_inv_bind[a]` for a bone-merged wearable.
/// Unmapped wearable child bones inherit their nearest mapped ancestor `a -> p`,
/// matching Source 2 `BONEMERGE` hierarchy semantics across every hero and wearable.
#[must_use]
pub fn resolve_wearable_bone_merge(
    parent_bones: &[gemdota2_assets::model::Bone],
    wearable_bones: &[gemdota2_assets::model::Bone],
    raw_merge: &[Option<u16>],
) -> ResolvedWearableMerge {
    let count = wearable_bones.len();
    let parent_world = bind_world_matrices(parent_bones);
    let wearable_world = bind_world_matrices(wearable_bones);
    let mut resolved = Vec::with_capacity(count);
    let mut deltas = Vec::with_capacity(count);
    for w in 0..count {
        let mut cursor = Some(w);
        let mut hops = 0usize;
        let mut found = None;
        while let Some(curr) = cursor {
            if hops > count {
                break;
            }
            if let Some(p) = raw_merge
                .get(curr)
                .copied()
                .flatten()
                .filter(|&p| usize::from(p) < parent_world.len())
            {
                found = Some((curr, p));
                break;
            }
            cursor = wearable_bones
                .get(curr)
                .and_then(|b| b.parent)
                .map(usize::from);
            hops += 1;
        }
        if let Some((anchor, p)) = found {
            let w_mat = wearable_world[anchor];
            let delta = if w_mat.is_finite() && w_mat.determinant().abs() > 1e-12 {
                mat4_to_q16_delta(parent_world[usize::from(p)] * w_mat.inverse())
            } else {
                None
            };
            resolved.push(Some(p));
            deltas.push(delta);
        } else {
            resolved.push(None);
            deltas.push(None);
        }
    }
    ResolvedWearableMerge {
        bone_merge: resolved,
        bind_deltas: deltas,
    }
}

#[must_use]
pub fn bone_merge_digest(
    bone_merge: &[Option<u16>],
    bind_deltas: &[Option<BoneBindDelta>],
) -> ResidencyKey {
    let mut h = blake3::Hasher::new();
    h.update(b"gemdota2.bone_merge.v2");
    h.update(&(bone_merge.len() as u64).to_le_bytes());
    for entry in bone_merge {
        let word = entry.map_or(u32::MAX, u32::from);
        h.update(&word.to_le_bytes());
    }
    h.update(&(bind_deltas.len() as u64).to_le_bytes());
    for delta in bind_deltas {
        match delta {
            Some(rows) => {
                h.update(&[1]);
                for row in rows {
                    for &v in row {
                        h.update(&v.to_le_bytes());
                    }
                }
            }
            None => {
                h.update(&[0]);
            }
        }
    }
    ResidencyKey(*h.finalize().as_bytes())
}

fn rate_from_bp(rate_bp: u32) -> Rate {
    if rate_bp == dotaoss_proto::ActivityView::NOMINAL_RATE_BP || rate_bp == 0 {
        Rate::NORMAL
    } else {
        Rate::ratio(u64::from(rate_bp), 10_000).unwrap_or(Rate::NORMAL)
    }
}

/// Whether the player of a unit has a Scepter, which is not told of one on the other side.
fn has_scepter(players: &[PlayerView], unit: &UnitView) -> bool {
    if unit.upgrades.scepter {
        return true;
    }
    let mut players = players.iter();
    let player = players.find(|player| Some(player.slot) == unit.owner);
    player.is_some_and(|player| player.upgrades().is_some_and(|had| had.scepter_blessing))
}

#[derive(Clone, Copy)]
struct CorpseUnitMeta {
    template: UnitTemplateId,
    /// What it will lie in, by day and by night.
    forms: [Option<Link<Appearance>>; 2],
    kind: UnitKind,
    modifiers: ActivityFlags,
}

struct CorpseState {
    epoch: u64,
    template: UnitTemplateId,
    /// What it lies in if it died by day, and if by night.
    forms: [Option<Link<Appearance>>; 2],
    /// Whether it died by night, once it has been seen dead. The next dawn does not turn it back.
    died_by_night: Option<bool>,
    kind: UnitKind,
    instance_key: InstanceKey,
    death_time: GameTime,
    pos: Vec2,
    bracket: [BracketTransform; 2],
    modifiers: ActivityFlags,
    clip_duration_us: i64,
    anim: Option<ActorAnim>,
}

struct StagedActorDraw<'a> {
    rig: &'a ActorRig,
    anim: &'a mut ActorAnim,
    key: InstanceKey,
    bracket: [BracketTransform; 2],
    instance: Instance,
    at: GameTime,
}

fn push_staged_actor_draws(
    actors: &mut Vec<ActorDraw>,
    per_model_counts: &mut BTreeMap<(Link<Model>, u16), usize>,
    actors_capped: &mut u64,
    staged: StagedActorDraw<'_>,
) -> bool {
    let StagedActorDraw {
        rig,
        anim,
        key,
        bracket,
        instance,
        at,
    } = staged;
    let pool_cap = if rig.is_hero {
        HERO_MODEL_POOL_CAPACITY
    } else {
        UNIT_MODEL_POOL_CAPACITY
    };
    let base_count = per_model_counts.entry((rig.model, rig.skin)).or_insert(0);
    if *base_count >= pool_cap {
        *actors_capped = actors_capped.saturating_add(1);
        return false;
    }
    *base_count += 1;

    anim.staged_wearables.clear();
    let base_bones = u16::try_from(rig.bone_count).unwrap_or(u16::MAX);
    let base_digest = animator_digest(rig.model, base_bones, &anim.animator, at);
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
        is_hero: rig.is_hero,
        offscreen: false,
        bracket,
        instance,
        bone_count: base_bones,
        anim_digest: base_digest,
        face: Vec::new(),
    });
    let is_empty_handed = anim.has_thrown();
    for (idx, wearable) in rig.wearables.iter().enumerate() {
        if is_empty_handed && wearable.is_weapon {
            continue;
        }
        let w_count = per_model_counts
            .entry((wearable.model, wearable.skin))
            .or_insert(0);
        if *w_count >= pool_cap {
            *actors_capped = actors_capped.saturating_add(1);
            continue;
        }
        *w_count += 1;
        let part = (idx + 1) as u32;
        anim.staged_wearables.push((part, idx));
        let w_bones = u16::try_from(wearable.bone_merge.len()).unwrap_or(u16::MAX);
        let w_digest = wearable_anim_digest(base_digest, wearable.model, wearable.merge_digest);
        actors.push(ActorDraw {
            draw_key: DrawKey {
                pass: DrawPass::Opaque,
                variant: wearable.skin,
                material_key: ResidencyKey::ZERO,
                mesh_key: ResidencyKey::from_link(wearable.model),
                instance_key: key,
                part,
            },
            model: wearable.model,
            skin: wearable.skin,
            is_hero: rig.is_hero,
            offscreen: false,
            bracket,
            instance,
            bone_count: w_bones,
            anim_digest: w_digest,
            face: Vec::new(),
        });
    }
    true
}

struct PropAnim {
    prop_key: String,
    instance_key: InstanceKey,
    animator: Animator<'static>,
    program_revision: u64,
    started: bool,
}

impl PropAnim {
    fn new(prop_key: String, instance_key: InstanceKey, rig: &ActorRig) -> Self {
        Self {
            prop_key,
            instance_key,
            animator: Animator::new_shared(Arc::clone(&rig.graph)),
            program_revision: 1,
            started: false,
        }
    }

    fn ensure_idle(&mut self, rig: &ActorRig, at: GameTime) {
        if self.started {
            return;
        }
        self.started = true;
        let selection = if let Some(idle) = rig.activities.idle {
            Selection::Activity(idle, &[])
        } else if let Some((seq, _)) = rig.graph.sequences().next() {
            Selection::Named(seq)
        } else {
            return;
        };
        let key = draw_key(
            EntityId::new(self.instance_key.slot, self.instance_key.generation),
            0,
            1,
        );
        let intent = AnimIntent {
            selection,
            phase: Phase::Rest,
            key,
            timing: Timing {
                at,
                age: Age::ZERO,
                rate: Rate::NORMAL,
            },
        };
        if self.animator.start(Slot::Base, intent).is_ok() {
            self.program_revision = self.program_revision.wrapping_add(1);
        }
    }
}

/// CPU actor stage owning shared per-template `ActorRig`s and `EntityId`-keyed GPU `Animator`s.
#[derive(Default)]
pub struct Cast {
    rigs: BTreeMap<Look, ActorRig>,
    prop_rigs: BTreeMap<String, ActorRig>,
    forms: Forms,
    anims: BTreeMap<EntityId, ActorAnim>,
    prop_anims: BTreeMap<InstanceKey, PropAnim>,
    unit_meta: BTreeMap<EntityId, CorpseUnitMeta>,
    corpses: BTreeMap<EntityId, CorpseState>,
    last_observed_epoch: Option<u64>,
    last_observed_time: Option<GameTime>,
    attempted: BTreeSet<Look>,
    attempted_props: BTreeSet<String>,
    lotus_orb_slots: Vec<[f32; 3]>,
    wisdom_shrine_ready: bool,
    last_residency_version: u64,
    rigs_built: u64,
    actors_capped: u64,
    pose_errors: u64,
    pick_errors: u64,
}

impl Cast {
    /// How many rigs have been built so far.
    #[must_use]
    pub fn rigs_built(&self) -> u64 {
        self.rigs_built
    }

    pub fn reset(&mut self) {
        self.rigs.clear();
        self.prop_rigs.clear();
        self.anims.clear();
        self.prop_anims.clear();
        self.unit_meta.clear();
        self.corpses.clear();
        self.last_observed_epoch = None;
        self.last_observed_time = None;
        self.attempted.clear();
        self.attempted_props.clear();
        self.lotus_orb_slots.clear();
        self.wisdom_shrine_ready = false;
        self.last_residency_version = 0;
        self.actors_capped = 0;
        self.pose_errors = 0;
        self.pick_errors = 0;
    }

    /// Cached local `[x, y, z]` offsets of the six `mango1..mango6` Healing Lotus flower slots
    /// extracted from `fountain_of_life_update.vmdl`.
    #[must_use]
    pub fn lotus_orb_slots(&self) -> &[[f32; 3]] {
        &self.lotus_orb_slots
    }

    /// Extract and cache `mango1..mango6` Healing Lotus flower slots from `model` while its vertex
    /// buffers are resident, so subsequent CPU blob release never loses the authored positions.
    pub(crate) fn capture_lotus_orb_slots(&mut self, model: &Model) {
        if !self.lotus_orb_slots.is_empty() {
            return;
        }
        let slots = extract_lotus_orb_slots(model);
        if slots.len() == LOTUS_POOL_ORB_MESH_NAMES.len() {
            self.lotus_orb_slots = slots;
        }
    }

    /// Clear per-match entity pose animators while retaining already-warmed `ActorRig`s
    /// across match transitions so commit frames incur zero rig re-parsing.
    pub fn reset_match_entities(&mut self) {
        self.anims.clear();
        self.prop_anims.clear();
        self.unit_meta.clear();
        self.corpses.clear();
        self.wisdom_shrine_ready = false;
        self.last_observed_epoch = None;
        self.last_observed_time = None;
        self.actors_capped = 0;
        self.pose_errors = 0;
        self.pick_errors = 0;
    }

    /// Forget the rigs of units that `is_needed` does not know, but for those of who is on the stage.
    pub(crate) fn retain_rigs(&mut self, is_needed: impl Fn(UnitTemplateId) -> bool) {
        let fallen = self.corpses.values().filter_map(|c| c.anim.as_ref());
        let staged: BTreeSet<_> = self.anims.values().chain(fallen).map(|a| a.look).collect();
        self.rigs
            .retain(|look, _| is_needed(look.template) || staged.contains(look));
        self.attempted.clear();
    }

    /// Observe one authoritative tick (shared identically by Live and Replay) to track
    /// non-illusion/non-structure unit templates and schedule deterministic `ACT_DOTA_DIE`
    /// corpses strictly from audience-scoped `EventKind::UnitDeathPose`, retiring immediately
    /// on `EventKind::UnitRespawned` or alive reappearance.
    pub fn observe_tick(&mut self, ctx: &TickContext<'_>) {
        let epoch = ctx.epoch();
        let game_time = ctx.game_time();
        let jumped_back =
            game_time.is_some_and(|gt| self.last_observed_time.is_some_and(|prev| gt < prev));
        if self.last_observed_epoch.is_some_and(|prev| prev != epoch) || jumped_back {
            self.unit_meta.clear();
            self.corpses.clear();
        }
        self.last_observed_epoch = Some(epoch);
        if let Some(gt) = game_time {
            self.last_observed_time = Some(gt);
        }

        if let Some(death_time) = game_time {
            for fact in ctx.facts() {
                match fact.event() {
                    EventKind::UnitRespawned { unit, .. } => {
                        self.corpses.remove(unit);
                    }
                    EventKind::Died {
                        unit: dead_id,
                        pose: Some(pose),
                        ..
                    } => {
                        let (at, facing) = (&pose.at, &pose.facing);
                        // Its death has already taken from it what it had alive.
                        let alive = self.unit_meta.remove(dead_id);
                        let forms = alive.map(|meta| meta.forms).unwrap_or_default();
                        let meta = ctx
                            .view()
                            .and_then(|v| v.unit(*dead_id))
                            .filter(|u| !u.is_illusion && !dotaoss_core::kind_def(u.kind).structure)
                            .and_then(|u| {
                                Some(CorpseUnitMeta {
                                    template: u.template?,
                                    forms,
                                    kind: u.kind,
                                    modifiers: u.activity.modifiers,
                                })
                            })
                            .or(alive);
                        let Some(meta) = meta else {
                            continue;
                        };
                        if !self.corpses.contains_key(dead_id)
                            && self.corpses.len() >= MAX_ACTIVE_CORPSES
                            && let Some(oldest_id) = self
                                .corpses
                                .iter()
                                .min_by_key(|(id, c)| (c.death_time, **id))
                                .map(|(&id, _)| id)
                        {
                            self.corpses.remove(&oldest_id);
                        }
                        let xform = BracketTransform {
                            xy: [at.x.raw, at.y.raw],
                            facing: facing.brads,
                        };
                        self.corpses.insert(
                            *dead_id,
                            CorpseState {
                                epoch,
                                template: meta.template,
                                forms: meta.forms,
                                died_by_night: None,
                                kind: meta.kind,
                                instance_key: InstanceKey {
                                    slot: dead_id.index(),
                                    generation: dead_id.generation(),
                                },
                                death_time,
                                pos: *at,
                                bracket: [xform, xform],
                                modifiers: meta.modifiers,
                                clip_duration_us: 0,
                                anim: None,
                            },
                        );
                    }
                    _ => {}
                }
            }
        }

        if let Some(view) = ctx.view() {
            for unit in &view.units {
                if !unit.is_illusion
                    && !dotaoss_core::kind_def(unit.kind).structure
                    && let Some(template) = unit.template
                {
                    if !self.unit_meta.contains_key(&unit.id)
                        && self.unit_meta.len() >= MAX_TRACKED_UNIT_META
                    {
                        self.unit_meta.pop_first();
                    }
                    let known = |id| view.unit(id);
                    let has_scepter = |unit: &UnitView| has_scepter(&view.players, unit);
                    let lies_in = |is_night| {
                        let form = self.forms.of_corpse(unit, known, has_scepter, is_night);
                        form.map(|form| form.appearance)
                    };
                    let forms = [false, true].map(lies_in);
                    self.unit_meta.insert(
                        unit.id,
                        CorpseUnitMeta {
                            template,
                            forms,
                            kind: unit.kind,
                            modifiers: unit.activity.modifiers,
                        },
                    );
                }
                if let Some(gt) = game_time
                    && unit.hp > 0
                    && self
                        .corpses
                        .get(&unit.id)
                        .is_some_and(|c| c.death_time <= gt)
                {
                    self.corpses.remove(&unit.id);
                }
            }
        }
    }

    #[must_use]
    pub fn active_corpse_count(&self) -> usize {
        self.corpses.values().filter(|c| c.anim.is_some()).count()
    }

    /// Where every active corpse fell.
    pub fn corpse_positions(&self) -> impl Iterator<Item = Vec2> {
        self.corpses
            .values()
            .filter(|c| c.anim.is_some())
            .map(|c| c.pos)
    }

    /// What fell where a corpse is.
    pub(crate) fn fallen(&self, id: EntityId) -> Option<Fallen> {
        let corpse = self.corpses.get(&id)?;
        Some(Fallen {
            kind: corpse.kind,
            at: corpse.pos,
        })
    }

    #[must_use]
    pub fn has_corpse(&self, id: EntityId) -> bool {
        self.corpses.get(&id).is_some_and(|c| c.anim.is_some())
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
        self.ordered_rigs().count()
    }

    /// Learn what modifiers turn units into.
    pub(crate) fn learn_forms(&mut self, desc: &MatchDescriptor) {
        if self.forms.is_empty() {
            self.forms = Forms::read(desc);
        }
    }

    #[must_use]
    pub fn forms(&self) -> &Forms {
        &self.forms
    }

    /// The form `unit` is in.
    #[must_use]
    pub fn form_of(&self, unit: &UnitView, frame: &WorldFrame<'_>) -> Option<Form> {
        if self.forms.is_empty() {
            return None;
        }
        let known = |id| frame.unit(id).map(|unit| unit.observation());
        let has_scepter = |unit: &UnitView| has_scepter(frame.players(), unit);
        self.forms.of(unit, known, has_scepter, frame.night())
    }

    /// What `unit` is drawn as: its copied form (e.g. Morphling wearing another hero's body) or
    /// its own alternate form as soon as that can be drawn.
    fn look_of(&self, unit: &UnitView, frame: &WorldFrame<'_>) -> Option<Look> {
        let template = displayed_template_of(unit, frame.players())?;
        let form = (Some(template) == unit.template)
            .then(|| self.form_of(unit, frame).map(|form| form.appearance))
            .flatten();
        let look = Look { template, form };
        if self.rigs.contains_key(&look) {
            return Some(look);
        }
        let plain = Look::plain(template);
        self.rigs.contains_key(&plain).then_some(plain)
    }

    /// What the body of a unit in the world plays.
    pub(crate) fn animator(&self, unit: EntityId) -> Option<&Animator<'static>> {
        let fallen = || self.corpses.get(&unit)?.anim.as_ref();
        let anim = self.anims.get(&unit).or_else(fallen)?;
        Some(&anim.animator)
    }

    #[must_use]
    pub fn pose_count(&self) -> usize {
        self.anims.len()
    }

    /// Compute the exact fixed-point skinning palette on demand for inspection/tests
    /// using the same `PoseSampler` + `gpu::Palette` reference as the GPU compute pass.
    #[cfg(any(test, feature = "snapshot"))]
    #[must_use]
    pub fn pose_palette(&self, id: EntityId) -> Option<Vec<Bone>> {
        let anim = self
            .anims
            .get(&id)
            .or_else(|| self.corpses.get(&id).and_then(|c| c.anim.as_ref()))?;
        let rig = self.rigs.get(&anim.look)?;
        let state = anim.animator.state(anim.last_time)?;
        let mut sampler = PoseSampler::new(&rig.graph);
        sampler.sample(state).ok()?;
        let mut solver = anim_gpu::Palette::new(&rig.graph).ok()?;
        let solved = solver.solve(sampler.local()).ok()?;
        Some(solved.iter().copied().map(Bone).collect())
    }

    /// What the windups on screen have started since the last call, in the order of their units.
    pub fn take_windup_cues(&mut self) -> Vec<WindupCue> {
        self.anims
            .values_mut()
            .flat_map(|anim| anim.cues.drain(..))
            .collect()
    }

    /// The swing a unit on screen is in.
    #[must_use]
    pub fn swing(&self, unit: EntityId) -> Option<SwingState> {
        self.anims.get(&unit)?.swing()
    }

    /// The sequence the body of a unit plays below its gestures.
    #[must_use]
    pub fn sequence(&self, unit: EntityId) -> Option<&str> {
        let anim = self.anims.get(&unit)?;
        let playing = anim.animator.current(Slot::Base)?.sequence;
        let rig = self.rigs.get(&anim.look)?;
        Some(&rig.graph.sequence(playing)?.name)
    }

    /// How fast that sequence goes.
    #[must_use]
    pub fn sequence_rate(&self, unit: EntityId) -> Option<Rate> {
        let anim = self.anims.get(&unit)?;
        Some(anim.animator.current(Slot::Base)?.timing.rate)
    }

    /// How many times the size of its model the body of a unit is drawn.
    #[must_use]
    pub fn drawn_scale(&self, unit: EntityId) -> Option<f32> {
        let anim = self.anims.get(&unit)?;
        Some(self.rigs.get(&anim.look)?.scale)
    }

    /// The form the body of a unit is drawn in.
    #[must_use]
    pub fn drawn_form(&self, unit: EntityId) -> Option<Link<Appearance>> {
        self.anims.get(&unit)?.look.form
    }

    /// The attachment a unit's last swing throws from.
    #[must_use]
    pub fn attack_attachment(&self, unit: EntityId) -> &'static str {
        self.anims
            .get(&unit)
            .map_or(ATTACK_ATTACHMENT, |anim| anim.attack_attachment)
    }

    /// What a unit is drawn as, and what that has about it.
    pub(crate) fn worn_by(&self, unit: EntityId) -> Option<(Look, &[WornSystem])> {
        let look = self.anims.get(&unit)?.look;
        Some((look, &self.rigs.get(&look)?.worn))
    }

    /// Every particle system the windups of the resident rigs may start, or their bodies have about
    /// them.
    pub fn attached_particles<'a>(
        &'a self,
        combat_meta: &'a BTreeMap<String, UnitCombatMeta>,
    ) -> impl Iterator<Item = &'a str> {
        let unit_attached = self.rigs.iter().flat_map(|(look, rig)| {
            let meta = combat_meta_of(look.template, combat_meta);
            let classed = meta.map_or(&[][..], |meta| &meta.windup_particles);
            let worn = rig.worn.iter().map(|worn| &worn.system);
            let own = rig.attack_particles.iter();
            own.chain(classed).chain(worn).map(String::as_str)
        });
        let prop_attached = self
            .prop_rigs
            .values()
            .flat_map(|rig| rig.worn.iter().map(|worn| worn.system.as_str()));
        let shrine_ready = self
            .wisdom_shrine_ready
            .then_some(RUNE_WISDOM_PARTICLE)
            .into_iter();
        unit_attached.chain(prop_attached).chain(shrine_ready)
    }

    /// Iterate all currently staged live and dying actors (plus animated world props: runes,
    /// dropped items, and Lotus Pool orbs) with their `Animator<'static>` and staged wearable
    /// merge bindings for `Renderer::set_animation_with_wearables`.
    pub fn animated_actors(&self) -> impl Iterator<Item = LiveAnimatedActor<'_>> {
        let units_and_corpses = self
            .anims
            .values()
            .chain(self.corpses.values().filter_map(|c| c.anim.as_ref()))
            .filter_map(|anim| {
                let rig = self.rigs.get(&anim.look)?;
                Some(LiveAnimatedActor {
                    instance_key: anim.instance_key,
                    program_revision: anim.program_revision,
                    animator: &anim.animator,
                    rig,
                    staged_wearables: &anim.staged_wearables,
                })
            });
        let props = self.prop_anims.values().filter_map(|anim| {
            let rig = self.prop_rigs.get(&anim.prop_key)?;
            Some(LiveAnimatedActor {
                instance_key: anim.instance_key,
                program_revision: anim.program_revision,
                animator: &anim.animator,
                rig,
                staged_wearables: &[],
            })
        });
        units_and_corpses.chain(props)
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
        let look = self.look_of(hero.observation(), frame)?;
        let rig = self.rigs.get(&look)?;
        Some(PortraitActor {
            actor_key: hero.key(),
            model_key: ResidencyKey::from_link(rig.model),
            bracket: hero.bracket(),
            z_q16: hero.elevation(terrain).raw,
            scale: rig.scale,
            spec: rig.portrait,
        })
    }

    /// Iterate resident rigs in canonical, history-independent heroes-first order
    /// for deterministic GPU model staging.
    pub fn ordered_rigs(&self) -> impl Iterator<Item = (UnitTemplateId, &ActorRig)> {
        let plain = || self.rigs.iter().filter(|(look, _)| look.form.is_none());
        plain()
            .filter(|(_, rig)| rig.is_hero)
            .chain(plain().filter(|(_, rig)| !rig.is_hero))
            .map(|(look, rig)| (look.template, rig))
    }

    /// The same, and after them those of what units turn into for a while plus world prop rigs
    /// (runes, dropped loot, and Lotus Pool props).
    pub fn every_rig(&self) -> impl Iterator<Item = (Option<UnitTemplateId>, &ActorRig)> {
        let plain = self.ordered_rigs().map(|(tpl, rig)| (Some(tpl), rig));
        let forms = self
            .rigs
            .iter()
            .filter(|(look, _)| look.form.is_some())
            .map(|(look, rig)| (Some(look.template), rig));
        let props = self.prop_rigs.values().map(|rig| (None, rig));
        plain.chain(forms).chain(props)
    }

    /// Look up a hydrated world-prop rig by its canonical `BootDescriptor::appearances` name.
    #[must_use]
    pub fn prop_rig(&self, name: &str) -> Option<&ActorRig> {
        self.prop_rigs.get(name)
    }

    /// Canonical `BootDescriptor::appearances` key for a ground rune of `kind`.
    #[must_use]
    pub fn rune_prop_key(kind: RuneKind) -> &'static str {
        match kind {
            RuneKind::Water => "world_rune/water",
            RuneKind::Bounty => "world_rune/bounty",
            RuneKind::Haste => "world_rune/haste",
            RuneKind::AmplifyDamage => "world_rune/doubledamage",
            RuneKind::Arcane => "world_rune/arcane",
            RuneKind::Regeneration => "world_rune/regeneration",
            RuneKind::Illusion => "world_rune/illusion",
            RuneKind::Invisibility => "world_rune/invisibility",
            RuneKind::Shield => "world_rune/shield",
        }
    }

    /// Stock Dota 2 ambient `.vpcf` path for a ground rune of `kind`.
    #[must_use]
    pub fn rune_particle(kind: RuneKind) -> &'static str {
        match kind {
            RuneKind::Water => RUNE_WATER_PARTICLE,
            RuneKind::Bounty => RUNE_BOUNTY_PARTICLE,
            RuneKind::Haste => RUNE_HASTE_PARTICLE,
            RuneKind::AmplifyDamage => RUNE_DOUBLE_DAMAGE_PARTICLE,
            RuneKind::Arcane => RUNE_ARCANE_PARTICLE,
            RuneKind::Regeneration => RUNE_REGENERATION_PARTICLE,
            RuneKind::Illusion => RUNE_ILLUSION_PARTICLE,
            RuneKind::Invisibility => RUNE_INVISIBILITY_PARTICLE,
            RuneKind::Shield => RUNE_SHIELD_PARTICLE,
        }
    }

    pub(crate) fn resolve_loot_prop_key(
        item: ItemId,
        has: impl Fn(&str) -> bool,
    ) -> Option<String> {
        if let Some(def) = dotaoss_core::item_def(item) {
            let exact = format!("{WORLD_LOOT_APPEARANCE_PREFIX}{}", def.key);
            if has(&exact) {
                return Some(exact);
            }
            if def.key.starts_with("item_recipe_") && has(WORLD_LOOT_RECIPE_APPEARANCE) {
                return Some(WORLD_LOOT_RECIPE_APPEARANCE.to_owned());
            }
        }
        if dotaoss_core::is_neutral_item(item) && has(WORLD_LOOT_NEUTRAL_APPEARANCE) {
            return Some(WORLD_LOOT_NEUTRAL_APPEARANCE.to_owned());
        }
        has(WORLD_LOOT_DEFAULT_APPEARANCE).then(|| WORLD_LOOT_DEFAULT_APPEARANCE.to_owned())
    }

    /// Resolve the hydrated world-prop appearance key for a dropped item on the ground.
    #[must_use]
    pub fn loot_prop_key(&self, item: ItemId) -> Option<String> {
        Self::resolve_loot_prop_key(item, |name| self.prop_rigs.contains_key(name))
    }

    /// Resolve the ambient `.vpcf` particle path for a dropped item from its cooked `WornEffect`
    /// (falling back to `DROPPED_ITEM_PARTICLE`).
    #[must_use]
    pub fn loot_particle(&self, item: ItemId) -> String {
        if let Some(key) = self.loot_prop_key(item)
            && let Some(rig) = self.prop_rigs.get(&key)
            && let Some(worn) = rig.worn.first()
        {
            return worn
                .system
                .strip_suffix("_c")
                .unwrap_or(&worn.system)
                .to_owned();
        }
        DROPPED_ITEM_PARTICLE.to_owned()
    }

    /// Build world-prop rigs strictly on demand for runes, dropped loot, Lotus Pool orbs/basins,
    /// and ready Wisdom Shrines actually present in `frame`, avoiding upfront GPU residency bloat.
    fn sync_prop_rigs(
        &mut self,
        hydrated: &mut Hydrated,
        app: &ClientApp<Session>,
        frame: &WorldFrame<'_>,
    ) -> bool {
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return false;
        };
        let mut needed: BTreeSet<String> = BTreeSet::new();
        for rune in frame.runes() {
            needed.insert(Self::rune_prop_key(rune.kind).to_owned());
        }
        for drop in frame.loot() {
            if let Some(key) = Self::resolve_loot_prop_key(drop.item, |name| {
                app.appearance_key_by_name(name).is_some()
            }) {
                needed.insert(key);
            }
        }
        for pool in frame.pools() {
            if pool.lotuses > 0 {
                needed.insert(WORLD_LOTUS_ORB_APPEARANCE.to_owned());
                needed.insert(WORLD_LOTUS_POOL_APPEARANCE.to_owned());
            } else if frame.map_id() != dotaoss_core::DOTA_ID
                && frame.units().all(|u| {
                    u.observation().id != pool.id || u.observation().kind != UnitKind::LotusPool
                })
            {
                needed.insert(WORLD_LOTUS_POOL_APPEARANCE.to_owned());
            }
        }
        let ready_shrine = frame.units().any(|u| {
            let obs = u.observation();
            obs.kind == UnitKind::Shrine && obs.objective_ready.is_some_and(|r| r.radiant || r.dire)
        });
        let mut added = ready_shrine && !self.wisdom_shrine_ready;
        self.wisdom_shrine_ready = ready_shrine;
        for name in needed {
            if self.attempted_props.contains(&name) {
                continue;
            }
            let chosen_key = app.appearance_key_by_name(&name);
            if self
                .prop_rigs
                .get(&name)
                .is_some_and(|existing| existing.appearance_key == chosen_key)
            {
                continue;
            }
            let Some(AssetState::Ready(appearance)) = chosen_key.map(|k| assets.get(k)) else {
                continue;
            };
            let Some(model_key) = pack.key(appearance.base.model) else {
                self.attempted_props.insert(name);
                continue;
            };
            if !matches!(assets.get(model_key), AssetState::Ready(_)) {
                continue;
            }
            self.attempted_props.insert(name.clone());
            let Some(mut rig) = build_prop_rig(hydrated, pack, assets, appearance, chosen_key)
            else {
                continue;
            };
            if name == WORLD_LOTUS_POOL_APPEARANCE {
                if !rig.lotus_orb_slots.is_empty() {
                    if self.lotus_orb_slots.is_empty() {
                        self.lotus_orb_slots = rig.lotus_orb_slots.clone();
                    }
                } else if !self.lotus_orb_slots.is_empty() {
                    rig.lotus_orb_slots = self.lotus_orb_slots.clone();
                } else {
                    tracing::warn!(
                        "Lotus Pool model is missing authored mango1..mango6 flower slots; lotus orbs will not be placed"
                    );
                }
            }
            self.rigs_built += 1;
            self.prop_rigs.insert(name, rig);
            added = true;
        }
        added
    }

    fn try_build_and_insert_rig(
        &mut self,
        hydrated: &mut Hydrated,
        pack: &Pack,
        assets: &Assets,
        look: Look,
        art: Art<'_>,
    ) -> bool {
        self.attempted.insert(look);
        let Some(rig) = build_single_rig(
            hydrated,
            RigBuildContext {
                pack,
                assets,
                template: look.template,
                art,
            },
        ) else {
            return false;
        };
        self.rigs_built += 1;
        if self.rigs.insert(look, rig).is_some() {
            self.anims.retain(|_, anim| anim.look != look);
            for corpse in self.corpses.values_mut() {
                if corpse.anim.as_ref().is_some_and(|anim| anim.look == look) {
                    corpse.anim = None;
                }
            }
        }
        true
    }

    fn rig_needs_build(&self, look: Look, chosen_key: Option<AssetKey<Appearance>>) -> bool {
        !self.attempted.contains(&look)
            && self
                .rigs
                .get(&look)
                .is_none_or(|existing| existing.appearance_key != chosen_key)
    }

    /// Build the rig of `form` for a unit that otherwise has the looks of `template`, if there is
    /// none yet and everything for it is here.
    fn build_form(
        &mut self,
        hydrated: &mut Hydrated,
        app: &ClientApp<Session>,
        template: UnitTemplateId,
        form: Form,
    ) -> bool {
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return false;
        };
        let look = Look {
            template,
            form: Some(form.appearance),
        };
        let key = pack.key(form.appearance);
        if key.is_none() || !self.rig_needs_build(look, key) {
            return false;
        }
        let own = template
            .key()
            .and_then(|name| app.appearance_by_name(name))
            .map_or(Scale::ONE, |own| own.scale);
        let Some(AssetState::Ready(appearance)) = key.map(|key| assets.get(key)) else {
            return false;
        };
        let art = Art {
            appearance,
            key,
            scale: times(own, form.scale),
            lift: form.lift,
        };
        self.try_build_and_insert_rig(hydrated, pack, assets, look, art)
    }

    /// Build the rigs of the forms that units are in, and of those they may yet take, for them to be
    /// there at once when they do.
    fn sync_forms(
        &mut self,
        hydrated: &mut Hydrated,
        app: &ClientApp<Session>,
        frame: &WorldFrame<'_>,
    ) -> bool {
        let mut added = false;
        for unit in frame.units() {
            let unit = unit.observation();
            if let (Some(template), Some(form)) = (unit.template, self.form_of(unit, frame)) {
                added |= self.build_form(hydrated, app, template, form);
            }
        }
        let mut heroes = frame.units().map(|unit| unit.observation());
        let hero = heroes.find(|unit| unit.hero.is_some() && unit.template.is_some());
        let Some(template) = hero.and_then(|hero| hero.template) else {
            return added;
        };
        self.build_forms(hydrated, app, template, usize::MAX) > 0 || added
    }

    /// Build the rigs of up to `most` of the forms that no unit is in yet and whose looks are here,
    /// as a hero with the looks of `template` would take them. Returns how many.
    fn build_forms(
        &mut self,
        hydrated: &mut Hydrated,
        app: &ClientApp<Session>,
        template: UnitTemplateId,
        most: usize,
    ) -> usize {
        let known: BTreeSet<_> = self.rigs.keys().filter_map(|look| look.form).collect();
        let forms = self.forms.all();
        let unknown: Vec<_> = forms
            .filter(|form| !known.contains(&form.appearance))
            .collect();
        let built = unknown
            .into_iter()
            .filter(|form| self.build_form(hydrated, app, template, *form));
        built.take(most).count()
    }

    /// Ensure CPU `ActorRig`s exist for all currently visible unit templates and active corpses
    /// whose pack models and sequence graphs are resident. Returns `true` if any new rig was built.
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
            self.attempted.clear();
            self.attempted_props.clear();
            self.last_residency_version = version;
        }
        let mut added = self.sync_prop_rigs(hydrated, app, frame);
        // Stage hero templates first so heroes (and wearables) always come before creeps/structures.
        for heroes_only in [true, false] {
            for unit in frame.units() {
                if unit.observation().hero.is_some() != heroes_only {
                    continue;
                }
                let Some(template) = displayed_template_of(unit.observation(), frame.players())
                else {
                    continue;
                };
                let chosen_key = template
                    .key()
                    .and_then(|key| app.appearance_key_by_name(key));
                let look = Look::plain(template);
                if !self.rig_needs_build(look, chosen_key) {
                    continue;
                }
                let Some(appearance) = template
                    .key()
                    .and_then(|key| app.appearance_by_name(key))
                    .or_else(|| app.appearance(&unit).ok().map(|art| art.appearance))
                else {
                    continue;
                };
                let art = Art::plain(appearance, chosen_key);
                added |= self.try_build_and_insert_rig(hydrated, pack, assets, look, art);
            }
        }
        // Also ensure rigs exist for recently deceased corpses (e.g. after replay seek past death).
        let corpse_templates: Vec<UnitTemplateId> =
            self.corpses.values().map(|c| c.template).collect();
        for template in corpse_templates {
            let chosen_key = template
                .key()
                .and_then(|key| app.appearance_key_by_name(key));
            let look = Look::plain(template);
            if !self.rig_needs_build(look, chosen_key) {
                continue;
            }
            let Some(appearance) = template.key().and_then(|key| app.appearance_by_name(key))
            else {
                continue;
            };
            let art = Art::plain(appearance, chosen_key);
            added |= self.try_build_and_insert_rig(hydrated, pack, assets, look, art);
        }
        self.sync_forms(hydrated, app, frame) | added
    }

    /// Incrementally pre-warm CPU `ActorRig`s for `planned_templates` during a transition
    /// (at most `max_builds` per frame step). Returns `(any_rig_added, all_planned_done)`.
    pub fn prewarm_planned_rigs(
        &mut self,
        hydrated: &mut Hydrated,
        app: &ClientApp<Session>,
        planned_templates: &BTreeSet<String>,
        max_builds: usize,
    ) -> (bool, bool) {
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return (false, true);
        };
        let version = app.residency_version();
        if version != self.last_residency_version {
            self.attempted.clear();
            self.attempted_props.clear();
            self.last_residency_version = version;
        }
        let mut added = false;
        let mut built = 0usize;
        let mut all_done = true;
        for name in planned_templates {
            let Some(template) = UnitTemplateId::of_key(name) else {
                continue;
            };
            let chosen_key = app.appearance_key_by_name(name);
            let look = Look::plain(template);
            if !self.rig_needs_build(look, chosen_key) {
                continue;
            }
            let Some(appearance) = app.appearance_by_name(name) else {
                // Appearance not resident yet; wait for shard or skip if missing from descriptor.
                if chosen_key.is_some() {
                    all_done = false;
                }
                continue;
            };
            if built >= max_builds {
                all_done = false;
                break;
            }
            built += 1;
            let art = Art::plain(appearance, chosen_key);
            added |= self.try_build_and_insert_rig(hydrated, pack, assets, look, art);
        }
        let mut heroes = planned_templates.iter().filter(|name| {
            let looks = app.appearance_by_name(name);
            looks.is_some_and(|looks| looks.hero.is_some())
        });
        let hero = heroes.find_map(|name| UnitTemplateId::of_key(name));
        if let Some(hero) = hero.filter(|_| all_done) {
            let left = max_builds.saturating_sub(built);
            let forms = self.build_forms(hydrated, app, hero, left);
            added |= forms > 0;
            all_done = forms < left;
        }
        (added, all_done)
    }

    /// Update persistent `Animator`s for every visible rigged unit and retained dying corpse,
    /// emitting canonical `ActorDraw`s sorted strictly by `DrawKey` and deterministically capping
    /// instances per `(model, skin)` to its pool capacity.
    /// Every authored marker passed on the way is `reached` once.
    pub fn stage_actors(
        &mut self,
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
        combat_meta: &BTreeMap<String, UnitCombatMeta>,
        reached: &mut dyn FnMut(ReachedMarker<'_>),
    ) -> Vec<ActorDraw> {
        let mut active_entities = BTreeSet::new();
        let mut actors = Vec::new();
        let mut per_model_counts: BTreeMap<(Link<Model>, u16), usize> = BTreeMap::new();
        let mut units: Vec<_> = frame.units().collect();
        units.sort_by_key(UnitSample::key);
        let at = frame.game_time();
        let epoch = frame.header().epoch;

        for unit in units {
            let obs = unit.observation();
            // Clear any corpse entry immediately if its EntityId reappeared alive
            // (respawn, Aegis, Reincarnation, or Demo Hero reset).
            if self
                .corpses
                .get(&obs.id)
                .is_some_and(|c| c.death_time <= at)
            {
                self.corpses.remove(&obs.id);
            }
            let Some(look) = self.look_of(obs, frame) else {
                continue;
            };
            let Some(rig) = self.rigs.get(&look) else {
                continue;
            };
            active_entities.insert(obs.id);
            let key = unit.key();
            let anim = self
                .anims
                .entry(obs.id)
                .or_insert_with(|| ActorAnim::new(look, key, rig));
            if anim.look != look {
                *anim = ActorAnim::new(look, key, rig);
            }
            let meta = combat_meta_of(look.template, combat_meta);
            let recent_cast = frame.recent_cast(obs.id);
            anim.drive(
                (rig, meta),
                &unit,
                frame,
                recent_cast,
                &mut self.pose_errors,
                reached,
            );
            if !has_body(obs) {
                continue;
            }

            let [from_z, to_z] = unit.elevation_bracket(terrain);
            let lift_q16 = rig.lift_q16();
            let mut from = DrawTransform::IDENTITY;
            from.origin[2] = from_z.raw.saturating_add(lift_q16);
            from.scale = rig.scale;
            let mut to = DrawTransform::IDENTITY;
            to.origin[2] = to_z.raw.saturating_add(lift_q16);
            to.scale = rig.scale;
            let [red, green, blue] = unit.placed().map_or([1.0; 3], |placed| {
                placed
                    .colour
                    .map(|part| srgb_to_linear(f32::from(part) / 255.0))
            });
            let instance = Instance {
                from,
                to,
                radius: 256,
                tint: [red, green, blue, 1.0],
                cut: None,
            };
            let _ = push_staged_actor_draws(
                &mut actors,
                &mut per_model_counts,
                &mut self.actors_capped,
                StagedActorDraw {
                    rig,
                    anim,
                    key,
                    bracket: unit.bracket(),
                    instance,
                    at,
                },
            );
        }

        // Prune corpses from a previous epoch (e.g. replay seek / reset) and drive active corpses
        // deterministically via `ACT_DOTA_DIE` -> `dota_unit_sink_delay` hold -> `dota_unit_sink_speed`
        // opaque terrain sink until the scaled mesh height is submerged beneath ground.
        use gemdota2_assets::constants::{UNIT_SINK_DELAY_SECS, UNIT_SINK_SPEED};
        let sink_delay_us = libm::roundf(UNIT_SINK_DELAY_SECS * 1_000_000.0) as i64;
        self.corpses.retain(|_, corpse| corpse.epoch == epoch);
        let mut retired_corpses = Vec::new();
        let rigs = &self.rigs;
        let is_night = frame.night();
        let pose_errors = &mut self.pose_errors;
        let actors_capped = &mut self.actors_capped;
        for (&entity_id, corpse) in &mut self.corpses {
            if active_entities.contains(&entity_id) {
                continue;
            }
            if at < corpse.death_time {
                corpse.anim = None;
                continue;
            }
            let plain = Look::plain(corpse.template);
            let by_night = *corpse.died_by_night.get_or_insert(is_night);
            let form = corpse.forms[usize::from(by_night)];
            let formed = Look { form, ..plain };
            let look = if rigs.contains_key(&formed) {
                formed
            } else {
                plain
            };
            let Some(rig) = rigs.get(&look) else {
                continue;
            };
            if corpse.anim.as_ref().is_some_and(|anim| anim.look != look) {
                corpse.anim = None;
            }
            let Some(die_act) = rig.activities.die else {
                retired_corpses.push(entity_id);
                continue;
            };
            if corpse.anim.is_none() {
                let mut anim = ActorAnim::new(look, corpse.instance_key, rig);
                let mods = rig.activities.collect_modifiers(corpse.modifiers);
                anim.force_base(
                    entity_id,
                    (BaseMode::Dead, Some(die_act), Phase::Death),
                    &mods,
                    corpse.death_time,
                    pose_errors,
                );
                if anim.base_mode != BaseMode::Dead {
                    retired_corpses.push(entity_id);
                    continue;
                }
                let clip_us = anim
                    .animator
                    .current(Slot::Base)
                    .and_then(|seg| rig.graph.duration(seg.sequence, anim.animator.drivers()))
                    .map_or(0, |span| i64::from(span.0));
                corpse.clip_duration_us = clip_us;
                corpse.anim = Some(anim);
            }
            let elapsed_us = at.0.saturating_sub(corpse.death_time.0);
            let hold_end_us = corpse.clip_duration_us.saturating_add(sink_delay_us);
            let sink_depth_units = rig.bounds_height.max(1.0);
            let sink_duration_us =
                libm::roundf((sink_depth_units / UNIT_SINK_SPEED) * 1_000_000.0) as i64;
            let total_us = hold_end_us.saturating_add(sink_duration_us);
            if elapsed_us >= total_us {
                retired_corpses.push(entity_id);
                continue;
            }
            let Some(anim) = corpse.anim.as_mut() else {
                continue;
            };
            anim.drain_markers(entity_id, at, rig, reached);
            anim.last_time = at;

            let sink_units = if elapsed_us > hold_end_us {
                (((elapsed_us - hold_end_us) as f32 * 1e-6) * UNIT_SINK_SPEED).min(sink_depth_units)
            } else {
                0.0
            };
            let sink_q16 = libm::roundf(sink_units * 65536.0) as i32;
            let z: Fixed = terrain.height_at(corpse.pos);
            let mut transform = DrawTransform::IDENTITY;
            transform.origin[2] = z
                .raw
                .saturating_sub(sink_q16)
                .saturating_add(rig.lift_q16());
            transform.scale = rig.scale;
            let instance = Instance {
                from: transform,
                to: transform,
                radius: 256,
                tint: [1.0; 4],
                cut: None,
            };
            let _ = push_staged_actor_draws(
                &mut actors,
                &mut per_model_counts,
                actors_capped,
                StagedActorDraw {
                    rig,
                    anim,
                    key: corpse.instance_key,
                    bracket: corpse.bracket,
                    instance,
                    at,
                },
            );
        }
        for id in retired_corpses {
            self.corpses.remove(&id);
        }

        self.anims.retain(|id, _| active_entities.contains(id));

        // Stage 3D world props: visible runes, dropped ground items, and Lotus Pool orbs.
        let loot_keys: Vec<Option<String>> = frame
            .loot()
            .iter()
            .map(|loot| self.loot_prop_key(loot.item))
            .collect();
        let mut active_props: BTreeSet<InstanceKey> = BTreeSet::new();
        let prop_rigs = &self.prop_rigs;
        let prop_anims = &mut self.prop_anims;
        let actors_capped = &mut self.actors_capped;
        let mut stage_prop = |prop_key: &str,
                              instance_key: InstanceKey,
                              pos: Vec2,
                              z_raw: i32,
                              facing_brads: u16,
                              scale_mul: f32| {
            let Some(rig) = prop_rigs.get(prop_key) else {
                return;
            };
            let base_count = per_model_counts.entry((rig.model, rig.skin)).or_insert(0);
            if *base_count >= UNIT_MODEL_POOL_CAPACITY {
                *actors_capped = actors_capped.saturating_add(1);
                return;
            }
            *base_count += 1;
            active_props.insert(instance_key);
            let anim = prop_anims
                .entry(instance_key)
                .or_insert_with(|| PropAnim::new(prop_key.to_owned(), instance_key, rig));
            if anim.prop_key != prop_key {
                *anim = PropAnim::new(prop_key.to_owned(), instance_key, rig);
            }
            anim.ensure_idle(rig, at);
            let bt = BracketTransform {
                xy: [pos.x.raw, pos.y.raw],
                facing: facing_brads,
            };
            let mut transform = DrawTransform::IDENTITY;
            transform.origin[2] = z_raw;
            transform.scale = rig.scale * scale_mul;
            let base_bones = u16::try_from(rig.bone_count).unwrap_or(u16::MAX);
            let base_digest = animator_digest(rig.model, base_bones, &anim.animator, at);
            actors.push(ActorDraw {
                draw_key: DrawKey {
                    pass: DrawPass::Opaque,
                    variant: rig.skin,
                    material_key: ResidencyKey::ZERO,
                    mesh_key: ResidencyKey::from_link(rig.model),
                    instance_key,
                    part: 0,
                },
                model: rig.model,
                skin: rig.skin,
                is_hero: false,
                offscreen: false,
                bracket: [bt, bt],
                instance: Instance {
                    from: transform,
                    to: transform,
                    radius: 128,
                    tint: [1.0; 4],
                    cut: None,
                },
                bone_count: base_bones,
                anim_digest: base_digest,
                face: Vec::new(),
            });
        };

        for rune in frame.runes() {
            let key = InstanceKey {
                slot: rune.id.index(),
                generation: rune.id.generation(),
            };
            let z = terrain.height_at(rune.pos).raw;
            stage_prop(Self::rune_prop_key(rune.kind), key, rune.pos, z, 0, 1.0);
        }

        for (loot, prop_key) in frame.loot().iter().zip(&loot_keys) {
            let Some(prop_key) = prop_key.as_deref() else {
                continue;
            };
            let key = InstanceKey {
                slot: loot.id.index(),
                generation: loot.id.generation(),
            };
            let z = terrain.height_at(loot.pos).raw;
            stage_prop(prop_key, key, loot.pos, z, 0, 1.0);
        }

        let pool_slots: Vec<[f32; 3]> = if !self.lotus_orb_slots.is_empty() {
            self.lotus_orb_slots.clone()
        } else {
            self.prop_rigs
                .get(WORLD_LOTUS_POOL_APPEARANCE)
                .map(|rig| rig.lotus_orb_slots.clone())
                .unwrap_or_default()
        };
        let map_draws_lotus_pools = frame.map_id() == dotaoss_core::DOTA_ID;
        for pool in frame.pools() {
            let Some(pool_unit) = frame.unit(pool.id) else {
                continue;
            };
            let pool_tf = pool_unit.transform();
            let pool_pos = Vec2 {
                x: Fixed { raw: pool_tf.xy[0] },
                y: Fixed { raw: pool_tf.xy[1] },
            };
            let pool_z = pool_unit.elevation(terrain).raw;
            if !map_draws_lotus_pools && !active_entities.contains(&pool.id) {
                let pool_key = InstanceKey {
                    slot: pool.id.index(),
                    generation: LOTUS_ORB_INSTANCE_TAG
                        | (pool.id.generation() & LOTUS_ORB_GENERATION_MASK),
                };
                stage_prop(
                    WORLD_LOTUS_POOL_APPEARANCE,
                    pool_key,
                    pool_pos,
                    pool_z,
                    pool_tf.facing,
                    1.0,
                );
            }
            if pool_slots.is_empty() {
                continue;
            }
            let pool_yaw = (pool_tf.facing as f32) * (core::f32::consts::TAU / 65536.0);
            let (sin_y, cos_y) = (libm::sinf(pool_yaw), libm::cosf(pool_yaw));
            let count = usize::from(pool.lotuses);
            for idx in 0..count {
                let slot = pool_slots[idx % pool_slots.len()];
                let dx = slot[0] * cos_y - slot[1] * sin_y;
                let dy = slot[0] * sin_y + slot[1] * cos_y;
                let orb_pos = Vec2 {
                    x: Fixed {
                        raw: pool_pos
                            .x
                            .raw
                            .saturating_add(libm::roundf(dx * 65536.0) as i32),
                    },
                    y: Fixed {
                        raw: pool_pos
                            .y
                            .raw
                            .saturating_add(libm::roundf(dy * 65536.0) as i32),
                    },
                };
                let orb_z = pool_z.saturating_add(libm::roundf(slot[2] * 65536.0) as i32);
                let orb_key = InstanceKey {
                    slot: pool.id.index(),
                    generation: LOTUS_ORB_INSTANCE_TAG
                        | (((idx as u32) + 1) << 24)
                        | (pool.id.generation() & LOTUS_ORB_GENERATION_MASK),
                };
                let facing = ((libm::atan2f(dy, dx).rem_euclid(core::f32::consts::TAU))
                    * (65536.0 / core::f32::consts::TAU)) as u16;
                stage_prop(
                    WORLD_LOTUS_ORB_APPEARANCE,
                    orb_key,
                    orb_pos,
                    orb_z,
                    facing,
                    1.0,
                );
            }
        }
        self.prop_anims.retain(|key, _| active_props.contains(key));

        actors.sort_by_key(|a| a.draw_key);
        actors
    }

    /// Feed posed pick meshes (and bounding-box fallbacks for towers, buildings, wards, and
    /// unhydrated rigs) for all visible alive units into `picker` without mutating animation state.
    pub fn consider_posed_units(
        &mut self,
        picker: &mut Picker<'_, '_>,
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
        combat_meta: &BTreeMap<String, UnitCombatMeta>,
    ) {
        let units: Vec<_> = frame.units().collect();
        let looks = units
            .iter()
            .map(|unit| self.look_of(unit.observation(), frame));
        let looks: Vec<_> = looks.collect();
        let rigs = &mut self.rigs;
        let anims = &self.anims;
        let pose_errors = &mut self.pose_errors;
        let pick_errors = &mut self.pick_errors;
        let at = frame.game_time();
        for (unit, look) in units.iter().zip(looks) {
            let obs = unit.observation();
            if obs.hp <= 0 || !has_body(obs) {
                continue;
            }
            let z = unit.elevation(terrain);
            let mut picked_with_mesh = false;
            if let Some(look) = look
                && let Some(rig) = rigs.get_mut(&look)
            {
                let lift_q16 = rig.lift_q16();
                if let Some(mesh) = &mut rig.pick_mesh {
                    let mut sampler = PoseSampler::new(&rig.graph);
                    if let Some(anim) = anims.get(&obs.id)
                        && anim.look == look
                        && let Some(state) = anim.animator.state(at)
                        && sampler.sample(state).is_err()
                    {
                        *pose_errors = pose_errors.saturating_add(1);
                    }
                    let mesh_z = Fixed {
                        raw: z.raw.saturating_add(lift_q16),
                    };
                    let pick_result = if Some(look.template) == obs.template {
                        picker.consider(obs.id, mesh, sampler.local(), mesh_z)
                    } else {
                        picker.consider_form(obs.id, mesh, sampler.local(), mesh_z)
                    };
                    if pick_result.is_err() {
                        *pick_errors = pick_errors.saturating_add(1);
                    } else {
                        picked_with_mesh = true;
                    }
                }
            }
            if !picked_with_mesh {
                let meta = displayed_template_of(obs, frame.players())
                    .and_then(|t| t.key())
                    .and_then(|k| combat_meta.get(k));
                let radius_i32 = meta
                    .and_then(|m| m.bounds_radius)
                    .map(i32::from)
                    .unwrap_or(0);
                let radius = obs
                    .bound
                    .max(obs.collision)
                    .max(Fixed::from_int(radius_i32))
                    .max(Fixed::from_int(1));
                let cooked_h = meta
                    .and_then(|m| m.bounds_height.or(m.health_bar_offset))
                    .map(i32::from)
                    .unwrap_or_else(|| (radius.raw >> 16).saturating_mul(2).max(1));
                picker.consider_bounds(obs.id, z, radius, Fixed::from_int(cooked_h));
            }
        }
        for rune in frame.runes() {
            picker.consider_pickup(
                rune.id,
                PickupKind::Rune,
                rune.pos,
                terrain.height_at(rune.pos),
                Fixed::from_int(RUNE_PICK_RADIUS),
                Fixed::from_int(RUNE_PICK_HEIGHT),
            );
        }
        for loot in frame.loot() {
            picker.consider_pickup(
                loot.id,
                PickupKind::Loot,
                loot.pos,
                terrain.height_at(loot.pos),
                Fixed::from_int(LOOT_PICK_RADIUS),
                Fixed::from_int(LOOT_PICK_HEIGHT),
            );
        }
    }
}

/// Where an attachment of a posed model is in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttachmentPose {
    pub position: Vec3,
    pub rotation: Quat,
}

/// A posed body in the world, for particles to cover.
#[derive(Clone, Debug)]
pub struct Body {
    pub hitboxes: Arc<Hitboxes>,
    /// The joints from the model's root, scaled as it is drawn.
    pub joints: Arc<[BonePose]>,
    pub root: AttachmentPose,
}

/// The skeletons of one frame's units, each posed when it is first asked for.
pub struct ActorPoses<'a> {
    cast: &'a Cast,
    at: GameTime,
    /// Of each unit as it is drawn, and as it throws.
    posed: RefCell<BTreeMap<(EntityId, bool), Option<BoneMatrices>>>,
}

impl<'a> ActorPoses<'a> {
    #[must_use]
    pub fn new(cast: &'a Cast, at: GameTime) -> Self {
        Self {
            cast,
            at,
            posed: RefCell::new(BTreeMap::new()),
        }
    }

    #[must_use]
    pub fn cast(&self) -> &'a Cast {
        self.cast
    }

    /// The named attachment of `unit` as it is drawn. None when it has no rig or its model has no
    /// such attachment.
    #[must_use]
    pub fn attachment(
        &self,
        unit: &UnitSample<'_>,
        terrain: &TerrainGrid,
        name: &str,
    ) -> Option<AttachmentPose> {
        let root = root_of(unit, terrain);
        self.posed(unit, false, |rig, bones| {
            attachment_of(rig, bones, rig.held(root), name)
        })
    }

    /// The named bone of `unit` as it is drawn. None when it has no rig or its model no such bone.
    #[must_use]
    pub fn bone(
        &self,
        unit: &UnitSample<'_>,
        terrain: &TerrainGrid,
        name: &str,
    ) -> Option<AttachmentPose> {
        let root = root_of(unit, terrain);
        self.posed(unit, false, |rig, bones| {
            let place = model_to_world(rig, rig.held(root)) * bone_of(&rig.graph, bones, name)?;
            let (_, rotation, position) = place.to_scale_rotation_translation();
            Some(AttachmentPose { position, rotation })
        })
    }

    /// The named attachment of `unit` as what it throws leaves it: that of a swing is where
    /// build 7029 shows it.
    #[must_use]
    pub fn throwing_attachment(
        &self,
        unit: &UnitSample<'_>,
        terrain: &TerrainGrid,
        name: &str,
    ) -> Option<AttachmentPose> {
        let root = root_of(unit, terrain);
        self.posed(unit, true, |rig, bones| {
            attachment_of(rig, bones, rig.held(root), name)
        })
    }

    /// How large `unit` is drawn against its model.
    #[must_use]
    pub fn scale(&self, unit: &UnitSample<'_>) -> Option<f32> {
        let anim = self.cast.anims.get(&unit.observation().id)?;
        Some(self.cast.rigs.get(&anim.look)?.scale)
    }

    /// The body of `unit` as it is drawn. None when it has no rig or its model no hitboxes.
    #[must_use]
    pub fn body(&self, unit: &UnitSample<'_>, terrain: &TerrainGrid) -> Option<Body> {
        self.posed(unit, false, |rig, bones| {
            let joints = bones.model().iter().map(|joint| {
                let (_, orientation, translation) = joint.to_scale_rotation_translation();
                BonePose {
                    translation: translation * rig.scale,
                    orientation,
                }
            });
            Some(Body {
                hitboxes: Arc::clone(rig.hitboxes.as_ref()?),
                joints: joints.collect(),
                root: rig.held(root_of(unit, terrain)),
            })
        })
    }

    fn posed<T>(
        &self,
        unit: &UnitSample<'_>,
        throwing: bool,
        look: impl FnOnce(&ActorRig, &BoneMatrices) -> Option<T>,
    ) -> Option<T> {
        let id = unit.observation().id;
        let anim = self.cast.anims.get(&id)?;
        let rig = self.cast.rigs.get(&anim.look)?;
        let throwing = throwing && anim.throw.is_some();
        let mut posed = self.posed.borrow_mut();
        let bones = posed.entry((id, throwing)).or_insert_with(|| {
            let body = throwing.then(|| anim.throwing(self.at)).flatten();
            pose_bones(&rig.graph, body.as_ref().unwrap_or(&anim.animator), self.at)
        });
        look(rig, bones.as_ref()?)
    }
}

/// Where a unit is drawn.
pub(crate) fn root_of(unit: &UnitSample<'_>, terrain: &TerrainGrid) -> AttachmentPose {
    let Vec2 { x, y } = unit.position();
    let position = [x, y, unit.elevation(terrain)].map(|v| v.raw as f32 / 65536.0);
    AttachmentPose {
        position: position.into(),
        rotation: facing_quat(Angle {
            brads: unit.transform().facing,
        }),
    }
}

fn attachment_of(
    rig: &ActorRig,
    bones: &BoneMatrices,
    root: AttachmentPose,
    name: &str,
) -> Option<AttachmentPose> {
    let attachment = rig.graph.attachment(name)?;
    let (_, rotation, position) = bones
        .attachment_world(&rig.graph, attachment, model_to_world(rig, root))?
        .to_scale_rotation_translation();
    Some(AttachmentPose { position, rotation })
}

fn model_to_world(rig: &ActorRig, root: AttachmentPose) -> Mat4 {
    Mat4::from_scale_rotation_translation(Vec3::splat(rig.scale), root.rotation, root.position)
}

/// Where a bone is in the space of its model.
pub(crate) fn bone_of(graph: &SequenceGraph, bones: &BoneMatrices, name: &str) -> Option<Mat4> {
    bones.model().get(graph.bone(name)?.index()).copied()
}

/// The bones of a body as it is at a time, in the space of its model.
pub(crate) fn pose_bones(
    graph: &SequenceGraph,
    body: &Animator<'_>,
    at: GameTime,
) -> Option<BoneMatrices> {
    let mut sampler = PoseSampler::new(graph);
    sampler.sample(body.state(at)?).ok()?;
    let mut bones = BoneMatrices::new(graph);
    bones.solve(graph, sampler.local()).ok()?;
    Some(bones)
}

struct RigBuildContext<'a> {
    pack: &'a Pack,
    assets: &'a Assets,
    template: UnitTemplateId,
    art: Art<'a>,
}

/// What a rig is to look like, and how large.
#[derive(Clone, Copy)]
struct Art<'a> {
    appearance: &'a Appearance,
    key: Option<AssetKey<Appearance>>,
    scale: Scale,
    /// How far over the ground it is held, in units of its model.
    lift: u16,
}

impl<'a> Art<'a> {
    const fn plain(appearance: &'a Appearance, key: Option<AssetKey<Appearance>>) -> Self {
        Self {
            appearance,
            key,
            scale: appearance.scale,
            lift: 0,
        }
    }
}

fn times(one: Scale, other: Scale) -> Scale {
    let both = (i64::from(one.q16()) * i64::from(other.q16())) >> 16;
    let both = i32::try_from(both).ok().map(Scale::from_q16);
    both.and_then(Result::ok).unwrap_or(one)
}

/// The one of a model's own modifiers of activities that is called as an ability of its hero, while
/// what that ability has given them lasts: who is linked holds out an arm, and who sprints leans
/// forward. What they always have changes nothing.
fn posture<M>(modifier: impl Fn(&str) -> Option<M>, unit: &UnitView) -> Option<M> {
    let (_, hero) = unit.template?.key()?.rsplit_once("_hero_")?;
    let own = unit.effects.iter();
    let mut own = own.filter(|worn| worn.caster == Some(unit.id));
    own.find_map(|worn| {
        let Inflictor::Ability(ability) = worn.inflictor? else {
            return None;
        };
        let def = dotaoss_core::ability_def(ability)?;
        if def.behavior.has(Behavior::PASSIVE) && worn.time.is_none() {
            return None;
        }
        let ability = ability.key()?;
        let name = ability.strip_prefix(hero);
        let name = name.and_then(|name| name.strip_prefix('_'));
        modifier(name.unwrap_or(ability))
    })
}

/// The activity a model has instead of one that the scripts name for a cast and it lacks. The code
/// of such an ability plays the override of the same number.
fn override_of(graph: &SequenceGraph, cast: &str) -> Option<String> {
    let number = cast.strip_prefix("ACT_DOTA_CAST_ABILITY_")?;
    let over = format!("ACT_DOTA_OVERRIDE_ABILITY_{number}");
    let is_lacking = graph.activity(cast).is_none() && graph.activity(&over).is_some();
    is_lacking.then_some(over)
}

/// What a model plays when something comes back that an override let go of. It is named as the channel
/// of that ability, which has none.
fn return_of(graph: &SequenceGraph, over: &str) -> Option<String> {
    let number = over.strip_prefix("ACT_DOTA_OVERRIDE_ABILITY_")?;
    let returning = format!("ACT_DOTA_CHANNEL_ABILITY_{number}");
    graph.activity(&returning).is_some().then_some(returning)
}

const AIRBORNE_POSES_TABLE: &str = include_str!("../data/airborne_poses.tsv");

struct AirbornePoses {
    perch_effects: Vec<dotaoss_proto::EffectId>,
    leap_effects: Vec<(dotaoss_proto::EffectId, AbilityId)>,
    leaps: Vec<AbilityId>,
    self_leaps: Vec<AbilityId>,
    leap_activities: BTreeMap<AbilityId, &'static str>,
}

fn airborne_poses() -> &'static AirbornePoses {
    static POSES: std::sync::OnceLock<AirbornePoses> = std::sync::OnceLock::new();
    POSES.get_or_init(|| {
        parse_airborne_poses(AIRBORNE_POSES_TABLE).expect("valid airborne_poses.tsv")
    })
}

fn parse_airborne_poses(
    text: &'static str,
) -> Result<AirbornePoses, gemdota2_assets::tsv::TsvError> {
    use gemdota2_assets::tsv::TsvError;
    let mut perch_effects = Vec::new();
    let mut leap_effects = Vec::new();
    let mut leaps = Vec::new();
    let mut self_leaps = Vec::new();
    let mut leap_activities = BTreeMap::new();
    for row in gemdota2_assets::tsv::rows(text) {
        let [kind, key, act] = row
            .exact::<3>()
            .ok_or_else(|| TsvError::new("airborne_poses.tsv", row.line, "expected 3 columns"))?;
        let (kind, key, act) = (kind.trim(), key.trim(), act.trim());
        match kind {
            "perch_effect" => {
                let id = dotaoss_proto::EffectId::from_key(key).ok_or_else(|| {
                    TsvError::new(
                        "airborne_poses.tsv",
                        row.line,
                        format!("unknown perch effect {key:?}"),
                    )
                })?;
                perch_effects.push(id);
            }
            "leap_effect" => {
                let eid = dotaoss_proto::EffectId::from_key(key).ok_or_else(|| {
                    TsvError::new(
                        "airborne_poses.tsv",
                        row.line,
                        format!("unknown leap effect {key:?}"),
                    )
                })?;
                let aid = AbilityId::from_key(act).ok_or_else(|| {
                    TsvError::new(
                        "airborne_poses.tsv",
                        row.line,
                        format!("unknown leap_effect ability {act:?}"),
                    )
                })?;
                leap_effects.push((eid, aid));
            }
            "leap" => {
                let id = AbilityId::from_key(key).ok_or_else(|| {
                    TsvError::new(
                        "airborne_poses.tsv",
                        row.line,
                        format!("unknown leap ability {key:?}"),
                    )
                })?;
                leaps.push(id);
                if act != "-" {
                    leap_activities.insert(id, act);
                }
            }
            "self_leap" => {
                let id = AbilityId::from_key(key).ok_or_else(|| {
                    TsvError::new(
                        "airborne_poses.tsv",
                        row.line,
                        format!("unknown self_leap ability {key:?}"),
                    )
                })?;
                self_leaps.push(id);
                if act != "-" {
                    leap_activities.insert(id, act);
                }
            }
            other => {
                return Err(TsvError::new(
                    "airborne_poses.tsv",
                    row.line,
                    format!("unknown airborne pose kind {other:?}"),
                ));
            }
        }
    }
    perch_effects.sort_unstable();
    leap_effects.sort_unstable_by_key(|&(eid, _)| eid);
    leaps.sort_unstable();
    self_leaps.sort_unstable();
    Ok(AirbornePoses {
        perch_effects,
        leap_effects,
        leaps,
        self_leaps,
        leap_activities,
    })
}

fn leap_effect_ability(obs: &UnitView) -> Option<AbilityId> {
    if obs
        .effects
        .iter()
        .any(|e| dotaoss_core::lifts_as_cyclone(e.id))
    {
        return None;
    }
    let table = &airborne_poses().leap_effects;
    obs.effects.iter().find_map(|e| {
        table
            .binary_search_by_key(&e.id, |&(eid, _)| eid)
            .ok()
            .map(|i| table[i].1)
    })
}

fn is_perched_effect(obs: &UnitView) -> bool {
    let effects = &airborne_poses().perch_effects;
    obs.effects
        .iter()
        .any(|e| effects.binary_search(&e.id).is_ok())
}

fn hero_slug_of(unit_template: Option<&str>) -> Option<&str> {
    let key = unit_template?;
    dotaoss_core::hero_by_key(key)?;
    key.splitn(4, '_').nth(3)
}

/// If `forced` represents a voluntary self-leap (which plays the hero's leap/cast pose
/// rather than involuntary `ACT_DOTA_FLAIL`), returns its driving ability.
fn voluntary_leap_ability(obs: &UnitView, forced: ForcedView) -> Option<AbilityId> {
    if forced.phase != ForcedPhase::Airborne {
        return None;
    }
    let Some(Inflictor::Ability(ability)) = forced.inflictor else {
        return None;
    };
    if ability == AbilityId(0) {
        return None;
    }
    if obs
        .effects
        .iter()
        .any(|e| dotaoss_core::lifts_as_cyclone(e.id))
    {
        return None;
    }
    let poses = airborne_poses();
    if poses.leaps.binary_search(&ability).is_ok() {
        return Some(ability);
    }
    if poses.self_leaps.binary_search(&ability).is_ok()
        && (obs.statuses.bits & StatusFlags::STUNNED) == 0
    {
        return Some(ability);
    }
    let own_cast = obs.abilities.iter().any(|slot| slot.id == ability)
        && obs
            .effects
            .iter()
            .any(|e| e.inflictor == Some(Inflictor::Ability(ability)) && e.caster == Some(obs.id));
    own_cast.then_some(ability)
}

/// Resolve the best animation activity for a voluntary airborne leap:
/// 1. Ability's cooked `ACT_DOTA_OVERRIDE_ABILITY_<N>` leap override (e.g. Aghanim Enchant Totem),
/// 2. Named ability activity in the model's `SequenceGraph` (`ACT_DOTA_<ABILITY>`,
///    `ACT_DOTA_CAST_<SUFFIX>`, `ACT_DOTA_<SUFFIX>`, or table-authored soaring activity),
/// 3. The ability's cooked cast activity from `CastBindings`.
fn resolve_leap_activity(rig: &ActorRig, ability: AbilityId) -> Option<ActivityId> {
    if let Some(&act) = rig.leap_activities.get(&ability) {
        return Some(act);
    }
    if let Some(key) = ability.key() {
        let upper = key.to_ascii_uppercase();
        if let Some(act) = rig.graph.activity(&format!("ACT_DOTA_{upper}")) {
            return Some(act);
        }
        if let Some((_, suffix)) = upper.split_once('_')
            && let Some(act) = rig
                .graph
                .activity(&format!("ACT_DOTA_CAST_{suffix}"))
                .or_else(|| rig.graph.activity(&format!("ACT_DOTA_{suffix}")))
        {
            return Some(act);
        }
    }
    if let Some(&named) = airborne_poses().leap_activities.get(&ability)
        && let Some(act) = rig.graph.activity(named)
    {
        return Some(act);
    }
    if let Some(bound) = rig.cast_bindings.get(ability_key(ability))
        && let ActivityLink::Model(act) = bound.cast
    {
        return Some(act);
    }
    None
}

/// Generic named cast activity lookup when a script declares `ACT_INVALID`, leaves
/// `AbilityCastAnimation` absent, or names an activity absent from the model (e.g. Invoker's
/// invoked spells `ACT_DOTA_CAST_SUN_STRIKE`, `ACT_DOTA_CAST_TORNADO`, etc.).
fn resolve_named_cast_activity(
    graph: &SequenceGraph,
    unit_template: Option<&str>,
    ability: &str,
    behavior: Option<&str>,
) -> Option<String> {
    let flags = behavior.unwrap_or_default();
    let has = |flag: &str| flags.split('|').any(|v| v.trim() == flag);
    let is_passive_only = has("DOTA_ABILITY_BEHAVIOR_PASSIVE")
        && ![
            "DOTA_ABILITY_BEHAVIOR_UNIT_TARGET",
            "DOTA_ABILITY_BEHAVIOR_POINT",
            "DOTA_ABILITY_BEHAVIOR_NO_TARGET",
            "DOTA_ABILITY_BEHAVIOR_TOGGLE",
            "DOTA_ABILITY_BEHAVIOR_CHANNELLED",
            "DOTA_ABILITY_BEHAVIOR_ATTACK",
        ]
        .into_iter()
        .any(has);
    let is_autocast_attack =
        has("DOTA_ABILITY_BEHAVIOR_ATTACK") && has("DOTA_ABILITY_BEHAVIOR_AUTOCAST");
    if is_passive_only || is_autocast_attack {
        return None;
    }
    let hero_slug = hero_slug_of(unit_template);
    let clean = ability.strip_suffix("_ad").unwrap_or(ability);
    let suffix = hero_slug
        .and_then(|slug| clean.strip_prefix(slug))
        .and_then(|rest| rest.strip_prefix('_'))
        .or_else(|| clean.split_once('_').map(|(_, rest)| rest))
        .unwrap_or(clean);
    let upper_ab = clean.to_ascii_uppercase();
    let upper_suf = suffix.to_ascii_uppercase();
    for cand in [
        format!("ACT_DOTA_CAST_{upper_suf}"),
        format!("ACT_DOTA_{upper_ab}"),
    ] {
        if graph.activity(&cand).is_some() {
            return Some(cand);
        }
    }
    if !matches!(
        upper_suf.as_str(),
        "IDLE"
            | "RUN"
            | "ATTACK"
            | "ATTACK2"
            | "DIE"
            | "SPAWN"
            | "TELEPORT"
            | "FLAIL"
            | "DISABLED"
            | "VICTORY"
            | "DEFEAT"
            | "LOADOUT"
            | "CAPTURE"
    ) {
        let direct = format!("ACT_DOTA_{upper_suf}");
        if graph.activity(&direct).is_some() {
            return Some(direct);
        }
    }
    None
}

/// Whether `activity` on `graph` already holds a sustained/looped channel sequence longer than
/// a brief cast windup (e.g. Enigma `cast4_black_hole_anim` 5.4s, Crystal Maiden 10s, Witch
/// Doctor 8.5s, Lion 6.7s, Pugna 10.6s).
fn activity_holds_channel(graph: &SequenceGraph, activity: &str, cast_point_us: u32) -> bool {
    let Some(act_id) = graph.activity(activity) else {
        return false;
    };
    let Some(variants) = graph.variants(act_id) else {
        return false;
    };
    let pose = gemdota2_anim::PoseInputs::new(graph);
    let threshold_us = u64::from(cast_point_us).saturating_add(1_500_000);
    variants.iter().any(|v| {
        let Some(seq) = graph.sequence(v.sequence) else {
            return false;
        };
        if seq.flags.looping {
            return true;
        }
        graph
            .duration(v.sequence, &pose)
            .is_some_and(|dur| u64::from(dur.0) >= threshold_us)
    })
}

/// Generic channel activity fallback chain for channelled abilities whose model omits
/// `AbilityChannelAnimation` (e.g. `ACT_DOTA_CHANNEL_ABILITY_<N>`):
/// 1. Declared `row.channel` if present on `graph`,
/// 2. `ACT_DOTA_CHANNEL_ABILITY_<N>` derived from `ACT_DOTA_CAST_ABILITY_<N>`,
/// 3. Named `ACT_DOTA_CHANNEL_<UPPER_SUFFIX>` or level-numbered `ACT_DOTA_<UPPER_ABILITY>1`,
/// 4. Resolved cast activity when its clip already contains the sustained channel (e.g. Enigma R,
///    Crystal Maiden R, Witch Doctor R, Lion E, Pugna R),
/// 5. `ACT_DOTA_GENERIC_CHANNEL_1` when present on `graph`,
/// 6. Resolved cast activity as final fallback.
fn resolve_channel_activity(
    graph: &SequenceGraph,
    unit_template: Option<&str>,
    row: &gemdota2_assets::CastAnimData,
    resolved_cast: Option<&str>,
) -> Option<String> {
    let is_channelled = row.channel.is_some()
        || row.behavior.as_deref().is_some_and(|flags| {
            flags
                .split('|')
                .any(|v| v.trim() == "DOTA_ABILITY_BEHAVIOR_CHANNELLED")
        });
    if !is_channelled {
        return row.channel.clone();
    }
    if let Some(ch) = row.channel.as_deref()
        && ch != "ACT_INVALID"
        && graph.activity(ch).is_some()
    {
        return Some(ch.to_owned());
    }
    if let Some(cast_name) = row.cast.as_deref()
        && let Some(number) = cast_name.strip_prefix("ACT_DOTA_CAST_ABILITY_")
    {
        let chan = format!("ACT_DOTA_CHANNEL_ABILITY_{number}");
        if graph.activity(&chan).is_some() {
            return Some(chan);
        }
    }
    let hero_slug = hero_slug_of(unit_template);
    let clean = row.ability.strip_suffix("_ad").unwrap_or(&row.ability);
    let suffix = hero_slug
        .and_then(|slug| clean.strip_prefix(slug))
        .and_then(|rest| rest.strip_prefix('_'))
        .or_else(|| clean.split_once('_').map(|(_, rest)| rest))
        .unwrap_or(clean);
    let upper_ab = clean.to_ascii_uppercase();
    let upper_suf = suffix.to_ascii_uppercase();
    for cand in [
        format!("ACT_DOTA_CHANNEL_{upper_suf}"),
        format!("ACT_DOTA_{upper_ab}1"),
    ] {
        if graph.activity(&cand).is_some() {
            return Some(cand);
        }
    }
    let cast_point_us = row.points_us.first().copied().unwrap_or(0);
    if let Some(cast_act) = resolved_cast
        && activity_holds_channel(graph, cast_act, cast_point_us)
    {
        return Some(cast_act.to_owned());
    }
    if graph.activity("ACT_DOTA_GENERIC_CHANNEL_1").is_some() {
        return Some("ACT_DOTA_GENERIC_CHANNEL_1".to_owned());
    }
    resolved_cast
        .map(str::to_owned)
        .or_else(|| row.channel.clone())
}

/// Build runtime cast and channel animation bindings from cooked model data using the exact
/// production resolution path (overrides, named cast activities, and channel fallbacks).
#[must_use]
pub fn build_cast_bindings(
    graph: &Arc<SequenceGraph>,
    anim: &gemdota2_assets::AnimBindings,
    unit_template: Option<&str>,
) -> CastBindings<'static> {
    build_cooked_bindings(graph, anim, unit_template).0
}

fn build_cooked_bindings(
    graph: &Arc<SequenceGraph>,
    anim: &gemdota2_assets::AnimBindings,
    unit_template: Option<&str>,
) -> (
    CastBindings<'static>,
    BTreeMap<AbilityId, ActivityId>,
    Option<AttackBinding<'static>>,
) {
    let slots = GestureSlots::new(
        GESTURE_SLOT_DEFAULT,
        GESTURE_SLOT_ABSOLUTE,
        GESTURE_SLOT_ATTACK,
    )
    .expect("three distinct gesture overlay slots");
    let mut cast_bindings = CastBindings::new_shared(Arc::clone(graph), slots);
    let mut leap_activities = BTreeMap::new();
    for row in &anim.casts {
        let Some(ab_id) = dotaoss_core::ABILITIES
            .iter()
            .find(|def| !def.key.is_empty() && def.key.eq_ignore_ascii_case(&row.ability))
            .map(|def| def.id)
        else {
            continue;
        };
        if let Some(cast_name) = row.cast.as_deref()
            && let Some(number) = cast_name.strip_prefix("ACT_DOTA_CAST_ABILITY_")
            && let Some(override_act) =
                graph.activity(&format!("ACT_DOTA_OVERRIDE_ABILITY_{number}"))
        {
            leap_activities.entry(ab_id).or_insert(override_act);
        }
        let key = ability_key(ab_id);
        if cast_bindings.get(key).is_some() {
            continue;
        }
        let gesture = match row.gesture {
            Some(0) => Some(GestureSlot::Default),
            Some(1) => Some(GestureSlot::Absolute),
            Some(2) => Some(GestureSlot::Attack),
            _ => None,
        };
        let over = row
            .cast
            .as_deref()
            .and_then(|cast| override_of(graph, cast));
        let returning = over.as_deref().and_then(|over| return_of(graph, over));
        // One of those is laid over whatever the body does.
        let gesture = gesture.or(over.is_some().then_some(GestureSlot::Default));
        let declared_present = row
            .cast
            .as_deref()
            .is_some_and(|c| c != "ACT_INVALID" && graph.activity(c).is_some());
        let named_cast = if over.is_none() && !declared_present {
            resolve_named_cast_activity(graph, unit_template, &row.ability, row.behavior.as_deref())
        } else {
            None
        };
        let resolved_cast = over
            .as_deref()
            .or(named_cast.as_deref())
            .or(row.cast.as_deref());
        let resolved_cast_for_channel = over
            .as_deref()
            .or(named_cast.as_deref())
            .or_else(|| declared_present.then_some(row.cast.as_deref()).flatten());
        let resolved_channel =
            resolve_channel_activity(graph, unit_template, row, resolved_cast_for_channel);
        let playback =
            Rate::ratio(u64::from(row.playback_millionths), 1_000_000).unwrap_or(Rate::NORMAL);
        let parsed = AbilityAnimation {
            cast: resolved_cast,
            behavior: row.behavior.as_deref(),
            channel: resolved_channel.as_deref(),
            returning: returning.as_deref(),
            gesture,
            playback,
            ignores_model_scale: row.ignores_model_scale,
            points: row.points_us.iter().copied().map(Span).collect(),
        };
        if cast_bindings.bind_cooked(key, &parsed).is_err() {
            continue;
        }
    }

    let range_tiers: Vec<(u32, &str)> = anim
        .attack
        .range_tiers
        .iter()
        .map(|t| (t.threshold_q16, t.modifier.as_str()))
        .collect();
    let speed_tiers: Vec<(u32, &str)> = anim
        .attack
        .speed_tiers
        .iter()
        .map(|t| (t.threshold_q16, t.modifier.as_str()))
        .collect();
    let attack_binding = graph.activity(ATTACK_ACTIVITY).and_then(|attack_act| {
        AttackBinding::from_cooked(
            Arc::clone(graph),
            attack_act,
            anim.attack.point_us.map(Span),
            &range_tiers,
            &speed_tiers,
        )
        .ok()
        .map(|binding| binding.with_alternate(graph.activity(SECOND_ATTACK_ACTIVITY)))
    });
    (cast_bindings, leap_activities, attack_binding)
}

/// Modifiers measured in build 7029 that hide the unit's world body while invulnerable even when
/// `StatusFlags::HIDDEN_BODY` is not explicitly set on the wire.
const HIDDEN_BODY_TABLE: &str = include_str!("../data/hidden_body.tsv");

fn hidden_body_effects() -> &'static [dotaoss_proto::EffectId] {
    static EFFECTS: std::sync::OnceLock<Vec<dotaoss_proto::EffectId>> = std::sync::OnceLock::new();
    EFFECTS.get_or_init(|| {
        let mut ids: Vec<dotaoss_proto::EffectId> = HIDDEN_BODY_TABLE
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(dotaoss_proto::EffectId::from_key)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    })
}

/// Whether `rc` is an active instant/near-instant cast (`cast_point <= 50ms`) whose one-shot clip
/// has not yet finished at `at`. Stateless so live playback and direct replay seeks agree identically.
fn fast_cast_active(
    rig: &ActorRig,
    drivers: &gemdota2_anim::PoseInputs,
    rc: RecentCast,
    mods: &[ModifierId],
    key: AnimDrawKey,
    at: GameTime,
    rate: Rate,
) -> bool {
    if at.0 < rc.start_us {
        return false;
    }
    let Some(bound) = rig.cast_bindings.get(ability_key(rc.ability)) else {
        return false;
    };
    if bound.cast_point(rc.level).is_some_and(|p| p.0 > 50_000) {
        return false;
    }
    let ActivityLink::Model(act) = bound.cast else {
        return false;
    };
    let Some(seq) = rig.graph.select(act, mods, key) else {
        return false;
    };
    let Some(dur) = rig.graph.duration(seq, drivers) else {
        return false;
    };
    let limit_us = u64::from(dur.0).clamp(150_000, 1_500_000);
    let combined_rate = Rate::ratio(
        u64::from(rate.clip) * u64::from(bound.playback.clip),
        u64::from(rate.game.get()) * u64::from(bound.playback.game.get()),
    )
    .unwrap_or(rate);
    Timing {
        at: GameTime(rc.start_us),
        age: Age::ZERO,
        rate: combined_rate,
    }
    .age_at(at)
    .is_some_and(|age| age.micros() < limit_us)
}

const HERO_MIMIC_TABLE: &str = include_str!("../data/hero_mimic.tsv");

struct HeroMimicTable {
    effects: Vec<dotaoss_proto::EffectId>,
    skip_abilities: Vec<AbilityId>,
}

fn hero_mimic_table() -> &'static HeroMimicTable {
    static TABLE: std::sync::OnceLock<HeroMimicTable> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| parse_hero_mimic(HERO_MIMIC_TABLE).expect("valid hero_mimic.tsv"))
}

fn parse_hero_mimic(text: &str) -> Result<HeroMimicTable, gemdota2_assets::tsv::TsvError> {
    use gemdota2_assets::tsv::TsvError;
    let mut effects = Vec::new();
    let mut skip_abilities = Vec::new();
    for row in gemdota2_assets::tsv::rows(text) {
        let [kind, key] = row
            .exact::<2>()
            .ok_or_else(|| TsvError::new("hero_mimic.tsv", row.line, "expected 2 columns"))?;
        let (kind, key) = (kind.trim(), key.trim());
        match kind {
            "effect" => {
                let id = dotaoss_proto::EffectId::from_key(key).ok_or_else(|| {
                    TsvError::new(
                        "hero_mimic.tsv",
                        row.line,
                        format!("unknown mimic effect {key:?}"),
                    )
                })?;
                effects.push(id);
            }
            "skip_ability" => {
                let id = AbilityId::from_key(key).ok_or_else(|| {
                    TsvError::new(
                        "hero_mimic.tsv",
                        row.line,
                        format!("unknown mimic ability {key:?}"),
                    )
                })?;
                skip_abilities.push(id);
            }
            other => {
                return Err(TsvError::new(
                    "hero_mimic.tsv",
                    row.line,
                    format!("unknown hero mimic kind {other:?}"),
                ));
            }
        }
    }
    effects.sort_unstable();
    effects.dedup();
    skip_abilities.sort_unstable();
    skip_abilities.dedup();
    Ok(HeroMimicTable {
        effects,
        skip_abilities,
    })
}

/// Visual `UnitTemplateId` for `unit`: when a unit carries a hero-mimic modifier and is currently
/// wearing another hero's copied basic abilities in its HUD, resolves that copied hero's template
/// so the 3D world body, hitbox, and 3D HUD portrait show the copied hero while HUD/overhead/minimap
/// identity stays on the caster.
#[must_use]
pub(crate) fn displayed_template_of(
    unit: &UnitView,
    players: &[PlayerView],
) -> Option<UnitTemplateId> {
    let base = unit.template?;
    let mimic = hero_mimic_table();
    if !unit
        .effects
        .iter()
        .any(|e| mimic.effects.binary_search(&e.id).is_ok())
    {
        return Some(base);
    }
    let own_hero = unit.hero;
    let own_abilities = own_hero
        .and_then(dotaoss_core::hero_def)
        .map_or(&[][..], |def| def.abilities);
    let mut copied_candidate: Option<AbilityId> = None;
    for slot in unit.abilities.iter().take(3) {
        let ab = slot.id;
        if mimic.skip_abilities.binary_search(&ab).is_ok()
            || dotaoss_core::ABILITIES
                .get(usize::from(ab.0))
                .is_none_or(|info| info.every_unit)
            || dotaoss_core::ability_def(ab).is_none_or(|def| def.hidden || def.ultimate)
        {
            continue;
        }
        if own_abilities.contains(&ab) {
            return Some(base);
        }
        copied_candidate.get_or_insert(ab);
    }
    let copied_ab = copied_candidate?;
    let copied_hero = players
        .iter()
        .map(|p| p.hero)
        .filter(|&h| Some(h) != own_hero)
        .filter_map(dotaoss_core::hero_def)
        .find(|def| def.abilities.contains(&copied_ab))
        .or_else(|| {
            dotaoss_core::HEROES
                .iter()
                .find(|def| Some(def.id) != own_hero && def.abilities.contains(&copied_ab))
        });
    copied_hero
        .and_then(|def| UnitTemplateId::of_key(def.key))
        .or(Some(base))
}

/// Whether anything of a unit stands in the world. One that is banished or hidden for a while has
/// neither a model nor a shadow nor a ring there.
#[must_use]
pub(crate) fn has_body(unit: &UnitView) -> bool {
    if !unit.has_world_body() || unit.statuses.bits & StatusFlags::OUT_OF_GAME != 0 {
        return false;
    }
    if unit.statuses.bits & StatusFlags::INVULNERABLE != 0 {
        let hidden = hidden_body_effects();
        if unit
            .effects
            .iter()
            .any(|eff| hidden.binary_search(&eff.id).is_ok())
        {
            return false;
        }
    }
    true
}

fn combat_meta_of(
    template: UnitTemplateId,
    combat_meta: &BTreeMap<String, UnitCombatMeta>,
) -> Option<&UnitCombatMeta> {
    combat_meta.get(template.key()?)
}

/// The state of an objective of the map that was in its `last` one before.
fn objective_state(
    unit: &UnitView,
    frame: &WorldFrame<'_>,
    last: Option<ObjectiveState>,
) -> ObjectiveState {
    // An Outpost changes sides. A Watcher stays the map's own and tells for whom it is lit.
    let owned = matches!(unit.team, Team::Radiant | Team::Dire);
    if owned || unit.lit_for.is_some() {
        return if frame.night() {
            ObjectiveState::HeldAtNight
        } else {
            ObjectiveState::Held
        };
    }
    let opens = i64::from(dotaoss_core::OBJECTIVES_OPEN_AFTER_HORN);
    match unit.objective_ready {
        Some(ready) if ready.radiant || ready.dire => ObjectiveState::Ready,
        Some(_) => ObjectiveState::Closed,
        None if frame.game_tick() < opens => ObjectiveState::Closed,
        // What was ready as it went out of sight may still be.
        None if last == Some(ObjectiveState::Ready) => ObjectiveState::Ready,
        None => ObjectiveState::Unseen,
    }
}

/// Every particle system the attack animations of a model start.
fn attack_particles(graph: &SequenceGraph) -> BTreeSet<String> {
    [ATTACK_ACTIVITY, SECOND_ATTACK_ACTIVITY]
        .into_iter()
        .filter_map(|name| graph.activity(name))
        .flat_map(|activity| graph.activity_particles(activity))
        .map(str::to_owned)
        .collect()
}

fn worn_systems(appearance: &Appearance) -> Arc<[WornSystem]> {
    let worn = appearance.worn_effects.iter().map(|worn| WornSystem {
        system: worn.system.path.clone(),
        anchors: worn.points.iter().filter_map(Anchor::cooked).collect(),
    });
    worn.collect()
}

fn build_single_rig(hydrated: &mut Hydrated, ctx: RigBuildContext<'_>) -> Option<ActorRig> {
    let RigBuildContext {
        pack,
        assets,
        template,
        art,
    } = ctx;
    let Art {
        appearance,
        key: appearance_key,
        scale,
        lift,
    } = art;
    let model_key = pack.key(appearance.base.model)?;
    let AssetState::Ready(model) = assets.get(model_key) else {
        return None;
    };
    let graph = hydrate::sequence_graph(hydrated, pack, assets, model)?;
    let (cast_bindings, leap_activities, attack_binding) =
        build_cooked_bindings(&graph, &appearance.anim, template.key());
    let attack_particles = attack_particles(&graph);
    let lod = model.levels().next()?;
    let pick_mesh = hydrate::pick_mesh(
        hydrated,
        pack,
        (template, appearance.base.model, scale),
        model,
        &graph,
        lod,
    );
    hydrate::learn_face(hydrated, appearance.base.model, model);
    let scale = scale.q16() as f32 / 65536.0;
    let hitboxes = hydrate::hitboxes(model, &graph, lod, scale);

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
                hydrate::learn_face(hydrated, part.model, w_model);
                let resolved =
                    resolve_wearable_bone_merge(&model.bones, &w_model.bones, &part.bone_merge);
                let merge_digest = bone_merge_digest(&resolved.bone_merge, &resolved.bind_deltas);
                wearables.push(WearableSpec {
                    model: part.model,
                    skin: part.skin,
                    is_weapon: item.slot == WEAPON_SLOT,
                    bone_merge: resolved.bone_merge,
                    bind_deltas: resolved.bind_deltas,
                    merge_digest,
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

    let activities = StandardActivities::resolve(&graph);
    let bounds_height = model_top_height(model, lod, scale);

    Some(ActorRig {
        appearance_key,
        model: appearance.base.model,
        skin: appearance.base.skin,
        is_hero: appearance.hero.is_some(),
        scale,
        lift: f32::from(lift) * scale,
        bounds_height,
        graph,
        bone_count: model.bones.len(),
        activities,
        cast_bindings,
        leap_activities,
        attack_binding,
        attack_particles,
        worn: worn_systems(appearance),
        pick_mesh,
        hitboxes,
        wearables,
        portrait,
        lotus_orb_slots: Vec::new(),
    })
}

/// Build an immutable CPU rig for a world prop appearance (rune, dropped item, or Lotus Pool prop).
fn build_prop_rig(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    appearance: &Appearance,
    appearance_key: Option<AssetKey<Appearance>>,
) -> Option<ActorRig> {
    let model_key = pack.key(appearance.base.model)?;
    let AssetState::Ready(model) = assets.get(model_key) else {
        return None;
    };
    let graph = hydrate::sequence_graph(hydrated, pack, assets, model)?;
    let lod = model.levels().next()?;
    let scale = appearance.scale.q16() as f32 / 65536.0;
    let hitboxes = hydrate::hitboxes(model, &graph, lod, scale);
    let (cast_bindings, leap_activities, attack_binding) =
        build_cooked_bindings(&graph, &appearance.anim, None);
    let activities = StandardActivities::resolve(&graph);
    let bounds_height = model_top_height(model, lod, scale);
    Some(ActorRig {
        appearance_key,
        model: appearance.base.model,
        skin: appearance.base.skin,
        is_hero: false,
        scale,
        lift: 0.0,
        bounds_height,
        graph,
        bone_count: model.bones.len(),
        activities,
        cast_bindings,
        leap_activities,
        attack_binding,
        attack_particles: BTreeSet::new(),
        worn: worn_systems(appearance),
        pick_mesh: None,
        hitboxes,
        wearables: Vec::new(),
        portrait: None,
        lotus_orb_slots: extract_lotus_orb_slots(model),
    })
}

/// Extract the six authored Healing Lotus flower placement coordinates (`mango1..mango6` meshes)
/// directly from `fountain_of_life_update.vmdl`.
fn extract_lotus_orb_slots(model: &Model) -> Vec<[f32; 3]> {
    let Some(lod) = model.levels().next() else {
        return Vec::new();
    };
    let mut from_meshes = Vec::with_capacity(LOTUS_POOL_ORB_MESH_NAMES.len());
    for mesh_name in LOTUS_POOL_ORB_MESH_NAMES {
        let Some(mesh) = model.visible(lod, u64::MAX).find(|m| m.name == mesh_name) else {
            continue;
        };
        let mut sum_x = 0.0_f64;
        let mut sum_y = 0.0_f64;
        let mut min_z = f32::INFINITY;
        let mut count = 0_u64;
        for vb in &mesh.buffers {
            match &vb.positions {
                gemdota2_assets::model::Positions::Compact(pts) => {
                    for p in pts.as_slice() {
                        sum_x += f64::from(p[0]) / 65536.0;
                        sum_y += f64::from(p[1]) / 65536.0;
                        min_z = min_z.min(p[2] as f32 / 65536.0);
                        count += 1;
                    }
                }
                gemdota2_assets::model::Positions::Wide(pts) => {
                    for p in pts.as_slice() {
                        sum_x += p[0] as f64 / 65536.0;
                        sum_y += p[1] as f64 / 65536.0;
                        min_z = min_z.min(p[2] as f32 / 65536.0);
                        count += 1;
                    }
                }
            }
        }
        if count > 0 && min_z.is_finite() {
            from_meshes.push([
                (sum_x / count as f64) as f32,
                (sum_y / count as f64) as f32,
                min_z,
            ]);
        }
    }
    if from_meshes.len() == LOTUS_POOL_ORB_MESH_NAMES.len() {
        from_meshes
    } else {
        Vec::new()
    }
}

/// Derive the scaled world-space upper Z extent of `model` directly from its cooked LOD vertex
/// buffers (or hitboxes if vertex bulk was already released) so terrain sink submerges every
/// model by its true physical height rather than a hardcoded constant.
fn model_top_height(model: &Model, lod: gemdota2_assets::model::Lod, scale: f32) -> f32 {
    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    for mesh in model.visible(lod, model.default_mask) {
        for vb in &mesh.buffers {
            match &vb.positions {
                gemdota2_assets::model::Positions::Compact(pts) => {
                    for p in pts.as_slice() {
                        let z = p[2] as f32 / 65536.0;
                        min_z = min_z.min(z);
                        max_z = max_z.max(z);
                    }
                }
                gemdota2_assets::model::Positions::Wide(pts) => {
                    for p in pts.as_slice() {
                        let z = p[2] as f32 / 65536.0;
                        min_z = min_z.min(z);
                        max_z = max_z.max(z);
                    }
                }
            }
        }
        if !max_z.is_finite() {
            for hb in &mesh.hitboxes {
                let [lo, hi] = hb.ordered_corners();
                min_z = min_z.min(lo[2] as f32 / 65536.0);
                max_z = max_z.max(hi[2] as f32 / 65536.0);
            }
        }
    }
    if max_z.is_finite() && min_z.is_finite() {
        let span = (max_z - min_z).max(0.0);
        max_z.max(span).max(1.0) * scale.max(0.01)
    } else {
        // Fallback only when a synthetic test model has neither positions nor hitboxes.
        1.0
    }
}

#[cfg(test)]
mod fidget_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod bonemerge_tests {
    use super::*;
    use gemdota2_assets::model::Bone;

    fn make_bone(name: &str, parent: Option<u16>, position: [f32; 3], rot: glam::Quat) -> Bone {
        Bone {
            name: name.to_owned(),
            parent,
            position,
            rotation: rot.normalize().to_array(),
            scale: 1.0,
            flags: 0,
        }
    }

    /// Exact CPU replica of `wearablemerge.wgsl::qmul_i` (`floor(a * b / 2^16)`).
    fn wgsl_qmul_i(a: i32, b: i32) -> i32 {
        let au = a as u32;
        let bu = b as u32;
        let a_lo = au & 0xFFFF_u32;
        let b_lo = bu & 0xFFFF_u32;
        let a_hi = a >> 16;
        let b_hi = b >> 16;
        let p0 = a_lo.wrapping_mul(b_lo);
        let p1 = a_hi.wrapping_mul(b_lo as i32);
        let p2 = (a_lo as i32).wrapping_mul(b_hi);
        let p3 = a_hi.wrapping_mul(b_hi);
        (p0 >> 16)
            .wrapping_add(p1 as u32)
            .wrapping_add(p2 as u32)
            .wrapping_add((p3 as u32) << 16) as i32
    }

    #[test]
    fn resolve_wearable_bone_merge_covers_identical_offset_anchor_and_singular_binds() {
        let hand_rot = glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let parent_bones = vec![
            make_bone("root", None, [0.0, 0.0, 0.0], glam::Quat::IDENTITY),
            make_bone("hand_l", Some(0), [10.0, 20.0, 30.0], hand_rot),
        ];

        // 1. Identical bind matrix -> `None` (exact fast-copy path, zero delta).
        let same_wearable = vec![
            make_bone("root", None, [0.0, 0.0, 0.0], glam::Quat::IDENTITY),
            make_bone("hand_l", Some(0), [10.0, 20.0, 30.0], hand_rot),
        ];
        let res_same =
            resolve_wearable_bone_merge(&parent_bones, &same_wearable, &[Some(0), Some(1)]);
        assert_eq!(res_same.bone_merge, vec![Some(0), Some(1)]);
        assert_eq!(res_same.bind_deltas, vec![None, None]);

        // 2. Mismatched weapon bind + unmapped child inherits nearest mapped anchor `hand_l`.
        let staff_wearable = vec![
            make_bone("staff_root", None, [0.0, 0.0, 0.0], glam::Quat::IDENTITY),
            make_bone("staff_tip", Some(0), [0.0, 0.0, 80.0], glam::Quat::IDENTITY),
        ];
        let res_staff =
            resolve_wearable_bone_merge(&parent_bones, &staff_wearable, &[Some(1), None]);
        assert_eq!(res_staff.bone_merge, vec![Some(1), Some(1)]);
        let d0 = res_staff.bind_deltas[0].expect("offset bind must produce Q16.16 delta");
        assert_eq!(
            res_staff.bind_deltas[1],
            Some(d0),
            "unmapped child must inherit parent anchor delta rigidly"
        );
        // Verify `D = P_bind[1] * W_bind[0]^-1` has translation `(10, 20, 30)` in Q16.16.
        assert_eq!(d0[0][3], 10 * 65536);
        assert_eq!(d0[1][3], 20 * 65536);
        assert_eq!(d0[2][3], 30 * 65536);

        // 3. Singular (zero-scale) and non-finite wearable bind matrices fall back cleanly to `None`.
        let singular = vec![Bone {
            name: "bad_zero".into(),
            parent: None,
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: 0.0,
            flags: 0,
        }];
        let res_sing = resolve_wearable_bone_merge(&parent_bones, &singular, &[Some(1)]);
        assert_eq!(res_sing.bone_merge, vec![Some(1)]);
        assert_eq!(res_sing.bind_deltas, vec![None]);

        assert!(mat4_to_q16_delta(glam::Mat4::from_cols_array(&[f32::NAN; 16])).is_none());
    }

    #[test]
    fn hidden_body_table_hides_invulnerable_dashes_and_splits() {
        let raw_keys: Vec<&str> = HIDDEN_BODY_TABLE
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        assert!(!raw_keys.is_empty(), "hidden_body.tsv must not be empty");
        for &key in &raw_keys {
            assert!(
                dotaoss_proto::EffectId::from_key(key).is_some(),
                "unknown modifier key in hidden_body.tsv: {key}"
            );
        }
        let mut unit = crate::forms::tests::unit(1, Vec::new(), Vec::new());
        assert!(has_body(&unit));
        unit.statuses.bits = StatusFlags::HIDDEN_BODY;
        assert!(!has_body(&unit));
        unit.statuses.bits = StatusFlags::OUT_OF_GAME;
        assert!(!has_body(&unit));
        // Invulnerable dash/split hides world body; plain invulnerability without one does not.
        unit.statuses.bits = StatusFlags::INVULNERABLE;
        assert!(has_body(&unit));
        unit.effects.push(dotaoss_proto::EffectView {
            key: 0,
            id: hidden_body_effects()[0],
            caster: None,
            inflictor: None,
            stacks: None,
            time: Some(dotaoss_proto::CooldownView {
                left: dotaoss_proto::Ticks::new(10),
                total: dotaoss_proto::Ticks::new(15),
            }),
            effective_controls: 0,
        });
        assert!(!has_body(&unit));
        // Every entry in airborne_poses.tsv must resolve to a live simulator ID.
        for line in AIRBORNE_POSES_TABLE
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            let mut cols = line.split('\t');
            let (kind, key, act) = (
                cols.next().unwrap(),
                cols.next().unwrap(),
                cols.next().unwrap(),
            );
            match kind {
                "perch_effect" => assert!(
                    dotaoss_proto::EffectId::from_key(key).is_some(),
                    "unknown effect key in airborne_poses.tsv: {key}"
                ),
                "leap_effect" => assert!(
                    dotaoss_proto::EffectId::from_key(key).is_some()
                        && AbilityId::from_key(act).is_some(),
                    "unknown leap_effect entry in airborne_poses.tsv: {key} -> {act}"
                ),
                "leap" | "self_leap" => assert!(
                    AbilityId::from_key(key).is_some(),
                    "unknown ability key in airborne_poses.tsv: {key}"
                ),
                other => panic!("unknown airborne_poses.tsv kind: {other}"),
            }
        }
        let mimic = hero_mimic_table();
        assert!(!mimic.effects.is_empty());
        assert!(!mimic.skip_abilities.is_empty());
    }

    #[test]
    fn voluntary_leaps_and_tree_perch_do_not_flail_while_cyclone_and_knockback_do() {
        use dotaoss_proto::EffectView;
        let graph = Arc::new(crate::hydrate::synthetic_graph(&[
            ("idle", "ACT_DOTA_IDLE", 30, true),
            ("flail", "ACT_DOTA_FLAIL", 30, true),
            ("disabled", "ACT_DOTA_DISABLED", 30, true),
            ("totem", "ACT_DOTA_CAST_ABILITY_2", 30, false),
            ("totem_leap", "ACT_DOTA_OVERRIDE_ABILITY_2", 30, false),
            ("pounce", "ACT_DOTA_SLARK_POUNCE", 30, false),
            ("perch", "ACT_DOTA_MK_TREE_SOAR", 30, true),
            ("spring_soar", "ACT_DOTA_MK_SPRING_SOAR", 30, false),
            ("crystal_clone", "ACT_DOTA_CAST_ABILITY_4", 30, false),
        ]));
        let mut leap_keys = AIRBORNE_POSES_TABLE
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| {
                let mut cols = line.split('\t');
                let kind = cols.next()?;
                let key = cols.next()?;
                (kind == "leap").then_some(key)
            });
        let totem_key = leap_keys.next().expect("first leap entry");
        let pounce_key = leap_keys.next().expect("second leap entry");
        let primal_spring_key = "monkey_king_primal_spring";
        let crystal_clone_key = "crystal_maiden_crystal_clone";
        let anim = gemdota2_assets::AnimBindings {
            casts: vec![
                gemdota2_assets::CastAnimData {
                    ability: totem_key.into(),
                    cast: Some("ACT_DOTA_CAST_ABILITY_2".into()),
                    behavior: None,
                    channel: None,
                    gesture: None,
                    playback_millionths: 1_000_000,
                    ignores_model_scale: false,
                    points_us: vec![500_000],
                },
                gemdota2_assets::CastAnimData {
                    ability: crystal_clone_key.into(),
                    cast: Some("ACT_DOTA_CAST_ABILITY_4".into()),
                    behavior: None,
                    channel: None,
                    gesture: None,
                    playback_millionths: 1_000_000,
                    ignores_model_scale: false,
                    points_us: vec![0],
                },
            ],
            attack: gemdota2_assets::AttackAnimData::default(),
        };
        let (cast_bindings, leap_activities, attack_binding) =
            build_cooked_bindings(&graph, &anim, None);
        let rig = ActorRig {
            appearance_key: None,
            model: Link::from_digest([2; 16]),
            skin: 0,
            is_hero: true,
            scale: 1.0,
            lift: 0.0,
            bounds_height: 100.0,
            bone_count: 1,
            activities: StandardActivities::resolve(&graph),
            cast_bindings,
            leap_activities,
            attack_binding,
            attack_particles: BTreeSet::new(),
            worn: Arc::from([]),
            pick_mesh: None,
            hitboxes: None,
            wearables: Vec::new(),
            portrait: None,
            lotus_orb_slots: Vec::new(),
            graph: Arc::clone(&graph),
        };

        let mut es = crate::forms::tests::unit(1, Vec::new(), Vec::new());
        let totem_id = AbilityId::from_key(totem_key).expect("totem key");
        let pounce_id = AbilityId::from_key(pounce_key).expect("pounce key");
        let primal_spring_id = AbilityId::from_key(primal_spring_key).expect("primal spring key");
        let crystal_clone_id = AbilityId::from_key(crystal_clone_key).expect("crystal clone key");
        let cyclone_id = dotaoss_core::EFFECTS
            .iter()
            .find(|e| dotaoss_core::lifts_as_cyclone(e.id))
            .expect("cyclone effect")
            .id;
        let flail_act = graph.activity("ACT_DOTA_FLAIL");
        let totem_forced = ForcedView {
            phase: ForcedPhase::Airborne,
            height: Fixed::from_int(520),
            inflictor: Some(Inflictor::Ability(totem_id)),
        };
        es.statuses.bits |= StatusFlags::STUNNED;
        assert_eq!(voluntary_leap_ability(&es, totem_forced), Some(totem_id));
        assert_eq!(
            resolve_leap_activity(&rig, totem_id),
            graph.activity("ACT_DOTA_OVERRIDE_ABILITY_2")
        );
        assert_eq!(
            resolve_leap_activity(&rig, pounce_id),
            graph.activity("ACT_DOTA_SLARK_POUNCE")
        );

        // Primal Spring and Crystal Clone have no self-applied flight effect during their
        // ForcedPhase::Airborne hop and must both be recognized as voluntary leaps without
        // falling back to ACT_DOTA_FLAIL.
        let primal_spring_forced = ForcedView {
            phase: ForcedPhase::Airborne,
            height: Fixed::from_int(180),
            inflictor: Some(Inflictor::Ability(primal_spring_id)),
        };
        let crystal_clone_forced = ForcedView {
            phase: ForcedPhase::Airborne,
            height: Fixed::from_int(50),
            inflictor: Some(Inflictor::Ability(crystal_clone_id)),
        };
        assert_eq!(
            voluntary_leap_ability(&es, primal_spring_forced),
            Some(primal_spring_id),
            "Primal Spring must be treated as a voluntary leap, not a flail"
        );
        let spring_act = resolve_leap_activity(&rig, primal_spring_id);
        assert_eq!(spring_act, graph.activity("ACT_DOTA_MK_SPRING_SOAR"));
        assert_ne!(spring_act, flail_act);

        let cm = crate::forms::tests::unit(2, Vec::new(), Vec::new());
        assert_eq!(
            voluntary_leap_ability(&cm, crystal_clone_forced),
            Some(crystal_clone_id),
            "Crystal Clone must be treated as a voluntary leap, not a flail"
        );
        let clone_act = resolve_leap_activity(&rig, crystal_clone_id);
        assert_eq!(clone_act, graph.activity("ACT_DOTA_CAST_ABILITY_4"));
        assert_ne!(clone_act, flail_act);

        let cyclone_forced = ForcedView {
            phase: ForcedPhase::Airborne,
            height: Fixed::from_int(250),
            inflictor: None,
        };
        es.effects.push(EffectView {
            key: 0,
            id: cyclone_id,
            caster: None,
            inflictor: None,
            stacks: None,
            time: Some(dotaoss_proto::CooldownView {
                left: dotaoss_proto::Ticks::new(60),
                total: dotaoss_proto::Ticks::new(75),
            }),
            effective_controls: 0,
        });
        assert!(voluntary_leap_ability(&es, cyclone_forced).is_none());
        assert!(voluntary_leap_ability(&es, totem_forced).is_none());
        assert_eq!(
            rig.activities.perch,
            graph.activity("ACT_DOTA_MK_TREE_SOAR")
        );
    }

    #[test]
    fn wgsl_qmul_i_matches_exact_i64_floor_division_across_signs() {
        let samples: &[i32] = &[
            0,
            1,
            -1,
            65536,
            -65536,
            32768,
            -32768,
            123_456,
            -987_654,
            10_000 * 65536,
            -10_000 * 65536,
            0x0123_4567,
            -0x0123_4567,
        ];
        for &a in samples {
            for &b in samples {
                let exact = (i64::from(a) * i64::from(b)) >> 16;
                if (i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(&exact) {
                    assert_eq!(
                        wgsl_qmul_i(a, b),
                        exact as i32,
                        "wgsl_qmul_i({a}, {b}) mismatch vs exact i64 >> 16"
                    );
                }
            }
        }
    }

    #[test]
    fn airborne_poses_and_hero_mimic_error_with_file_and_line_on_malformed_rows() {
        let bad_kind = parse_airborne_poses("# header\nunknown_kind\tfoo\t-\n")
            .err()
            .expect("unknown airborne kind must error");
        assert_eq!(bad_kind.file, "airborne_poses.tsv");
        assert_eq!(bad_kind.line, 2);
        assert!(bad_kind.to_string().contains("airborne_poses.tsv:2:"));

        let short_airborne = parse_airborne_poses("leap\tfoo\n")
            .err()
            .expect("short airborne row must error");
        assert_eq!(short_airborne.line, 1);

        let bad_mimic = parse_hero_mimic("# header\neffect\tno_such_effect_key\n")
            .err()
            .expect("unknown mimic effect must error");
        assert_eq!(bad_mimic.file, "hero_mimic.tsv");
        assert_eq!(bad_mimic.line, 2);
        assert!(bad_mimic.to_string().contains("hero_mimic.tsv:2:"));

        let short_mimic = parse_hero_mimic("effect\n")
            .err()
            .expect("short mimic row must error");
        assert_eq!(short_mimic.line, 1);
    }

    #[test]
    fn extract_lotus_orb_slots_reads_lod0_mango_meshes_without_bone_fallback() {
        use gemdota2_assets::{
            BulkSlice,
            model::{Bone, Mesh, Positions, VertexBuffer},
        };

        let bones: Vec<Bone> = ["A", "B", "C", "D", "E", "F"]
            .into_iter()
            .enumerate()
            .map(|(i, letter)| Bone {
                name: format!("consumable{letter}_0"),
                parent: None,
                position: [191.0, i as f32, 36.1],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: 1.0,
                flags: 0,
            })
            .collect();
        let meshes: Vec<Mesh> = LOTUS_POOL_ORB_MESH_NAMES
            .iter()
            .enumerate()
            .map(|(i, &name)| {
                let x = (192 + i as i32) << 16;
                let y = (i as i32 * 10) << 16;
                let z_lo = 122_i32 << 16;
                let z_hi = 150_i32 << 16;
                Mesh {
                    name: name.to_owned(),
                    lod_mask: 1u64 << 0,
                    group_mask: 1u64 << (i + 1),
                    bindings: Vec::new(),
                    buffers: vec![VertexBuffer {
                        positions: Positions::Compact(BulkSlice::from_slice(&[
                            [x, y, z_lo],
                            [x, y, z_hi],
                        ])),
                        normals: BulkSlice::empty(),
                        tangents: BulkSlice::empty(),
                        attributes: Vec::new(),
                        skin: BulkSlice::empty(),
                        secondary: BulkSlice::empty(),
                    }],
                    primitives: Vec::new(),
                    hitboxes: Vec::new(),
                    face: None,
                }
            })
            .collect();
        let mut model = Model {
            source: None,
            bones,
            attachments: Vec::new(),
            groups: Vec::new(),
            default_mask: 1,
            skins: Vec::new(),
            switch_distances: Vec::new(),
            meshes,
            cloth: None,
        };

        let slots = extract_lotus_orb_slots(&model);
        assert_eq!(slots.len(), 6);
        for (i, slot) in slots.iter().enumerate() {
            assert!((slot[0] - (192 + i) as f32).abs() < 0.01);
            assert!((slot[1] - (i * 10) as f32).abs() < 0.01);
            assert!((slot[2] - 122.0).abs() < 0.01);
        }

        // Once vertex bulk is released, extraction must return empty rather than silently
        // falling back to stem-root bones at z = 36.1.
        let _ = model.release_blobs();
        assert!(extract_lotus_orb_slots(&model).is_empty());
    }
}
