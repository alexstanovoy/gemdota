use dotaoss_proto::{EntityId, EventKind, SkippedTick, Team, WorldView};
use gemdota_engine::api::{AppError, ClientApp, Clock, Instant, Phase, TickRate, WorldError};
use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_live_seat};
use gemdota_testkit::{Expected, Manual, expect};

fn at(ms: u64) -> Instant {
    Clock::new(Manual {
        nanos: ms * 1_000_000,
    })
    .now()
    .unwrap()
}
fn view(tick: u32) -> WorldView {
    WorldView {
        tick: dotaoss_proto::Tick::new(tick),
        clock: dotaoss_proto::MatchClock {
            game: tick as i32 - 100,
            day: dotaoss_proto::Ticks::new(tick),
            ..Default::default()
        },
        viewer: Some(Team::Radiant),
        ..WorldView::default()
    }
}
fn world() -> ClientApp<SyntheticSession> {
    start_live_seat(TickRate::new(20).unwrap(), Team::Radiant, 100, at(0))
}

#[test]
fn skipped_events_are_delivered_once_without_borrowing_a_future_view() {
    let mut world = world();
    ingest_tick(&mut world, at(0), view(99), vec![], |_| {}).unwrap();
    let level = EventKind::LevelUp {
        unit: EntityId::new(7, 0),
        level: 2,
    };
    let mut next = view(101);
    next.skipped_ticks.push(SkippedTick {
        tick: dotaoss_proto::Tick::new(100),
        events: vec![level.clone()],
    });
    let mut received = Vec::new();
    let mut fold = |context: gemdota_engine::api::TickContext<'_>| {
        for fact in context.facts() {
            received.push((
                context.view().map(|v| v.tick),
                fact.tick().index(),
                fact.ordinal(),
                fact.event().clone(),
            ));
        }
    };
    ingest_tick(
        &mut world,
        at(100),
        next.clone(),
        vec![level.clone()],
        &mut fold,
    )
    .unwrap();
    let between = world.sample(at(120)).unwrap();
    expect(
        between.header().tick,
        Expected::contract("last complete cut before gap", 99),
    );
    expect(
        between.header().fraction,
        Expected::contract("69 of the 100 ms to the next cut, in 65536ths", 45_219),
    );
    expect(
        between.game_time().micros(),
        Expected::contract("69 ms after one tick before horn", 19_000),
    );
    expect(
        world.sample(at(151)).unwrap().game_time().micros(),
        Expected::contract("one tick after horn", 50_000),
    );
    let repeated = ingest_tick(&mut world, at(101), next, vec![], &mut fold);
    expect(
        repeated,
        Expected::contract(
            "duplicate tick",
            Err(AppError::World(WorldError::OutOfOrder)),
        ),
    );
    expect(
        received,
        Expected::contract(
            "review §7, event-only prefix",
            vec![
                (None, 100, 0, level.clone()),
                (Some(dotaoss_proto::Tick::new(101)), 101, 0, level),
            ],
        ),
    );
}

#[test]
fn sampling_uses_the_delayed_cut_and_discrete_edges_are_half_open() {
    let mut world = world();
    for n in 100..=103 {
        ingest_tick(
            &mut world,
            at(u64::from(n - 100) * 50),
            view(n),
            vec![],
            |_| {},
        )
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
    let mut wrong_viewer = world();
    ingest_tick(&mut wrong_viewer, at(0), view(5), vec![], |_| {}).unwrap();
    let mut full = view(6);
    full.viewer = None;
    expect(
        ingest_tick(&mut wrong_viewer, at(50), full, vec![], |_| {}),
        Expected::contract(
            "never ingest the spectator view",
            Err(AppError::World(WorldError::WrongViewer)),
        ),
    );
    expect(
        (wrong_viewer.phase(), wrong_viewer.sample(at(50)).is_err()),
        Expected::contract(
            "rejected viewer disconnects without publishing",
            (Phase::Disconnected, true),
        ),
    );

    let mut malformed_skip = world();
    ingest_tick(&mut malformed_skip, at(0), view(5), vec![], |_| {}).unwrap();
    let mut bad = view(7);
    bad.skipped_ticks.push(SkippedTick {
        tick: dotaoss_proto::Tick::new(5),
        events: vec![],
    });
    expect(
        ingest_tick(&mut malformed_skip, at(100), bad, vec![], |_| {}),
        Expected::contract(
            "skipped prefix starts after delivered cut",
            Err(AppError::World(WorldError::OutOfOrder)),
        ),
    );
    expect(
        (
            malformed_skip.phase(),
            malformed_skip.sample(at(100)).is_err(),
        ),
        Expected::contract(
            "rejected skip disconnects without publishing",
            (Phase::Disconnected, true),
        ),
    );
}

#[test]
fn extreme_coordinates_and_shortest_arc_interpolate_without_overflow() {
    use gemdota_engine::api::Transform;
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
        ingest_tick(
            &mut world,
            at(u64::from(n - 100) * 50),
            view(n),
            vec![],
            |_| {},
        )
        .unwrap();
    }
    expect(
        world.sample(at(52)).unwrap().game_time().micros(),
        Expected::contract("1ms into a 50ms tick", 1_000),
    );
}

