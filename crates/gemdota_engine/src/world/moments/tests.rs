use super::*;
use crate::world::tests::test_unit;
use alloc::vec;
use dotaoss_proto::{
    AbilityId, ActionPhase, Angle, Beat, CooldownView, Fixed, ForcedPhase, ForcedView, SlotId,
    Team, Tick, Ticks, UnitActionView, UnitKind,
};

const TICK_MICROS: i64 = 100_000;

fn stomp() -> Inflictor {
    Inflictor::Ability(AbilityId(7))
}

fn id(index: u32) -> EntityId {
    EntityId::new(index, 1)
}

fn unit(index: u32) -> UnitView {
    let seat = SlotId::of::<0>();
    test_unit(
        id(index),
        UnitKind::Hero,
        Team::Radiant,
        None,
        seat,
        vec![],
        vec![],
    )
}

fn cast(caster: u32) -> EventKind {
    EventKind::AbilityCast {
        caster: id(caster),
        ability: AbilityId(7),
        point: None,
        aim_end: None,
        target: None,
        facing: None,
        level: None,
        audience: None,
    }
}

/// What happened to unit 1 and unit 2 over these ticks, each with the units in view and what is
/// told on it.
fn moments(ticks: Vec<(Vec<UnitView>, Vec<EventKind>)>) -> [Vec<(Moment, i64)>; 2] {
    let moments = recorded(ticks);
    [1, 2].map(|index| moments.of(id(index)).collect())
}

fn recorded(ticks: Vec<(Vec<UnitView>, Vec<EventKind>)>) -> Moments {
    let rate = TickRate::new(10).expect("a rate");
    let mut moments = Moments::default();
    let mut before: Option<WorldView> = None;
    for (tick, (units, events)) in (0..).zip(ticks) {
        let view = WorldView {
            tick: Tick::new(tick),
            units,
            ..WorldView::default()
        };
        let now = i64::from(tick) * TICK_MICROS;
        moments.record(before.as_ref(), &view, &events, now, rate);
        before = Some(view);
    }
    moments
}

/// An effect that is so many ticks old, of so many that it lasts.
fn effect(key: u32, stacks: Option<u32>, age: Option<[u32; 2]>) -> EffectView {
    EffectView {
        key,
        id: EffectId(5),
        time: age.map(|[age, total]| CooldownView {
            left: Ticks::new(total - age),
            total: Ticks::new(total),
        }),
        stacks,
        caster: Some(id(2)),
        inflictor: Some(stomp()),
        effective_controls: 0,
    }
}

/// How the effects on unit 1 change over ticks on which it has these, or is not in view: how many
/// it held before and after, and on which tick.
fn changes(ticks: Vec<Option<Vec<EffectView>>>) -> Vec<(Option<u32>, Option<u32>, i64)> {
    let ticks = ticks.into_iter().map(|effects| {
        let unit = effects.map(|effects| UnitView { effects, ..unit(1) });
        (unit.into_iter().collect(), vec![])
    });
    let moments = recorded(ticks.collect());
    let told = moments.changes().map(|(unit, change, at)| {
        assert_eq!((unit, change.effect), (id(1), EffectId(5)));
        assert_eq!(change.inflictor, Some(stomp()));
        (change.before, change.after, at / TICK_MICROS)
    });
    told.collect()
}

#[test]
fn an_effect_that_comes_grows_and_goes_is_told_of_each_time() {
    let told = changes(vec![
        Some(vec![]),
        Some(vec![effect(1, None, Some([0, 9]))]),
        Some(vec![
            effect(1, None, Some([1, 9])),
            effect(2, Some(1), None),
        ]),
        Some(vec![effect(2, Some(3), None)]),
    ]);
    let expected = [
        (None, Some(0), 1),
        (None, Some(1), 2),
        (Some(0), None, 3),
        (Some(1), Some(3), 3),
    ];
    assert_eq!(told, expected);
}

#[test]
fn an_effect_that_lasts_anew_has_not_changed() {
    let told = changes(vec![
        Some(vec![effect(1, None, None)]),
        Some(vec![effect(1, None, Some([0, 9]))]),
        Some(vec![effect(1, None, Some([0, 9]))]),
    ]);
    assert_eq!(told, []);
}

/// So it is after a jump, and when a unit steps out of the fog.
#[test]
fn an_effect_seen_for_the_first_time_began_when_its_clock_says() {
    let aged = |age| vec![effect(1, None, Some([age, 90])), effect(2, None, None)];
    assert_eq!(changes(vec![Some(aged(3))]), [(None, Some(0), -3)]);
    let out_of_the_fog = changes(vec![None, None, None, Some(aged(2))]);
    assert_eq!(out_of_the_fog, [(None, Some(0), 1)]);
    assert_eq!(changes(vec![Some(aged(51))]), []);
}

