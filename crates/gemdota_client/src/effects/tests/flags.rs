//! How long a flag stands where an order leads that waits for others.
use super::{
    EffectStage, FxAction,
    clicks::ClickScene,
    rehearsal::{HERO, Rehearsal, looks_on},
};
use crate::hydrate::synthetic_particle_tree;
use dotaoss_proto::{
    ActionPhase, ActivityFlags, Beat, EntityId, GameSpan, NavTarget, Order, OwnUnitView,
    StatusFlags, Tick, UnitActionView, UnitView, Vec2,
};
use gemdota_assets::constants::CLICK_WAYPOINT_PARTICLE;
use std::collections::BTreeMap;

const WOLF: EntityId = EntityId::new(11, 0);
const COURIER: EntityId = EntityId::new(12, 0);
/// Where the flag is, and somewhere far from it.
const FLAG: [i32; 2] = [500, 0];
const FAR: [i32; 2] = [-500, 0];

/// A unit that stands and does nothing.
fn unit(id: EntityId, [x, y]: [i32; 2]) -> UnitView {
    UnitView {
        id,
        pos: Vec2::from_ints(x, y),
        own: Some(OwnUnitView::default()),
        ..crate::forms::tests::unit(id.index(), Vec::new(), Vec::new())
    }
}

/// Has a unit told to go to the flag once it has done something else.
fn waits(mut unit: UnitView) -> UnitView {
    let target = NavTarget::Pos(Vec2::from_ints(FLAG[0], FLAG[1]));
    unit.own.as_mut().expect("an own unit").queue = vec![Order::Move { target }];
    unit
}

fn walks(mut unit: UnitView) -> UnitView {
    unit.activity.modifiers.bits |= ActivityFlags::MOVING;
    unit
}

/// A match with a flag that is put up on its first tick.
struct Way {
    world: Rehearsal,
    /// What the match looks like on the tick that is still to be told, as each frame needs the next.
    units: Vec<UnitView>,
}

impl Way {
    fn begin(units: Vec<UnitView>, walkers: &[EntityId]) -> Self {
        let mut stage = EffectStage::default();
        let flag = synthetic_particle_tree(0, 4);
        let flags = &mut stage.selection_defs;
        flags.insert(CLICK_WAYPOINT_PARTICLE.to_owned(), flag);
        let mut world = Rehearsal::of(stage);
        for _ in 0..2 {
            world.tick(units.clone(), Vec::new(), false);
        }
        let micros = world.show(1, Vec2::ZERO);
        let frame = world.app.sample(Rehearsal::time_of(1)).expect("a frame");
        let combat_meta = BTreeMap::new();
        let scene = ClickScene {
            frame: &frame,
            terrain: &world.terrain,
            selection: &looks_on(&combat_meta),
            micros,
        };
        let at = Vec2::from_ints(FLAG[0], FLAG[1]);
        world.stage.raise_flag(at, walkers, scene);
        Self { world, units }
    }

    /// Plays on for so many thirtieths of a second in which the units are like this.
    fn go_on(&mut self, ticks: u32, units: &[UnitView]) -> &mut Self {
        self.play(ticks, units, false)
    }

    fn play(&mut self, ticks: u32, units: &[UnitView], is_paused: bool) -> &mut Self {
        self.units = units.to_vec();
        for _ in 0..ticks {
            self.world.tick(self.units.clone(), Vec::new(), is_paused);
            self.world.show(self.world.ticks - 1, Vec2::ZERO);
        }
        self
    }

    fn stands(&self) -> bool {
        let mut flags = self.world.stage.active.iter();
        flags.any(|effect| effect.is_flag() && !effect.is_let_go())
    }
}

#[test]
fn a_flag_stands_while_its_unit_turns_round_for_it() {
    let mut way = Way::begin(vec![waits(walks(unit(HERO, FAR)))], &[HERO]);
    way.go_on(60, &[waits(walks(unit(HERO, [-900, 0])))]);
    // It has set out for the flag and first turns to it, for longer than any does.
    way.go_on(30, &[walks(unit(HERO, [-900, 0]))]);
    assert!(way.stands());
    way.go_on(30, &[walks(unit(HERO, FAR))]);
    assert!(way.stands());
    way.go_on(2, &[walks(unit(HERO, [470, 0]))]);
    assert!(!way.stands());
}

#[test]
fn a_flag_stands_through_a_pause_and_while_its_unit_is_held() {
    let mut way = Way::begin(vec![waits(walks(unit(HERO, FAR)))], &[HERO]);
    way.go_on(60, &[walks(unit(HERO, FAR))]);
    way.play(90, &[unit(HERO, FAR)], true);
    assert!(way.stands(), "paused");
    for status in [
        StatusFlags::STUNNED,
        StatusFlags::ROOTED,
        StatusFlags::FEARED,
        StatusFlags::TAUNTED,
    ] {
        let mut held = unit(HERO, FAR);
        held.statuses.bits |= status;
        way.go_on(60, &[held]);
        assert!(way.stands(), "held by {status}");
    }
    way.go_on(30, &[unit(HERO, FAR)]);
    assert!(!way.stands(), "it could go on and does not");
}

