use bota_proto::{EntityId, EventKind, SkippedTick, Team, WorldView};
use gemdota2_anim::{GameTime, OccurrenceId, SequenceGraph};
use gemdota2_engine::api::{Clock, TickRate, World};
use gemdota2_testkit::{Expected, Install, Manual, expect};
use std::sync::Arc;

#[test]
fn disclosed_edges_get_distinct_draws_and_only_complete_records_supply_game_time() {
    let install = Install::open();
    let bytes = install.read("models/heroes/axe/axe.vmdl_c").unwrap();
    let graph = SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap()).unwrap();
    let activity = graph.activity("ACT_DOTA_ATTACK").unwrap();
    let attacker = EntityId {
        idx: 9,
        generation: 0,
    };
    let release = EventKind::AttackLaunched {
        attacker,
        target: None,
    };
    let mut world = World::new(TickRate::synthetic(20).unwrap(), Team::Radiant, 100);
    let now = Clock::new(Manual::default()).now().unwrap();
    let view = WorldView {
        tick: 50,
        viewer: Some(Team::Radiant),
        skipped_ticks: vec![SkippedTick {
            tick: 49,
            events: vec![release.clone()],
        }],
        ..WorldView::default()
    };
    let mut draws = Vec::new();
    world
        .ingest(now, Arc::new(view), &[release.clone(), release], |ctx| {
            for fact in ctx.facts() {
                let draw = fact.occurrence().animation(attacker, 1, 0, 0);
                draws.push((ctx.game_tick(), draw.occurrence));
                let sequence = graph.select(activity, &[], draw).unwrap();
                expect(
                    [19, 20].contains(&sequence.index()),
                    Expected::contract(
                        "build 6997 ASEQ eligible pair with no activity modifiers",
                        true,
                    ),
                );
            }
        })
        .unwrap();
    expect(
        draws,
        Expected::contract(
            "tick and ordinal distinguish simultaneous disclosed releases",
            vec![
                (None, OccurrenceId(49 << 32)),
                (Some(-50), OccurrenceId(50 << 32)),
                (Some(-50), OccurrenceId((50 << 32) + 1)),
            ],
        ),
    );
    expect(
        world.sample(now).unwrap().game_time().animation(),
        Expected::contract("50 ticks before horn at 20Hz", GameTime(-2_500_000)),
    );
}

#[test]
fn particles_use_signed_event_time_and_never_guess_a_skipped_onset() {
    use gemdota2_engine::api::EffectStream;
    let unit = EntityId {
        idx: 12,
        generation: 0,
    };
    let level = EventKind::LevelUp { unit, level: 2 };
    let mut world = World::new(TickRate::synthetic(20).unwrap(), Team::Radiant, 2);
    let view = WorldView {
        tick: 1,
        viewer: Some(Team::Radiant),
        skipped_ticks: vec![SkippedTick {
            tick: 0,
            events: vec![level.clone()],
        }],
        ..WorldView::default()
    };
    let now = Clock::new(Manual::default()).now().unwrap();
    let mut effects = EffectStream::default();
    let mut starts = Vec::new();
    world
        .ingest(now, Arc::new(view), &[level], |context| {
            for fact in context.facts() {
                let start = effects.start(&fact, unit, 1, false).unwrap();
                starts.push(start.map(|s| (s.id.get(), s.at.micros(), s.held)));
            }
        })
        .unwrap();
    expect(
        starts,
        Expected::contract(
            "skip has no time and cannot allocate an effect",
            vec![None, Some((1, -50_000, false))],
        ),
    );
    expect(
        world.sample(now).unwrap().game_time().particles(),
        Expected::contract(
            "presentation clock shares signed origin",
            gemdota2_particles::GameTime::from_micros(-50_000),
        ),
    );
}
