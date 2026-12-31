//! What answers the clicks of whoever plays: rings about units, arrows and flags on the ground.
use super::{
    CUT, ControlPoints, CpIndex, EffectBinding, EffectStage, FADE, FxEffectId, FxStart, FxVec3,
    LiveEffect, Quat, Run, SelectionRingInputs, is_unit_friendly, root_of, set_points, world_pos,
};
use crate::{cast::AttachmentPose, world_overlay};
use dotaoss_proto::{EntityId, Target, Vec2};
use gemdota_assets::constants::{
    CLICK_ATTACK_CP1, CLICK_ATTACK_PARTICLE, CLICK_DIRECTION_PARTICLE, CLICK_HEAD_START,
    CLICK_MOVE_CP1, CLICK_MOVE_PARTICLE, CLICK_WAYPOINT_PARTICLE, SELECTION_CLICKED_UNIT_PARTICLE,
    SELECTION_RING_CP2_ALPHA, SELECTION_RING_CP2_NON_HERO_FLAG, SELECTION_RING_HIT_PARTICLE,
    SELECTION_RING_HOVER_ALLY_CP1, SELECTION_RING_HOVER_ENEMY_CP1, SELECTION_UNIT_PARTICLE,
};
use gemdota_engine::api::{Action, GameTime, Input, TerrainGrid, WorldFrame, WorldPoint};

/// What a click is answered with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClickFlashKind {
    /// A unit is selected.
    Select,
    /// A unit is what an order is about: whom to follow, to attack, to cast at or to give to.
    UnitOrder,
    /// Somewhere to go.
    Move,
    /// Somewhere to go straight, around nothing.
    Direction,
    /// Somewhere to go and attack on the way.
    Attack,
    /// Where an order that waits for those before it leads.
    Waypoint,
}

impl ClickFlashKind {
    fn systems(self) -> &'static [&'static str] {
        match self {
            Self::Select => &[SELECTION_UNIT_PARTICLE],
            Self::UnitOrder => &[SELECTION_CLICKED_UNIT_PARTICLE, SELECTION_RING_HIT_PARTICLE],
            Self::Move => &[CLICK_MOVE_PARTICLE],
            Self::Direction => &[CLICK_DIRECTION_PARTICLE],
            Self::Attack => &[CLICK_ATTACK_PARTICLE],
            Self::Waypoint => &[CLICK_WAYPOINT_PARTICLE],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Unit(EntityId),
    Ground(Vec2),
}

/// A click that is yet to be answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClickFlash {
    kind: ClickFlashKind,
    spot: Spot,
    /// It is of an order that waits for those before it.
    is_queued: bool,
}

impl ClickFlash {
    pub fn selection(unit: EntityId) -> Self {
        Self {
            kind: ClickFlashKind::Select,
            spot: Spot::Unit(unit),
            is_queued: false,
        }
    }

    /// The answer to an order, if it points at anything.
    pub fn order(input: &Input) -> Option<Self> {
        let (action, is_queued) = match input {
            Input::Play(_, action) | Input::PlayByAll(_, action) => (action, false),
            Input::QueueOrder(_, action) => (action, true),
            _ => return None,
        };
        let (kind, spot) = match *action {
            Action::Attack(Target::Unit(unit) | Target::VectorUnit { unit, .. })
            | Action::Follow(unit)
            | Action::Cast(_, Target::Unit(unit) | Target::VectorUnit { unit, .. })
            | Action::Use(_, Target::Unit(unit) | Target::VectorUnit { unit, .. })
            | Action::Put(_, Target::Unit(unit) | Target::VectorUnit { unit, .. }) => {
                (ClickFlashKind::UnitOrder, Spot::Unit(unit))
            }
            Action::Move(at) | Action::Patrol(at) => (ClickFlashKind::Move, Spot::Ground(at)),
            Action::MoveDirection(at) => (ClickFlashKind::Direction, Spot::Ground(at)),
            Action::Attack(Target::Pos(at)) => (ClickFlashKind::Attack, Spot::Ground(at)),
            _ => return None,
        };
        Some(Self {
            kind,
            spot,
            is_queued,
        })
    }
}

/// What clicks are answered in.
#[derive(Clone, Copy)]
pub(super) struct ClickScene<'a> {
    pub frame: &'a WorldFrame<'a>,
    pub terrain: &'a TerrainGrid,
    pub selection: &'a SelectionRingInputs<'a>,
    pub micros: i64,
}

