use bota_proto::{EntityId, EventKind, SkippedTick, Team, WorldView};
use gemdota2_engine::api::{Clock, Instant, TickRate, World, WorldError};
use gemdota2_testkit::{Expected, Manual, expect};
use std::sync::Arc;

fn at(ms: u64) -> Instant {
    Clock::new(Manual {
        nanos: ms * 1_000_000,
    })
    .now()
    .unwrap()
}
fn view(tick: u32) -> WorldView {
    WorldView {
        tick,
        viewer: Some(Team::Radiant),
        ..WorldView::default()
    }
}
fn world() -> World {
    World::new(TickRate::synthetic(20).unwrap(), Team::Radiant, 100)
}

#[test]
fn skipped_events_are_delivered_once_without_borrowing_a_future_view() {
    let mut world = world();
    world
        .ingest(at(0), Arc::new(view(99)), &[], |_| {})
        .unwrap();
    let level = EventKind::LevelUp {
        unit: EntityId {
            idx: 7,
            generation: 0,
        },
        level: 2,
    };
    let mut next = view(101);
    next.skipped_ticks.push(SkippedTick {
        tick: 100,
        events: vec![level.clone()],
    });
    let mut received = Vec::new();
    let mut fold = |context: gemdota2_engine::api::TickContext<'_>| {
        for fact in context.facts() {
            received.push((
                context.view().map(|v| v.tick),
                fact.tick().index(),
                fact.ordinal(),
                fact.event().clone(),
            ));
        }
    };
    let next = Arc::new(next);
    world
        .ingest(
            at(100),
            next.clone(),
            std::slice::from_ref(&level),
            &mut fold,
        )
        .unwrap();
    let repeated = world.ingest(at(101), next, &[], &mut fold);
    expect(
        repeated,
        Expected::contract("duplicate tick", Err(WorldError::OutOfOrder)),
    );
    expect(
        received,
        Expected::contract(
            "review §7, event-only prefix",
            vec![(None, 100, 0, level.clone()), (Some(101), 101, 0, level)],
        ),
    );
    let hold = world.sample(at(120)).unwrap();
    expect(
        hold.header().tick,
        Expected::contract("last complete cut before gap", 99),
    );
    expect(
        hold.header().fraction,
        Expected::contract("no interpolation across gap", 0),
    );
    expect(
        hold.game_time().micros(),
        Expected::contract("one tick before horn", -50_000),
    );
    expect(
        world.sample(at(151)).unwrap().game_time().micros(),
        Expected::contract("one tick after horn", 50_000),
    );
}

#[test]
fn sampling_uses_the_delayed_cut_and_discrete_edges_are_half_open() {
    let mut world = world();
    for n in 100..=103 {
        world
            .ingest(at(u64::from(n - 100) * 50), Arc::new(view(n)), &[], |_| {})
            .unwrap();
    }
    let between = world.sample(at(151)).unwrap();
    expect(
        between.header().tick,
        Expected::contract("delay is 51ms", 102),
    );
    expect(
        between.header().fraction,
        Expected::contract("exact edge", 0),
    );
    let half = world.sample(at(176)).unwrap();
    expect(
        half.header().fraction,
        Expected::contract("Q0.16 half", 32768),
    );
    expect(
        half.game_time().micros(),
        Expected::contract("signed time from earlier anchor", 125_000),
    );
    expect(
        world.sample(at(201)).unwrap().header().tick,
        Expected::contract("advance at equality", 103),
    );
}

#[test]
fn wrong_viewer_and_malformed_skip_are_rejected_before_publication() {
    let mut world = world();
    world.ingest(at(0), Arc::new(view(5)), &[], |_| {}).unwrap();
    let mut full = view(6);
    full.viewer = None;
    expect(
        world.ingest(at(50), Arc::new(full), &[], |_| {}),
        Expected::contract(
            "never ingest the spectator view",
            Err(WorldError::WrongViewer),
        ),
    );
    let mut bad = view(7);
    bad.skipped_ticks.push(SkippedTick {
        tick: 5,
        events: vec![],
    });
    expect(
        world.ingest(at(100), Arc::new(bad), &[], |_| {}),
        Expected::contract(
            "skipped prefix starts after delivered cut",
            Err(WorldError::OutOfOrder),
        ),
    );
    expect(
        world.sample(at(100)).unwrap().header().tick,
        Expected::contract("transactional failure", 5),
    );
}

#[test]
fn extreme_coordinates_and_shortest_arc_interpolate_without_overflow() {
    use gemdota2_engine::api::Transform;
    let start = Transform {
        xy: [i32::MIN, i32::MAX],
        facing: 65530,
    };
    let end = Transform {
        xy: [i32::MAX, i32::MIN],
        facing: 6,
    };
    expect(
        start.interpolate(end, 32768),
        Expected::contract(
            "exact half, floor Q16.16, wrap through zero",
            Transform {
                xy: [-1, -1],
                facing: 0,
            },
        ),
    );
}

#[test]
fn game_clock_keeps_subtick_precision_before_quantizing_the_transform() {
    let mut world = world();
    for n in 100..=101 {
        world
            .ingest(at(u64::from(n - 100) * 50), Arc::new(view(n)), &[], |_| {})
            .unwrap();
    }
    expect(
        world.sample(at(52)).unwrap().game_time().micros(),
        Expected::contract("1ms into a 50ms tick", 1_000),
    );
}
