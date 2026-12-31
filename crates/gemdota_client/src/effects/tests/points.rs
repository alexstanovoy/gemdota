//! Where the points of an effect are put and how fast they are said to go, in worlds made by hand.
use super::{
    EffectStage, every_cue_fires as cues,
    rehearsal::{HERO, Rehearsal},
};
use crate::hydrate::{ParticleTree, synthetic_particle_tree};
use dotaoss_proto::{AbilityId, EntityId, EventKind, UnitView, Vec2};
use gemdota_particles::{ControlPoint, CpIndex, Vec3 as FxVec3};
use std::sync::Arc;

const ABILITY: &str = "lina_dragon_slave";

/// A match with rows of the table of effects for one ability, each the end of its system and its
/// points.
fn rehearsal(rows: &[[&str; 2]]) -> Rehearsal {
    rehearsal_of(|| synthetic_particle_tree(0, 4), rows)
}

fn rehearsal_of(tree: impl Fn() -> ParticleTree, rows: &[[&str; 2]]) -> Rehearsal {
    let mut stage = EffectStage::default();
    for (number, [end, points]) in rows.iter().enumerate() {
        let system = "particles/a.vpcf";
        let fields = ["cast", ABILITY, ABILITY, system, end, points, "code"];
        cues::bind(&mut stage, number as u64, &fields, tree());
    }
    Rehearsal::of(stage)
}

/// Goes on by a tick with a caster at so much along the X axis, if one is in view.
fn tick(world: &mut Rehearsal, caster: Option<i32>, events: Vec<EventKind>) {
    let units = caster.into_iter().map(|x| UnitView {
        id: HERO,
        pos: Vec2::from_ints(x, 500),
        ..crate::forms::tests::unit(HERO.index(), Vec::new(), Vec::new())
    });
    world.tick(units.collect(), events, false);
}

/// The points 0 and 1 of every effect on the frame of a tick, of which the next is known.
fn points_at(world: &mut Rehearsal, tick: u32) -> Vec<[ControlPoint; 2]> {
    world.show(tick, Vec2::ZERO);
    let points = world.stage.active.iter().map(|effect| {
        [0, 1].map(|index| effect.points[CpIndex::new(index).expect("a point")].clone())
    });
    points.collect()
}

fn cast_at(point: Vec2) -> EventKind {
    EventKind::AbilityCast {
        caster: HERO,
        ability: AbilityId::from_key(ABILITY).expect("an ability"),
        point: Some(point),
        aim_end: None,
        target: None,
        facing: None,
        level: Some(1),
        audience: None,
    }
}

#[test]
fn only_a_point_that_follows_a_unit_goes_as_fast_as_the_unit() {
    let mut world = rehearsal(&[
        ["out", "0=still:caster 1=caster"],
        // The middle is with the caster where the row does not say so, and stays there.
        ["out", "1=caster"],
    ]);
    tick(
        &mut world,
        Some(0),
        vec![cast_at(Vec2::from_ints(900, 500))],
    );
    for x in [10, 20, 30, 30, 30] {
        tick(&mut world, Some(x), Vec::new());
    }
    let speeds = |points: Vec<[ControlPoint; 2]>| {
        let speeds = points.iter().map(|points| {
            let along = points.each_ref().map(|point| point.entity_velocity.x);
            along.map(|along| along.round() as i32)
        });
        speeds.collect::<Vec<_>>()
    };
    let on_cast = speeds(points_at(&mut world, 1));
    let later = speeds(points_at(&mut world, 2));
    let at_rest = speeds(points_at(&mut world, 5));
    assert_eq!(on_cast, [[0, 300]; 2]);
    assert_eq!(later, [[0, 300]; 2]);
    assert_eq!(at_rest, [[0, 0]; 2]);
}

