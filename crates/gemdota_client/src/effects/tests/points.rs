//! Where the points of an effect are put and how fast they are said to go, in worlds made by hand.
use super::{
    EffectStage, EffectSyncContext, MapView, SelectionRingInputs, every_cue_fires as cues,
};
use crate::{
    cast::{ActorPoses, Cast},
    fog::FogGrid,
    hydrate::{ParticleTree, synthetic_particle_tree},
};
use dotaoss_proto::{
    AbilityId, EntityId, EventKind, Fixed, MatchClock, Tick, Ticks, UnitView, Vec2, WorldView,
};
use gemdota_engine::api::{
    ClientApp, Duration, GameTime, Instant, Manual, Perspective, TerrainGrid, TickRate,
};
use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};
use gemdota_particles::{ControlPoint, CpIndex, Vec3 as FxVec3};
use std::{collections::BTreeMap, sync::Arc};

const ABILITY: &str = "lina_dragon_slave";
const CASTER: EntityId = EntityId::new(10, 0);

/// A match that is told tick by tick, with rows of the table of effects for one ability.
struct Rehearsal {
    app: ClientApp<SyntheticSession>,
    stage: EffectStage,
    terrain: TerrainGrid,
    ticks: u32,
}

impl Rehearsal {
    /// Each row is the end of its system and its points.
    fn new(rows: &[[&str; 2]]) -> Self {
        Self::playing(|| synthetic_particle_tree(0, 4), rows)
    }

    fn playing(tree: impl Fn() -> ParticleTree, rows: &[[&str; 2]]) -> Self {
        let mut stage = EffectStage::default();
        for (number, [end, points]) in rows.iter().enumerate() {
            let system = "particles/a.vpcf";
            let fields = ["cast", ABILITY, ABILITY, system, end, points, "code"];
            cues::bind(&mut stage, number as u64, &fields, tree());
        }
        let rate = TickRate::new(30).expect("a rate");
        let [first, last] = [1, 60].map(Tick::new);
        let session = SyntheticSession::recorded(rate, Perspective::Spectator, 0, first, last);
        Self {
            app: start_app(session, Manual::instant(0)),
            stage,
            terrain: TerrainGrid::flat(Fixed::from_int(128)),
            ticks: 0,
        }
    }

    fn time_of(tick: u32) -> Instant {
        let passed = Duration::from_nanos(u64::from(tick - 1) * 33_400_000);
        Manual::instant(0).after(passed).expect("a time")
    }

    /// Goes on by a tick with a caster at so much along the X axis, if one is in view.
    fn tick(&mut self, caster: Option<i32>, events: Vec<EventKind>) {
        self.ticks += 1;
        let units = caster.into_iter().map(|x| UnitView {
            id: CASTER,
            pos: Vec2::from_ints(x, 500),
            ..crate::forms::tests::unit(CASTER.index(), Vec::new(), Vec::new())
        });
        let world = WorldView {
            tick: Tick::new(self.ticks),
            clock: MatchClock {
                game: self.ticks as i32,
                day: Ticks::new(self.ticks),
                ..MatchClock::default()
            },
            units: units.collect(),
            ..WorldView::default()
        };
        let Self {
            app,
            stage,
            terrain,
            ticks,
        } = self;
        let told = ingest_tick(app, Self::time_of(*ticks), world, events, |ctx| {
            stage.observe_tick(terrain, &ctx);
        });
        told.expect("a tick");
    }