#[test]
fn what_has_no_clock_is_new_on_a_new_unit_if_it_follows_a_cast() {
    let image = || UnitView {
        effects: vec![effect(1, None, None)],
        ..unit(1)
    };
    let told = |events| {
        let ticks = vec![(vec![], vec![]), (vec![], events), (vec![image()], vec![])];
        let moments = recorded(ticks);
        let told = moments.changes().map(|(.., at)| at / TICK_MICROS);
        told.collect::<Vec<_>>()
    };
    assert_eq!(told(vec![cast(2)]), [2]);
    assert!(told(vec![]).is_empty());
}

/// Between trees one is in and out of sight, and wears the same all the while.
#[test]
fn who_comes_back_out_of_the_fog_has_gained_nothing_again() {
    let seen = |age| Some(vec![effect(1, None, Some([age, 90]))]);
    let told = changes(vec![
        Some(vec![]),
        seen(0),
        None,
        seen(2),
        None,
        None,
        seen(5),
        seen(6),
    ]);
    assert_eq!(told, [(None, Some(0), 1)]);
    // So it is told to who jumps to that tick.
    assert_eq!(
        changes(vec![None, None, None, None, None, None, seen(5)]),
        told
    );
}

#[test]
fn what_was_lost_in_the_fog_is_told_of_no_more() {
    let wears = Some(vec![effect(1, None, Some([0, 90]))]);
    assert_eq!(changes(vec![Some(vec![]), wears.clone(), None]).len(), 1);
    let told = changes(vec![Some(vec![]), wears, None, Some(vec![])]);
    assert!(told.is_empty(), "{told:?}");
}

fn death(unit: u32) -> EventKind {
    EventKind::Died {
        unit: id(unit),
        killer: None,
        denied: false,
        assists: 0,
        credited_hero: None,
        pose: None,
        audience: None,
    }
}

/// Its death takes a unit out of the view at once.
#[test]
fn who_dies_loses_all_that_was_on_it_and_who_goes_out_of_sight_does_not() {
    let gone = |events: Vec<EventKind>| {
        let effects = vec![effect(1, Some(3), None), effect(2, None, Some([1, 90]))];
        let worn = UnitView { effects, ..unit(1) };
        let ticks = vec![(vec![worn], vec![]), (vec![], events)];
        let told = recorded(ticks);
        let told = told
            .changes()
            .filter(|(_, change, _)| change.after.is_none());
        let told = told.map(|(unit, change, at)| (unit, change.before, at / TICK_MICROS));
        told.collect::<Vec<_>>()
    };
    assert_eq!(gone(vec![]), []);
    assert_eq!(gone(vec![death(2)]), []);
    let all = [(id(1), Some(3), 1), (id(1), Some(0), 1)];
    assert_eq!(gone(vec![death(1)]), all);
    assert_eq!(
        gone(vec![death(1), death(1)]),
        all,
        "one death is told twice"
    );
}

/// Unit 1 on ticks on which it is up or not, by its place along an axis.
fn way(ticks: &[(i32, bool)]) -> Vec<(i32, u16)> {
    let mut moments = Moments::default();
    for (tick, &(x, is_up)) in ticks.iter().enumerate() {
        let mut unit = unit(1);
        unit.pos.x = Fixed { raw: x };
        unit.facing = Angle { brads: tick as u16 };
        let view = WorldView {
            units: vec![unit],
            ..WorldView::default()
        };
        moments.follow(&view, |_| is_up);
    }
    let way = moments.way(id(1)).iter();
    way.map(|spot| (spot.xy[0], spot.facing)).collect()
}

#[test]
fn the_way_of_a_unit_begins_once_it_is_up_and_goes_on_as_it_moves() {
    let ticks = [(1, false), (2, true), (2, true), (5, true), (7, true)];
    assert_eq!(way(&ticks), [(2, 1), (5, 3), (7, 4)]);
    assert_eq!(way(&[(1, true), (2, false)]), []);
}