#[test]
fn a_point_stops_where_its_unit_goes_out_of_sight() {
    let mut world = rehearsal(&[["out", "0=still:caster 1=caster"]]);
    tick(
        &mut world,
        Some(0),
        vec![cast_at(Vec2::from_ints(900, 500))],
    );
    tick(&mut world, Some(10), Vec::new());
    let seen = points_at(&mut world, 1)[0][1].entity_velocity;
    for _ in 0..2 {
        tick(&mut world, None, Vec::new());
    }
    let unseen = points_at(&mut world, 3)[0][1].entity_velocity;
    assert!(seen.x > 299.0, "{seen}");
    assert_eq!(unseen, FxVec3::ZERO);
}

#[test]
fn what_flies_sets_out_from_its_caster_and_from_nowhere_if_nobody_saw_them() {
    let flight = |blinks: bool, is_seen: bool| {
        let mut world = rehearsal(&[["after:5", "0=flown:1000"]]);
        let mut events = vec![cast_at(Vec2::from_ints(900, 500))];
        if blinks {
            events.push(EventKind::PositionDiscontinuity {
                entity: HERO,
                from: Some(Vec2::from_ints(-200, 500)),
                to: None,
                cause: dotaoss_proto::RelocationCause::Blink,
                inflictor: None,
            });
        }
        tick(&mut world, Some(0), events);
        for _ in 0..3 {
            tick(&mut world, is_seen.then_some(0), Vec::new());
        }
        let places = points_at(&mut world, 2).into_iter();
        let places: Vec<_> = places.map(|[middle, _]| middle.pos).collect();
        places
    };
    // A thirtieth of a second on its way.
    let is_at = |places: &[FxVec3], x: f32| matches!(places, [place] if (place.x - x).abs() < 2.0 && place.y == 500.0);
    let seen = flight(false, true);
    assert!(is_at(&seen, 33.3), "{seen:?}");
    let left = flight(true, false);
    assert!(is_at(&left, -166.7), "{left:?}");
    assert_eq!(flight(false, false), []);
}

/// The game has emptied dozens of systems that it starts all the same.
#[test]
fn a_system_of_which_nothing_can_be_seen_is_followed_while_it_lasts_and_never_evaluated() {
    let blank = || {
        let mut tree = synthetic_particle_tree(0, 4);
        let definition = Arc::get_mut(&mut tree.definition).expect("a tree of its own");
        definition.renderers.clear();
        tree
    };
    // How many go on and how many of them are drawn, on the cast and after a tenth of a second.
    let effects = |tree: &dyn Fn() -> ParticleTree, end: &str| {
        let mut world = rehearsal_of(tree, &[[end, "0=caster"]]);
        tick(
            &mut world,
            Some(0),
            vec![cast_at(Vec2::from_ints(900, 500))],
        );
        for _ in 0..4 {
            tick(&mut world, Some(0), Vec::new());
        }
        [1, 4].map(|tick| {
            let live = points_at(&mut world, tick).len();
            (live, world.stage.effects_to_draw().count())
        })
    };
    let full = || synthetic_particle_tree(0, 4);
    assert_eq!(effects(&full, "out"), [(1, 1); 2]);
    assert_eq!(effects(&full, "after:0.05"), [(1, 1); 2]);
    assert_eq!(effects(&blank, "out"), [(0, 0); 2]);
    assert_eq!(effects(&blank, "after:0.05"), [(1, 0), (0, 0)]);
}

#[test]
fn a_middle_that_should_be_with_an_unseen_unit_does_not_go_with_the_caster_instead() {
    let mut world = rehearsal(&[["after:5", "0=target"]]);
    let cast = EventKind::AbilityCast {
        caster: HERO,
        ability: AbilityId::from_key(ABILITY).expect("an ability"),
        point: None,
        aim_end: None,
        target: Some(Box::new(EntityId::new(77, 0))),
        facing: None,
        level: Some(1),
        audience: None,
    };
    tick(&mut world, Some(0), vec![cast]);
    for x in [10, 20] {
        tick(&mut world, Some(x), Vec::new());
    }
    let speeds = [1, 2].map(|tick| {
        let points = points_at(&mut world, tick);
        let speeds = points.iter().map(|[middle, _]| middle.entity_velocity);
        speeds.collect::<Vec<_>>()
    });
    assert_eq!(speeds, [[FxVec3::ZERO], [FxVec3::ZERO]]);
}
