//! What answers the clicks of whoever plays: rings about units, arrows and flags on the ground.
use super::{
    CUT, ControlPoints, CpIndex, EffectBinding, EffectStage, FxEffectId, FxStart, FxVec3,
    LiveEffect, Quat, Run, SelectionRingInputs, is_unit_friendly, root_of, set_points, world_pos,
};
use crate::{cast::AttachmentPose, world_overlay};
use dotaoss_core::{CastFlags, OrderClass};
use dotaoss_proto::{EntityId, RecordedOrder, Target, UnitKind, UnitView, Vec2};
use gemdota_assets::constants::{
    CLICK_ATTACK_CP1, CLICK_ATTACK_PARTICLE, CLICK_DIRECTION_PARTICLE, CLICK_HEAD_START,
    CLICK_MOVE_CP1, CLICK_MOVE_PARTICLE, SELECTION_CLICKED_UNIT_PARTICLE, SELECTION_RING_CP2_ALPHA,
    SELECTION_RING_CP2_NON_HERO_FLAG, SELECTION_RING_HIT_PARTICLE, SELECTION_RING_HOVER_ALLY_CP1,
    SELECTION_RING_HOVER_ENEMY_CP1, SELECTION_UNIT_PARTICLE,
};
use gemdota_engine::api::{
    Action, GameTime, Input, MatchSnapshot, OrderRules, TerrainGrid, WorldFrame, WorldPoint,
};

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
}