#[test]
fn a_way_without_an_end_is_told_from_where_it_began_with_ever_fewer_spots() {
    let last = MAX_WAY as i32 * 3;
    let ticks: Vec<_> = (0..=last).map(|x| (x, true)).collect();
    let way = way(&ticks);
    assert!(way.len() <= MAX_WAY);
    let ends = [way.first(), way.last()].map(|spot| spot.map(|&(x, _)| x));
    assert_eq!(ends, [Some(0), Some(last)]);
    let steps: Vec<_> = way
        .windows(2)
        .map(|spots| spots[1].0 - spots[0].0)
        .collect();
    assert!(steps.is_sorted_by(|old, new| old >= new), "{steps:?}");
    assert!(steps[0] <= 32, "no part of it is left out: {steps:?}");
}

#[test]
fn a_change_is_kept_for_five_seconds() {
    let after = |ticks| {
        let mut told = vec![Some(vec![]), Some(vec![effect(1, None, None)])];
        told.extend(core::iter::repeat_n(
            Some(vec![effect(1, None, None)]),
            ticks,
        ));
        changes(told).len()
    };
    assert_eq!([after(50), after(51)], [1, 0]);
}

fn acting(phase: ActionPhase, since: u32) -> UnitView {
    UnitView {
        action: Some(UnitActionView {
            began: Tick::new(since),
            phase,
            phase_zero: Beat::at(Tick::new(since)),
            inflictor: Some(stomp()),
        }),
        ..unit(1)
    }
}

#[test]
fn a_cast_tells_when_its_windup_began() {
    let winds_up = || (vec![acting(ActionPhase::CastPoint, 0)], vec![]);
    let [own, _] = moments(vec![winds_up(), winds_up(), (vec![unit(1)], vec![cast(1)])]);
    let expected = [
        (Moment::WoundUp(stomp()), 0),
        (Moment::Cast(stomp()), 2 * TICK_MICROS),
    ];
    assert_eq!(own, expected);
}

#[test]
fn a_windup_without_a_cast_is_broken_off() {
    let [own, _] = moments(vec![
        (vec![acting(ActionPhase::CastPoint, 0)], vec![]),
        (vec![unit(1)], vec![]),
    ]);
    assert_eq!(own, [(Moment::BrokeOff(stomp()), TICK_MICROS)]);
}

#[test]
fn a_channel_ends_and_what_it_was_for_has_put_its_caster_elsewhere() {
    let put = EventKind::PositionDiscontinuity {
        entity: id(1),
        from: None,
        to: None,
        cause: dotaoss_proto::RelocationCause::Teleport,
        inflictor: Some(stomp()),
    };
    let ends = |events| {
        let channel = (vec![acting(ActionPhase::Channel, 0)], vec![]);
        let [own, _] = moments(vec![channel, (vec![unit(1)], events)]);
        own
    };
    let done = (Moment::Channelled(stomp()), TICK_MICROS);
    assert_eq!(ends(vec![]), [done]);
    assert_eq!(
        ends(vec![put]),
        [(Moment::Arrived(stomp()), TICK_MICROS), done]
    );
}

#[test]
fn who_was_carried_arrives_as_that_ends_and_an_effect_is_lost_with_its_last() {
    let carried = UnitView {
        forced: Some(ForcedView {
            phase: ForcedPhase::Pushed,
            height: Fixed::ZERO,
            inflictor: Some(stomp()),
        }),
        effects: vec![effect(1, None, None), effect(2, None, None)],
        ..unit(1)
    };
    let still_worn = UnitView {
        effects: vec![effect(2, None, None)],
        ..unit(1)
    };
    let ticks = [carried, still_worn, unit(1)].map(|unit| (vec![unit], vec![]));
    let [own, _] = moments(ticks.to_vec());
    let expected = [
        (Moment::Arrived(stomp()), TICK_MICROS),
        (Moment::Lost(EffectId(5)), 2 * TICK_MICROS),
    ];
    assert_eq!(own, expected);
}

#[test]
fn what_has_no_clock_is_told_of_as_it_comes_and_not_as_it_comes_into_view() {
    let worn = |effects| UnitView { effects, ..unit(1) };
    let untimed = |key| effect(key, None, None);
    let gained = |ticks: Vec<(Vec<UnitView>, Vec<EventKind>)>| {
        let [own, _] = moments(ticks);
        let own = own
            .into_iter()
            .filter(|(moment, _)| *moment == Moment::Gained(EffectId(5)));
        own.map(|(_, at)| at / TICK_MICROS).collect::<Vec<_>>()
    };
    let seen = |effects| (vec![worn(effects)], vec![]);
    let one_by_one = gained(vec![
        seen(vec![]),
        seen(vec![untimed(1)]),
        seen(vec![untimed(1), untimed(2)]),
        seen(vec![untimed(2), effect(3, None, Some([0, 9]))]),
    ]);
    assert_eq!(one_by_one, [1, 2]);
    let from_the_first = gained(vec![seen(vec![untimed(1)]), seen(vec![untimed(1)])]);
    assert!(from_the_first.is_empty(), "{from_the_first:?}");
    let into_view = |events| {
        let comes = (vec![worn(vec![untimed(1)])], events);
        gained(vec![(vec![], vec![]), comes])
    };
    assert!(into_view(vec![]).is_empty());
    assert_eq!(into_view(vec![cast(2)]), [1]);
}