    /// The points 0 and 1 of every effect on the frame of a tick, of which the next is known.
    fn points_at(&mut self, tick: u32) -> Vec<[ControlPoint; 2]> {
        let frame = self.app.sample(Self::time_of(tick)).expect("a frame");
        let game_micros = frame.game_time().micros();
        let (cast, fog, combat_meta) = (Cast::default(), FogGrid::new(1), BTreeMap::new());
        let poses = ActorPoses::new(&cast, GameTime::from_micros(game_micros));
        self.stage.sync_frame(EffectSyncContext {
            frame: Some(&frame),
            terrain: &self.terrain,
            game_micros,
            selection: SelectionRingInputs {
                seat: None,
                viewer_team: None,
                primary_unit: None,
                selected_units: &[],
                hovered_unit: None,
                combat_meta: &combat_meta,
            },
            cast_range: None,
            cast_aims: Vec::new(),
            poses: &poses,
            cues: Vec::new(),
            markers: Vec::new(),
            world_props: Vec::new(),
            view: MapView {
                focus: Vec2::ZERO,
                fog: &fog,
                bounds: None,
            },
            falls: Vec::new(),
            pings: Vec::new(),
        });
        let points = self.stage.active.iter().map(|effect| {
            [0, 1].map(|index| effect.points[CpIndex::new(index).expect("a point")].clone())
        });
        points.collect()
    }
}

fn cast_at(point: Vec2) -> EventKind {
    EventKind::AbilityCast {
        caster: CASTER,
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
    let mut world = Rehearsal::new(&[
        ["out", "0=still:caster 1=caster"],
        // The middle is with the caster where the row does not say so, and stays there.
        ["out", "1=caster"],
    ]);
    world.tick(Some(0), vec![cast_at(Vec2::from_ints(900, 500))]);
    for x in [10, 20, 30, 30, 30] {
        world.tick(Some(x), Vec::new());
    }
    let speeds = |points: Vec<[ControlPoint; 2]>| {
        let speeds = points.iter().map(|points| {
            let along = points.each_ref().map(|point| point.entity_velocity.x);
            along.map(|along| along.round() as i32)
        });
        speeds.collect::<Vec<_>>()
    };
    let on_cast = speeds(world.points_at(1));
    let later = speeds(world.points_at(2));
    let at_rest = speeds(world.points_at(5));
    assert_eq!(on_cast, [[0, 300]; 2]);
    assert_eq!(later, [[0, 300]; 2]);
    assert_eq!(at_rest, [[0, 0]; 2]);
}

#[test]
fn a_point_stops_where_its_unit_goes_out_of_sight() {
    let mut world = Rehearsal::new(&[["out", "0=still:caster 1=caster"]]);
    world.tick(Some(0), vec![cast_at(Vec2::from_ints(900, 500))]);
    world.tick(Some(10), Vec::new());
    let seen = world.points_at(1)[0][1].entity_velocity;
    for _ in 0..2 {
        world.tick(None, Vec::new());
    }
    let unseen = world.points_at(3)[0][1].entity_velocity;
    assert!(seen.x > 299.0, "{seen}");
    assert_eq!(unseen, FxVec3::ZERO);
}

#[test]
fn what_flies_sets_out_from_its_caster_and_from_nowhere_if_nobody_saw_them() {
    let flight = |blinks: bool, is_seen: bool| {
        let mut world = Rehearsal::new(&[["after:5", "0=flown:1000"]]);
        let mut events = vec![cast_at(Vec2::from_ints(900, 500))];
        if blinks {
            events.push(EventKind::PositionDiscontinuity {
                entity: CASTER,
                from: Some(Vec2::from_ints(-200, 500)),
                to: None,
                cause: dotaoss_proto::RelocationCause::Blink,
                inflictor: None,
            });
        }
        world.tick(Some(0), events);
        for _ in 0..3 {
            world.tick(is_seen.then_some(0), Vec::new());
        }
        let places = world.points_at(2).into_iter();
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
        let mut world = Rehearsal::playing(tree, &[[end, "0=caster"]]);
        world.tick(Some(0), vec![cast_at(Vec2::from_ints(900, 500))]);
        for _ in 0..4 {
            world.tick(Some(0), Vec::new());
        }
        [1, 4].map(|tick| {
            let live = world.points_at(tick).len();
            (live, world.stage.effects_to_draw().count())
        })
    };
    let full = || synthetic_particle_tree(0, 4);
    assert_eq!(effects(&full, "out"), [(1, 1); 2]);
    assert_eq!(effects(&full, "after:0.05"), [(1, 1); 2]);
    assert_eq!(effects(&blank, "out"), [(0, 0); 2]);
    assert_eq!(effects(&blank, "after:0.05"), [(1, 0), (0, 0)]);
}