/// Between two swings it neither walks nor acts.
#[test]
fn a_flag_stands_while_its_unit_fights_on_the_way() {
    let fighter = || UnitView {
        attack_time: GameSpan::from_millis(1700),
        ..unit(HERO, FAR)
    };
    let mut way = Way::begin(vec![waits(walks(fighter()))], &[HERO]);
    way.go_on(60, &[walks(fighter())]);
    for _ in 0..4 {
        let swings = UnitView {
            action: Some(UnitActionView {
                began: Tick::new(1),
                phase: ActionPhase::AttackBackswing,
                phase_zero: Beat::new(0),
                inflictor: None,
            }),
            ..fighter()
        };
        way.go_on(15, &[swings]);
        way.go_on(36, &[fighter()]);
        assert!(way.stands());
    }
}

#[test]
fn a_flag_goes_when_its_unit_has_done_nothing_for_half_a_second_on_end() {
    let mut way = Way::begin(vec![waits(walks(unit(HERO, FAR)))], &[HERO]);
    way.go_on(60, &[walks(unit(HERO, FAR))]);
    for _ in 0..4 {
        way.go_on(12, &[unit(HERO, FAR)]);
        way.go_on(1, &[walks(unit(HERO, FAR))]);
    }
    assert!(way.stands());
    way.go_on(12, &[unit(HERO, FAR)]);
    assert!(way.stands());
    way.go_on(6, &[unit(HERO, FAR)]);
    assert!(!way.stands());
}

/// The match hears of an order later than the flag is up.
#[test]
fn a_flag_at_the_feet_of_its_unit_stands_until_that_comes_back() {
    let mut way = Way::begin(vec![walks(unit(HERO, FLAG))], &[HERO]);
    way.go_on(6, &[walks(unit(HERO, [530, 0]))]);
    way.go_on(60, &[waits(walks(unit(HERO, [900, 0])))]);
    way.go_on(60, &[walks(unit(HERO, [900, 0]))]);
    assert!(way.stands());
    way.go_on(2, &[walks(unit(HERO, [530, 0]))]);
    assert!(!way.stands());
}

#[test]
fn a_flag_goes_though_its_unit_was_there_and_on_before_it_was_up() {
    let mut way = Way::begin(vec![walks(unit(HERO, [400, 0]))], &[HERO]);
    way.go_on(6, &[walks(unit(HERO, [470, 0]))]);
    way.go_on(40, &[walks(unit(HERO, [900, 0]))]);
    assert!(!way.stands());
}

#[test]
fn a_flag_of_many_stands_until_the_last_of_them_is_there_or_told_something_else() {
    let [hero, wolf] = [HERO, WOLF].map(|id| unit(id, FAR));
    let both = [waits(walks(hero.clone())), waits(walks(wolf.clone()))];
    let begin = || {
        let mut way = Way::begin(both.to_vec(), &[HERO, WOLF]);
        way.go_on(40, &both);
        way
    };
    let mut way = begin();
    way.go_on(5, &[walks(unit(HERO, FLAG)), both[1].clone()]);
    assert!(way.stands(), "one is there");
    way.go_on(5, &[unit(HERO, FLAG), walks(unit(WOLF, FLAG))]);
    assert!(!way.stands(), "both are there");
    let mut way = begin();
    way.world.stage.call_off(&[HERO, COURIER], 2_000_000);
    way.go_on(1, &both);
    assert!(way.stands(), "one was told something else");
    way.world.stage.call_off(&[WOLF], 2_100_000);
    assert!(!way.stands(), "both were");
}

/// What evaluates effects forgets those that nobody looks at, and all once the device is lost.
#[test]
fn a_flag_that_is_evaluated_anew_is_told_to_stand_still_even_if_no_time_has_passed() {
    let units = vec![waits(walks(unit(HERO, FAR)))];
    let mut way = Way::begin(units.clone(), &[HERO]);
    way.go_on(60, &units);
    way.play(4, &units, true);
    let Rehearsal { ticks, .. } = way.world;
    let mut show = |focus| {
        let micros = way.world.show(ticks - 1, focus);
        let stage = &mut way.world.stage;
        let told = stage.take_pending_actions_at(micros);
        let stops = told
            .iter()
            .filter(|cue| cue.action == FxAction::Freeze(true));
        (stage.live_effects().count(), stops.count())
    };
    let here = Vec2::ZERO;
    let away = Vec2::from_ints(9000, 0);
    // What is left to be told from before.
    show(here);
    assert_eq!(
        [here, away, here, away, here].map(&mut show),
        [(1, 0), (0, 0), (1, 1), (0, 0), (1, 1),]
    );
    way.world.stage.evaluate_anew();
    way.world.show(ticks - 1, here);
    let told = way.world.stage.take_pending_actions_at(i64::MAX);
    let told: Vec<_> = told.into_iter().map(|cue| cue.action).collect();
    assert_eq!(told, [FxAction::Freeze(true)]);
}
