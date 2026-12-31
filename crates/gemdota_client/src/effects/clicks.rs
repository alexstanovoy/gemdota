//! What answers the clicks of whoever plays: rings about units, arrows and flags on the ground.
use super::{
    CUT, ControlPoints, CpIndex, EffectBinding, EffectStage, FADE, FxEffectId, FxStart, FxVec3,
    LiveEffect, Quat, Run, SelectionRingInputs, is_unit_friendly, missile::pace_of, root_of,
    set_points, world_pos,
};
use crate::{cast::AttachmentPose, world_overlay};
use dotaoss_core::{CastFlags, OrderClass};
use dotaoss_proto::{
    AttackTarget, EntityId, NavTarget, Order, RecordedOrder, Target, UnitView, Vec2,
};
use gemdota_assets::constants::{
    CLICK_ATTACK_CP1, CLICK_ATTACK_PARTICLE, CLICK_DIRECTION_PARTICLE, CLICK_HEAD_START,
    CLICK_MOVE_CP1, CLICK_MOVE_PARTICLE, CLICK_WAYPOINT_PARTICLE, SELECTION_CLICKED_UNIT_PARTICLE,
    SELECTION_RING_CP2_ALPHA, SELECTION_RING_CP2_NON_HERO_FLAG, SELECTION_RING_HIT_PARTICLE,
    SELECTION_RING_HOVER_ALLY_CP1, SELECTION_RING_HOVER_ENEMY_CP1, SELECTION_UNIT_PARTICLE,
};
use gemdota_engine::api::{Action, GameTime, Input, TerrainGrid, WorldFrame, WorldPoint};

/// How long a flag takes to come up in full. The game has it fade from there on.
pub(super) const FLAG_RISES_MICROS: i64 = 1_000_000;
/// How near its flag a unit has come to where it was sent, along an axis.
const REACHED: f32 = 64.0;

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
    /// Where an order that waits for those before it leads this unit.
    Waypoint(EntityId),
}

impl ClickFlashKind {
    fn systems(self) -> &'static [&'static str] {
        match self {
            Self::Select => &[SELECTION_UNIT_PARTICLE],
            Self::UnitOrder => &[SELECTION_CLICKED_UNIT_PARTICLE, SELECTION_RING_HIT_PARTICLE],
            Self::Move => &[CLICK_MOVE_PARTICLE],
            Self::Direction => &[CLICK_DIRECTION_PARTICLE],
            Self::Attack => &[CLICK_ATTACK_PARTICLE],
            Self::Waypoint(_) => &[CLICK_WAYPOINT_PARTICLE],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Unit(EntityId),
    Ground(Vec2),
}

/// What a click does to all that its unit has been told before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    /// Nothing: it orders nothing, or something that goes off beside the rest.
    Beside,
    /// It waits for the rest.
    After,
    /// It takes the place of the rest.
    Instead,
}

impl Turn {
    /// By the rules of the match.
    fn of(action: Action, is_queued: bool, unit: &UnitView) -> Self {
        let Ok(RecordedOrder::Unit { order, .. }) = action.order() else {
            return Self::Beside;
        };
        match OrderClass::observed(unit, &order) {
            OrderClass::Bodiless => Self::Beside,
            _ if is_queued => Self::After,
            OrderClass::Cast(CastFlags {
                immediate: true, ..
            }) => Self::Beside,
            _ => Self::Instead,
        }
    }
}

/// A click that is yet to be answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClickFlash {
    /// What is shown and where, if it points at anything.
    mark: Option<(ClickFlashKind, Spot)>,
    turn: Turn,
    /// Who is selected, or does as told.
    unit: EntityId,
}

impl ClickFlash {
    pub fn selection(unit: EntityId) -> Self {
        Self {
            mark: Some((ClickFlashKind::Select, Spot::Unit(unit))),
            turn: Turn::Beside,
            unit,
        }
    }