impl EffectStage {
    /// Answers a click on the next frame.
    pub(crate) fn queue_click_flash(&mut self, flash: ClickFlash) {
        if !self.pending_click_flashes.contains(&flash) {
            self.pending_click_flashes.push(flash);
        }
    }

    pub(super) fn start_click_flashes(&mut self, flashes: &[ClickFlash], scene: ClickScene<'_>) {
        for flash in flashes {
            if flash.kind != ClickFlashKind::Select {
                self.let_go_of_marks(CUT, scene.micros, |kind| kind != ClickFlashKind::Waypoint);
            }
            match flash.spot {
                Spot::Unit(unit) => self.ring_unit(unit, flash.kind, scene),
                Spot::Ground(at) => self.mark_ground(at, *flash, scene),
            }
        }
    }

    fn let_go_of_marks(
        &mut self,
        actions: [super::FxAction; 2],
        micros: i64,
        is_one: impl Fn(ClickFlashKind) -> bool,
    ) {
        for effect in &mut self.active {
            if matches!(effect.binding, EffectBinding::GroundFlash(kind) if is_one(kind)) {
                effect.run.let_go(actions, micros);
            }
        }
    }

    fn ring_unit(&mut self, id: EntityId, kind: ClickFlashKind, scene: ClickScene<'_>) {
        let Some(unit) = scene.frame.unit(id) else {
            return;
        };
        let seen = unit.observation();
        if seen.hp <= 0 || !crate::cast::has_body(seen) {
            return;
        }
        let ClickScene { selection, .. } = scene;
        let radius = world_overlay::unit_ring_radius(seen, selection.combat_meta);
        let AttachmentPose { position, rotation } = root_of(&unit, scene.terrain);
        let is_friendly =
            is_unit_friendly(scene.frame, seen, selection.seat, selection.viewer_team);
        let color = if is_friendly {
            SELECTION_RING_HOVER_ALLY_CP1
        } else {
            SELECTION_RING_HOVER_ENEMY_CP1
        };
        let size = [
            radius,
            SELECTION_RING_CP2_ALPHA,
            SELECTION_RING_CP2_NON_HERO_FLAG,
        ];
        let variation = (1_u64 << 63) | (u64::from(id.generation()) << 32) | u64::from(id.index());
        for &system in kind.systems() {
            let mut points = ControlPoints::default();
            points.set_transform(CpIndex::ORIGIN, position, rotation);
            set_points(&mut points, &[(1, color), (2, size)]);
            // `clicked_unit_select_b.vpcf` aligns the sprite's normal to CP4 as it is made.
            if system == SELECTION_CLICKED_UNIT_PARTICLE
                && let Some(normal) = CpIndex::new(4)
            {
                points.set_transform(normal, position, rotation);
            }
            let binding = EffectBinding::SelectionFlash { unit_id: id };
            self.start_click_flash(system, scene.micros, variation, points, binding);
        }
    }

    /// Puts an arrow where an order leads, in place of the one before it. One that waits for others
    /// gets a flag as well, and all flags are taken down with the first that does not.
    fn mark_ground(&mut self, at: Vec2, flash: ClickFlash, scene: ClickScene<'_>) {
        let flag = flash.is_queued.then_some(ClickFlashKind::Waypoint);
        if flag.is_none() {
            self.let_go_of_marks(FADE, scene.micros, |kind| kind == ClickFlashKind::Waypoint);
        }
        let height = scene.terrain.height_at(at);
        let place: FxVec3 = world_pos(WorldPoint::at(at, height));
        for kind in std::iter::once(flash.kind).chain(flag) {
            let color = if kind == ClickFlashKind::Attack {
                CLICK_ATTACK_CP1
            } else {
                CLICK_MOVE_CP1
            };
            let mut points = ControlPoints::default();
            points.set_transform(CpIndex::ORIGIN, place, Quat::IDENTITY);
            set_points(&mut points, &[(1, color)]);
            let began = scene.micros - CLICK_HEAD_START.as_micros() as i64;
            let variation = self.next_selection_id;
            for &system in kind.systems() {
                let binding = EffectBinding::GroundFlash(kind);
                self.start_click_flash(system, began, variation, points.clone(), binding);
            }
        }
    }

    fn start_click_flash(
        &mut self,
        system: &'static str,
        micros: i64,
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
            template: Some(system),
            start: FxStart {
                at: GameTime::from_micros(micros),
                id,
                variation,
                held: false,
            },
            tree,
            launch: None,
            points,
            binding,
            last_sync_micros: Some(micros),
            run: Run::default(),
        });
    }
}