#[test]
fn a_unit_out_of_the_fog_was_not_just_summoned() {
    let ward = || UnitView {
        summoned_by: Some(stomp()),
        ..unit(2)
    };
    let seen = |events| {
        let [_, ward] = moments(vec![
            (vec![unit(1)], vec![]),
            (vec![unit(1), ward()], events),
        ]);
        ward
    };
    assert_eq!(seen(vec![]), []);
    assert_eq!(
        seen(vec![cast(1)]),
        [(Moment::Summoned(stomp()), TICK_MICROS)]
    );
}

#[test]
fn a_moment_is_kept_for_two_seconds() {
    let after = |ticks: usize| {
        let quiet = (vec![unit(1)], vec![]);
        let mut told = vec![(vec![unit(1)], vec![cast(1)])];
        told.extend(core::iter::repeat_n(quiet, ticks));
        let [own, _] = moments(told);
        own.len()
    };
    assert_eq!([after(20), after(21)], [1, 0]);
}

/// Every frame holds on to what was known on its tick.
#[test]
fn a_tick_on_which_nothing_happens_copies_nothing() {
    let view = |tick, x| {
        let mut unit = UnitView {
            effects: vec![effect(1, None, Some([tick, 90]))],
            ..unit(1)
        };
        unit.pos.x = Fixed { raw: x };
        WorldView {
            tick: Tick::new(tick),
            units: vec![unit],
            ..WorldView::default()
        }
    };
    let rate = TickRate::new(10).expect("a rate");
    let mut moments = Moments::default();
    let mut step = |[before, now]: [(u32, i32); 2], events: &[EventKind]| {
        let last = moments.clone();
        let [before, view] = [before, now].map(|(tick, x)| view(tick, x));
        let at = i64::from(now.0) * TICK_MICROS;
        moments.record(Some(&before), &view, events, at, rate);
        moments.follow(&view, |_| true);
        [
            Arc::ptr_eq(&last.log, &moments.log),
            Arc::ptr_eq(&last.ways, &moments.ways),
        ]
    };
    assert_eq!(step([(0, 5), (1, 5)], &[]), [true, false], "it is up");
    assert_eq!(step([(1, 5), (2, 5)], &[]), [true, true]);
    assert_eq!(step([(2, 5), (3, 5)], &[cast(1)]), [false, true]);
    assert_eq!(step([(3, 5), (4, 6)], &[]), [true, false], "it moves");
    assert_eq!(step([(4, 6), (23, 6)], &[]), [true, true]);
    let forgets = step([(23, 6), (24, 6)], &[]);
    assert_eq!(forgets, [false, true], "the cast is two seconds ago");
}

#[test]
fn two_effects_with_different_ids_and_the_same_key_are_told_apart() {
    let first = EffectView {
        id: EffectId(5),
        ..effect(1, Some(2), None)
    };
    let second = EffectView {
        id: EffectId(6),
        ..effect(1, None, None)
    };
    let ticks = vec![
        (
            vec![UnitView {
                effects: vec![first],
                ..unit(1)
            }],
            vec![],
        ),
        (
            vec![UnitView {
                effects: vec![first, second],
                ..unit(1)
            }],
            vec![],
        ),
        (
            vec![UnitView {
                effects: vec![second],
                ..unit(1)
            }],
            vec![],
        ),
    ];
    let moments = recorded(ticks);
    let changes: Vec<_> = moments
        .changes()
        .map(|(u, c, at)| (u, c.effect, c.before, c.after, at / TICK_MICROS))
        .collect();
    assert_eq!(
        changes,
        [
            (id(1), EffectId(6), None, Some(0), 1),
            (id(1), EffectId(5), Some(2), None, 2),
        ]
    );
    let acts: Vec<_> = moments
        .of(id(1))
        .map(|(m, at)| (m, at / TICK_MICROS))
        .collect();
    assert_eq!(
        acts,
        [
            (Moment::Gained(EffectId(6)), 1),
            (Moment::Lost(EffectId(5)), 2),
        ]
    );
}
