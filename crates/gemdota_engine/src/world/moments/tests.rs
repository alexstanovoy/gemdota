use super::*;
use crate::world::tests::test_unit;
use alloc::vec;
use dotaoss_proto::{
    AbilityId, Angle, CooldownView, EffectView, Fixed, ForcedPhase, ForcedView, SlotId, Team, Tick,
    Ticks, UnitKind,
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
    [1, 2].map(|index| moments.of(id(index)).collect())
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
fn a_way_without_an_end_leaves_out_how_it_began() {
    let last = MAX_WAY as i32 * 3;
    let ticks: Vec<_> = (0..=last).map(|x| (x, true)).collect();
    let way = way(&ticks);
    assert!(way.len() <= MAX_WAY);
    assert_eq!(way.last().map(|&(x, _)| x), Some(last));
}