impl ClickFlashKind {
    fn systems(self) -> &'static [&'static str] {
        match self {
            Self::Select => &[SELECTION_UNIT_PARTICLE],
            Self::UnitOrder => &[SELECTION_CLICKED_UNIT_PARTICLE, SELECTION_RING_HIT_PARTICLE],
            Self::Move => &[CLICK_MOVE_PARTICLE],
            Self::Direction => &[CLICK_DIRECTION_PARTICLE],
            Self::Attack => &[CLICK_ATTACK_PARTICLE],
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClickFlash {
    /// What is shown and where, if it points at anything.
    mark: Option<(ClickFlashKind, Spot)>,
    turn: Turn,
    /// Who does as told.
    units: Vec<EntityId>,
}

impl ClickFlash {
    pub fn selection(unit: EntityId) -> Self {
        Self {
            mark: Some((ClickFlashKind::Select, Spot::Unit(unit))),
            turn: Turn::Beside,
            units: Vec::new(),
        }
    }

    /// The answer to an order, by whom it goes to.
    pub fn order(input: &Input, snapshot: &MatchSnapshot<'_>, rules: OrderRules) -> Option<Self> {
        let (action, is_queued, is_for_all) = match input {
            Input::Play(_, action) => (*action, false, false),
            Input::PlayByAll(_, action) => (*action, false, true),
            Input::QueueOrder(_, action) => (*action, true, false),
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
        let units = whom(action, is_for_all, snapshot);
        let turn = Turn::of(action, is_queued, units.first()?);
        let is_kept = |unit: &UnitView| !is_queued && rules.hold_back(action, unit);
        let units = units.into_iter().filter(|unit| !is_kept(unit));
        Some(Self {
            mark,
            turn,
            units: units.map(|unit| unit.id).collect(),
        })
    }
}

/// Whom an order is given to, as the session has it.
fn whom<'a>(action: Action, is_for_all: bool, snapshot: &MatchSnapshot<'a>) -> Vec<&'a UnitView> {
    let (Some(frame), Some(seat)) = (&snapshot.frame, snapshot.authority.seat) else {
        return Vec::new();
    };
    let seen = |id: EntityId| Some(frame.unit(id)?.observation());
    let in_hand = if action.is_for_group() {
        snapshot.selected_units
    } else {
        snapshot.selected_unit.as_slice()
    };
    let is_told = |unit: &UnitView| {
        let is_own = unit.owner == Some(seat) && unit.kind != UnitKind::Courier;
        in_hand.contains(&unit.id) || is_for_all && action.is_for_group() && is_own
    };
    let units = frame.units().map(|unit| unit.observation());
    let units = units.filter(|unit| is_told(unit) && frame.unit_controllable_by(unit, seat));
    let units: Vec<_> = units.collect();
    if units.is_empty() {
        let hero = frame.own_hero_entity(seat).and_then(seen);
        return hero.into_iter().collect();
    }
    units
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
        self.keep_flags(scene.frame, scene.micros);
        for flash in flashes {
            if flash.turn == Turn::Instead {
                self.call_off(&flash.units, scene.micros);
            }
            if flash.turn != Turn::Beside {
                self.cut_arrows(scene.micros);
            }
            match flash.mark {
                Some((kind, Spot::Unit(unit))) => self.ring_unit(unit, kind, scene),
                Some((kind, Spot::Ground(at))) => self.mark_ground(at, kind, scene),
                None => {}
            }
            if let (Turn::After, Some((_, Spot::Ground(at)))) = (flash.turn, flash.mark) {
                self.raise_flag(at, &flash.units, scene);
            }
        }
    }

    fn cut_arrows(&mut self, micros: i64) {
        for effect in &mut self.active {
            if matches!(effect.binding, EffectBinding::GroundFlash) {
                effect.run.let_go(CUT, micros);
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

    /// Puts an arrow where an order leads.
    fn mark_ground(&mut self, at: Vec2, kind: ClickFlashKind, scene: ClickScene<'_>) {
        let color = if kind == ClickFlashKind::Attack {
            CLICK_ATTACK_CP1
        } else {
            CLICK_MOVE_CP1
        };
        let (began, points) = ground_points(at, color, scene);
        let variation = self.next_selection_id;
        for &system in kind.systems() {
            let binding = EffectBinding::GroundFlash;
            self.start_click_flash(system, began, variation, points.clone(), binding);
        }
    }

    pub(super) fn start_click_flash(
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
                held: matches!(binding, EffectBinding::Flag(_)),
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

/// The points of a mark on the ground, and since when it plays.
pub(super) fn ground_points(
    at: Vec2,
    color: [f32; 3],
    scene: ClickScene<'_>,
) -> (i64, ControlPoints) {
    let place = WorldPoint::at(at, scene.terrain.height_at(at));
    let place: FxVec3 = world_pos(place);
    let mut points = ControlPoints::default();
    points.set_transform(CpIndex::ORIGIN, place, Quat::IDENTITY);
    set_points(&mut points, &[(1, color)]);
    (scene.micros - CLICK_HEAD_START.as_micros() as i64, points)
}

#[cfg(test)]
mod tests {
    use super::{
        super::rehearsal::{self, Rehearsal},
        *,
    };
    use dotaoss_proto::{
        AbilitySlot, ItemSlot, ItemView, OwnUnitView, SlotId, StatusFlags, UnitKind,
    };
    use gemdota_engine::api::Presented;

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
    const HERO: EntityId = rehearsal::HERO;
    const WOLF: EntityId = EntityId::new(11, 0);
    const COURIER: EntityId = EntityId::new(12, 0);
    const ALLY: EntityId = EntityId::new(13, 0);

    /// A hero, what he calls, his courier and an ally.
    fn party() -> Vec<UnitView> {
        let own = SlotId::new(0);
        let unit = |id: EntityId, owner, kind| UnitView {
            id,
            owner,
            kind,
            own: Some(OwnUnitView::default()),
            ..crate::forms::tests::unit(id.index(), Vec::new(), Vec::new())
        };
        vec![
            unit(HERO, own, UnitKind::Hero),
            unit(WOLF, own, UnitKind::Summon),
            unit(COURIER, own, UnitKind::Courier),
            unit(ALLY, SlotId::new(1), UnitKind::Hero),
        ]
    }

    /// Whom an order that is given with some units in hand is taken to go to.
    fn told(
        party: Vec<UnitView>,
        in_hand: &[EntityId],
        order: impl Fn(Presented) -> Input,
    ) -> Vec<EntityId> {
        let mut world = Rehearsal::played();
        for _ in 0..2 {
            world.tick(party.clone(), Vec::new(), false);
        }
        let now = Rehearsal::time_of(2);
        let stamp = world.app.sample(now).expect("a frame").presented();
        let taken = Input::SelectGroup(stamp, in_hand.to_vec());
        world.app.push_input(now, taken).expect("units in hand");
        world.app.advance_to(now, |_| {}).expect("units in hand");
        // As players have it who changed nothing.
        let rules = OrderRules {
            keeps_teleport: true,
            ..OrderRules::default()
        };
        let flash = ClickFlash::order(&order(stamp), &world.app.snapshot(now), rules);
        flash.expect("an answer").units
    }

    #[test]
    fn an_order_goes_to_those_in_hand_and_with_control_to_all_but_the_courier() {
        let go = Action::Move(Vec2::from_ints(100, 0));
        let cast = Action::Cast(AbilitySlot::new(0).expect("a slot"), Target::None);
        let play = |action| move |stamp| Input::Play(stamp, action);
        let by_all = |action| move |stamp| Input::PlayByAll(stamp, action);
        let both = [HERO, WOLF];
        assert_eq!(told(party(), &both, play(go)), both);
        assert_eq!(told(party(), &both, play(cast)), [HERO]);
        assert_eq!(
            told(party(), &both, |stamp| Input::QueueOrder(stamp, go)),
            both
        );
        assert_eq!(told(party(), &[COURIER], play(go)), [COURIER]);
        assert_eq!(told(party(), &[COURIER], play(Action::Stop)), [COURIER]);
        // Nobody obeys who is not one's own.
        assert_eq!(told(party(), &[ALLY], play(go)), [HERO]);
        assert_eq!(told(party(), &[HERO], by_all(go)), both);
        assert_eq!(told(party(), &[COURIER], by_all(go)), [HERO, WOLF, COURIER]);
        assert_eq!(told(party(), &[WOLF], by_all(cast)), [WOLF]);
    }

    /// The session gives it no order then but Stop and Hold, unless that waits.
    #[test]
    fn who_teleports_on_is_not_told_to_go() {
        let go = Action::Move(Vec2::from_ints(100, 0));
        let mut party = party();
        party[0].statuses.bits |= StatusFlags::CHANNELLING;
        party[0].set_active_item(Some(ItemSlot::TOWN_PORTAL));
        let told = |order: fn(Presented, Action) -> Input, action| {
            told(party.clone(), &[HERO, WOLF], |stamp| order(stamp, action))
        };
        assert_eq!(told(Input::Play, go), [WOLF]);
        assert_eq!(told(Input::Play, Action::Stop), [HERO, WOLF]);
        assert_eq!(told(Input::QueueOrder, go), [HERO, WOLF]);
    }
}