#[test]
fn delayed_input_samples_its_recorded_mapping_without_reading_future_brackets() {
    use gemdota_engine::api::SceneReader;
    let mut history = world();
    let mut reader = SceneReader::default();
    ingest_tick(&mut history, at(0), view(100), vec![], |_| {}).unwrap();
    let held = history.sample(at(75)).unwrap().header();
    let baseline = history.next_scene(&mut reader).unwrap().playout();
    expect(
        baseline.authority().index(),
        Expected::contract("first complete record", 100),
    );
    ingest_tick(&mut history, at(90), view(101), vec![], |_| {}).unwrap();
    let delayed = history.next_scene(&mut reader).unwrap().playout();
    expect(
        delayed.received(),
        Expected::contract("mapping travels with its batch", at(90)),
    );
    expect(
        baseline.sample(at(75)).unwrap().nanos_since_start(),
        Expected::contract("clean nominal tick + 24ms", 5_024_000_000),
    );
    let expected = history.sample(at(95)).unwrap().header();
    for n in 2..=40 {
        ingest_tick(
            &mut history,
            at(90 + (n - 1) * 50),
            view(100 + n as u32),
            vec![],
            |_| {},
        )
        .unwrap();
    }
    expect(
        history.sample(at(75)).unwrap().header(),
        Expected::self_check(
            "a record received at 90ms cannot complete a bracket at 75ms",
            held,
        ),
    );
    expect(
        held.fraction,
        Expected::contract("no future tick at 75ms", 0),
    );
    expect(
        history.sample(at(95)).unwrap().header(),
        Expected::self_check("historical slew is preserved", expected),
    );
}

#[test]
fn rendering_at_arbitrary_cadences_cannot_change_logic_or_a_sample() {
    let run = |fps: u64| {
        let mut history = world();
        let mut stamps = Vec::new();
        let mut next = 0;
        for n in 0..=50 {
            ingest_tick(
                &mut history,
                at(n * 50),
                view(100 + n as u32),
                vec![],
                |_| {},
            )
            .unwrap();
            if let Some(fps) = std::num::NonZeroU64::new(fps) {
                while next * 1000 / fps < (n + 1) * 50 {
                    let _ = history.sample(at(next * 1000 / fps)).unwrap();
                    next += 1;
                }
            }
            if n % 5 == 0 {
                let frame = history.sample(at(n * 50 + 17)).unwrap();
                stamps.push((frame.header(), frame.game_time()));
            }
        }
        stamps
    };
    let no_frames = run(0);
    for fps in [15, 30, 60, 144, 240] {
        expect(
            run(fps),
            Expected::self_check(
                "any cadence agrees with a run without optional frames",
                no_frames.clone(),
            ),
        );
    }
}

/// At noon the river and left-bank haze keep Radiant's teal rather than mixing Dire's tint too
/// early.
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G21-026: the haze of Dire is mixed in too far from its side"]
fn the_river_is_as_teal_at_noon_as_dota_has_it() {
    use dotaoss_proto::{Cheat, CheatGameTime, HeroId, Vec2};
    use gemdota_engine::api::{Input, Perspective};
    use gemdota_scratch::Scratch;
    use gemdota_testkit::{
        Client, Server,
        capture::world_actors::on_map,
        stage::{settle_ticks, setup},
    };

    const RIVER: [i32; 2] = [-1500, 1250];
    const NOON_SECONDS: u32 = 150;
    let scratch = Scratch::new("world_river_haze");
    let path = scratch.join("match.drp");
    let deed_tick = {
        let server = Server::match_cheats_recording(path.clone());
        let mut players = server.playing([HeroId::SVEN, HeroId::AXE]);
        let [own, other] = &mut players;
        setup(own, Cheat::StartGame);
        setup(own, Cheat::CreepSpawning { on: false });
        let noon = CheatGameTime::new(NOON_SECONDS).expect("a time");
        setup(own, Cheat::SetGameTime { seconds: noon });
        setup(own, Cheat::Levels { count: 29 });
        let [rx, ry] = on_map(RIVER);
        setup(
            own,
            Cheat::Teleport {
                at: Vec2::from_ints(rx, ry),
            },
        );
        settle_ticks(own, other, 60);
        let at_tick = own.frame().header().tick;
        setup(own, Cheat::AllVision { on: true });
        for _ in 0..60 {
            Client::step(own, other);
        }
        own.act(Input::Leave);
        other.act(Input::EndTurn);
        own.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        at_tick
    };
    let replay = std::fs::read(&path).expect("the recorded match");
    let mut stage = super::bodies::stage::Stage::from_recording(
        replay,
        Perspective::Team(Team::Radiant),
        [1280, 720],
    );
    for _ in 0..3000 {
        if stage.tick() >= deed_tick {
            break;
        }
        stage.ticks(1);
    }
    let [cx, cy] = on_map([-1800, 1500]);
    stage.focus(Vec2::from_ints(cx, cy));
    stage.ticks(45);
    let sample_rb = |places: &[[usize; 2]]| -> Vec<[f64; 2]> {
        places
            .iter()
            .map(|&[x, y]| {
                let pixels = stage.screen.colours([x - 6, y - 6, 12, 12]);
                let sums = pixels.iter().fold([0_u32, 0_u32], |[r, b], px| {
                    [r + u32::from(px[0]), b + u32::from(px[2])]
                });
                let n = pixels.len() as f64;
                [f64::from(sums[0]) / n, f64::from(sums[1]) / n]
            })
            .collect()
    };
    let deep_water = sample_rb(&[[373, 200], [453, 73], [320, 280]]);
    let left_haze = sample_rb(&[[160, 360], [160, 560]]);
    let in_sight = deep_water.iter().all(|[_, blue]| *blue > 65.0);
    let water_ratio =
        deep_water.iter().map(|[red, blue]| red / blue).sum::<f64>() / deep_water.len() as f64;
    let left_teal = left_haze
        .iter()
        .all(|[red, blue]| *blue > 95.0 && red / blue < 0.85);
    expect(
        (in_sight, water_ratio < 0.78, left_teal),
        Expected::contract(
            "deep water and left-bank haze keep Radiant teal at noon",
            (true, true, true),
        ),
    );
}