    /// The answer to an order that `unit` obeys.
    pub fn order(input: &Input, unit: &UnitView) -> Option<Self> {
        let (action, is_queued) = match input {
            Input::Play(_, action) | Input::PlayByAll(_, action) => (*action, false),
            Input::QueueOrder(_, action) => (*action, true),
            _ => return None,
        };
        let mark = match action {
            Action::Attack(Target::Unit(unit) | Target::VectorUnit { unit, .. })
            | Action::Follow(unit)
            | Action::Cast(_, Target::Unit(unit) | Target::VectorUnit { unit, .. })
            | Action::Use(_, Target::Unit(unit) | Target::VectorUnit { unit, .. })
            | Action::Put(_, Target::Unit(unit) | Target::VectorUnit { unit, .. }) => {
                Some((ClickFlashKind::UnitOrder, Spot::Unit(unit)))
            }
            Action::Move(at) | Action::Patrol(at) => Some((ClickFlashKind::Move, Spot::Ground(at))),
            Action::MoveDirection(at) => Some((ClickFlashKind::Direction, Spot::Ground(at))),
            Action::Attack(Target::Pos(at)) => Some((ClickFlashKind::Attack, Spot::Ground(at))),
            _ => None,
        };
        Some(Self {
            mark,
            turn: Turn::of(action, is_queued, unit),
            unit: unit.id,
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

    /// Shows what was clicked since the last frame, and keeps the flags of orders that still wait.
    pub(super) fn answer_clicks(&mut self, flashes: &[ClickFlash], scene: ClickScene<'_>) {
        for effect in &mut self.active {
            if let EffectBinding::GroundFlash(ClickFlashKind::Waypoint(unit)) = effect.binding {
                effect.keep_flag(unit, scene.frame, scene.micros);
            }
        }
        let is_flag = |kind| matches!(kind, ClickFlashKind::Waypoint(_));
        for flash in flashes {
            if flash.turn == Turn::Instead {
                self.let_go_of_marks(FADE, scene.micros, is_flag);
            }
            if flash.turn != Turn::Beside {
                self.let_go_of_marks(CUT, scene.micros, |kind| !is_flag(kind));
            }
            match flash.mark {
                Some((kind, Spot::Unit(unit))) => self.ring_unit(unit, kind, scene),
                Some((kind, Spot::Ground(at))) => self.mark_ground(at, kind, scene),
                None => {}
            }
            if let (Turn::After, Some((_, Spot::Ground(at)))) = (flash.turn, flash.mark) {
                self.mark_ground(at, ClickFlashKind::Waypoint(flash.unit), scene);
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

    /// Puts an arrow or a flag where an order leads.
    fn mark_ground(&mut self, at: Vec2, kind: ClickFlashKind, scene: ClickScene<'_>) {
        let height = scene.terrain.height_at(at);
        let place: FxVec3 = world_pos(WorldPoint::at(at, height));
        // The flag of an attack is as green as any.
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
        let is_flag = matches!(
            binding,
            EffectBinding::GroundFlash(ClickFlashKind::Waypoint(_))
        );
        self.push_live_effect(LiveEffect {
            ability: None,
            template: Some(system),
            start: FxStart {
                at: GameTime::from_micros(micros),
                id,
                variation,
                held: is_flag,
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

impl LiveEffect {
    #[must_use]
    pub(super) fn is_flag(&self) -> bool {
        matches!(
            self.binding,
            EffectBinding::GroundFlash(ClickFlashKind::Waypoint(_))
        )
    }

    /// Has a flag that is up stand as it is until its order is over, and only then fade. In the game
    /// it fades at once, and nothing tells where a long way leads.
    fn keep_flag(&mut self, id: EntityId, frame: &WorldFrame<'_>, micros: i64) {
        let place = self.points[CpIndex::ORIGIN].pos;
        let is_up = micros - self.start.at.micros() >= FLAG_RISES_MICROS;
        // It may pass by its flag before that is up.
        self.start.held &= match errand(id, place, frame) {
            Errand::Ahead => true,
            // The match may not have heard of it yet.
            Errand::Idle => !is_up,
            Errand::Over => false,
        };
        if !is_up {
            return;
        }
        if self.start.held {
            let came_up = self.start.at.micros() + FLAG_RISES_MICROS;
            self.run.freeze(came_up);
        } else {
            self.run.let_go(FADE, micros);
        }
    }
}

/// How it stands with an order to go somewhere.
enum Errand {
    Ahead,
    /// Its unit does nothing at all.
    Idle,
    Over,
}

fn errand(id: EntityId, place: FxVec3, frame: &WorldFrame<'_>) -> Errand {
    let unit = frame.unit(id).filter(|unit| unit.observation().hp > 0);
    let Some(unit) = unit else {
        return Errand::Over;
    };
    let is_within = |at: Vec2, reach: f32| {
        let aside = [at.x.to_f32() - place.x, at.y.to_f32() - place.y];
        aside.iter().all(|aside| aside.abs() <= reach)
    };
    let seen = unit.observation();
    let queue = seen.own.iter().flat_map(|own| &own.queue);
    let mut spots = queue.clone().filter_map(spot_of);
    if spots.any(|at| is_within(at, 1.0)) {
        Errand::Ahead
    } else if is_within(unit.position(), REACHED) {
        Errand::Over
    } else if queue.count() == 0 && seen.action.is_none() && pace_of(&unit, frame) == FxVec3::ZERO {
        Errand::Idle
    } else {
        Errand::Ahead
    }
}

/// Where on the ground an order leads.
fn spot_of(order: &Order) -> Option<Vec2> {
    match *order {
        Order::Move {
            target: NavTarget::Pos(at),
        }
        | Order::Attack {
            target: AttackTarget::Pos(at),
        }
        | Order::MoveDirection { toward: at }
        | Order::Patrol { to: at } => Some(at),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::{AbilitySlot, ItemSlot, ItemView, SlotId};

    /// Who holds a Black King Bar and a Blink Dagger.
    fn holder() -> UnitView {
        let held = ["item_black_king_bar", "item_blink"].map(|key| {
            let id = dotaoss_core::item_by_key(key).expect("an item");
            Some(ItemView {
                id,
                level: 1,
                charges: None,
                mode: None,
                aim: None,
                owner: SlotId::new(0).expect("a seat"),
                dispenser: None,
                rune: None,
                expires_in: None,
                on: None,
                own: None,
            })
        });
        UnitView {
            items: held.to_vec(),
            ..crate::forms::tests::unit(1, Vec::new(), Vec::new())
        }
    }

    #[test]
    fn an_order_takes_the_place_of_those_that_wait_unless_it_goes_off_beside_them() {
        let holder = holder();
        let slot = |index| ItemSlot::new(index).expect("a slot");
        let ability = AbilitySlot::new(0).expect("a slot");
        let (at, other) = (Vec2::from_ints(100, 0), EntityId::new(7, 0));
        for action in [
            Action::Move(at),
            Action::MoveDirection(at),
            Action::Patrol(at),
            Action::Follow(other),
            Action::Stop,
            Action::Hold,
            Action::Attack(Target::Pos(at)),
            Action::Attack(Target::Unit(other)),
            Action::Cast(ability, Target::None),
            Action::Use(slot(1), Target::Pos(at)),
            Action::Put(slot(1), Target::Pos(at)),
            Action::Take(other),
        ] {
            let turns = [false, true].map(|is_queued| Turn::of(action, is_queued, &holder));
            assert_eq!(turns, [Turn::Instead, Turn::After], "{action:?}");
        }
        let at_once = Action::Use(slot(0), Target::None);
        let turns = [false, true].map(|is_queued| Turn::of(at_once, is_queued, &holder));
        assert_eq!(turns, [Turn::Beside, Turn::After], "{at_once:?}");
        for action in [Action::Learn(ability), Action::Sell(slot(1)), Action::Glyph] {
            let turns = [false, true].map(|is_queued| Turn::of(action, is_queued, &holder));
            assert_eq!(turns, [Turn::Beside; 2], "{action:?}");
        }
    }
}
