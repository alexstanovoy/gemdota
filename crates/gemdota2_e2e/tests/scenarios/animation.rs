use dotaoss_proto::{EntityId, EventKind, SkippedTick, Team, WorldView};
use gemdota2_anim::{GameTime, OccurrenceId, SequenceGraph};
use gemdota2_engine::api::{Clock, TickRate};
use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota2_testkit::{Expected, Install, Manual, expect};

#[test]
fn disclosed_edges_get_distinct_draws_and_only_complete_records_supply_game_time() {
    let install = Install::open();
    let bytes = install.read("models/heroes/axe/axe.vmdl_c").unwrap();
    let graph = SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap()).unwrap();
    let activity = graph.activity("ACT_DOTA_ATTACK").unwrap();
    let attacker = EntityId::new(9, 0);
    let release = EventKind::AttackLaunched {
        attacker,
        target: None,
    };
    let now = Clock::new(Manual::default()).now().unwrap();
    let mut world = start_live_seat(TickRate::new(20).unwrap(), Team::Radiant, 100, now);
    let view = WorldView {
        tick: dotaoss_proto::Tick::new(50),
        viewer: Some(Team::Radiant),
        skipped_ticks: vec![SkippedTick {
            tick: dotaoss_proto::Tick::new(49),
            events: vec![release.clone()],
        }],
        ..WorldView::default()
    };
    let mut draws = Vec::new();
    ingest_tick(
        &mut world,
        now,
        view,
        vec![release.clone(), release],
        |ctx| {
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
        },
    )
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
        world.sample(now).unwrap().game_time(),
        Expected::contract("50 ticks before horn at 20Hz", GameTime(-2_500_000)),
    );
}

#[test]
fn particles_use_signed_event_time_and_never_guess_a_skipped_onset() {
    use gemdota2_engine::api::EffectStream;
    let unit = EntityId::new(12, 0);
    let level = EventKind::LevelUp { unit, level: 2 };
    let now = Clock::new(Manual::default()).now().unwrap();
    let mut world = start_live_seat(TickRate::new(20).unwrap(), Team::Radiant, 2, now);
    let view = WorldView {
        tick: dotaoss_proto::Tick::new(1),
        viewer: Some(Team::Radiant),
        skipped_ticks: vec![SkippedTick {
            tick: dotaoss_proto::Tick::ZERO,
            events: vec![level.clone()],
        }],
        ..WorldView::default()
    };
    let mut effects = EffectStream::default();
    let mut starts = Vec::new();
    ingest_tick(&mut world, now, view, vec![level], |context| {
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
        world.sample(now).unwrap().game_time(),
        Expected::contract(
            "presentation clock shares signed origin",
            gemdota2_particles::GameTime::from_micros(-50_000),
        ),
    );
}

#[test]
fn a_live_windup_resolves_only_the_disclosed_script_binding() {
    use dotaoss_proto::{AbilityId, AbilitySlot, HeroId, SlotId, Target};
    use gemdota2_anim::{CastBindings, GestureSlot, GestureSlots, Span};
    use gemdota2_engine::api::{Action, Input, ability_key};
    use gemdota2_testkit::{Client, Server};

    let install = Install::open();
    let script = |name: &str| {
        heatel::keyvalues::parse_kv(heatel::keyvalues::text(&install.read(name).unwrap()).unwrap())
            .unwrap()
    };
    let file = script("scripts/npc/heroes/npc_dota_hero_axe.txt");
    let unit = file
        .get("DOTAHeroes")
        .unwrap()
        .get("npc_dota_hero_axe")
        .unwrap();
    let data = script("scripts/npc/npc_abilities.txt");
    let bytes = install.read("models/heroes/axe/axe.vmdl_c").unwrap();
    let graph = SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap()).unwrap();
    // Slots are an explicit fixture. Only the symbolic gesture is asserted.
    let mut book = CastBindings::new(&graph, GestureSlots::new(0, 1, 2).unwrap());
    book.bind(
        ability_key(AbilityId::BERSERKERS_CALL),
        data.get("DOTAAbilities").unwrap(),
        unit,
        "axe_berserkers_call",
    )
    .unwrap();
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let slot = AbilitySlot(0);
    let at = player.frame().presented();
    player.act(Input::Play(at, Action::Learn(slot)));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    let at = player.frame().presented();
    player.act(Input::Play(at, Action::Cast(slot, Target::None)));
    let mut observed = None;
    for _ in 0..player.app().rate().unwrap().per_second() {
        Client::step(&mut player, &mut other);
        let frame = player.frame();
        let hero = frame.hero(SlotId(0)).unwrap();
        if let Some(cast) = hero.cast_binding(&book) {
            observed = Some((
                cast.gesture,
                cast.cast_point(1),
                hero.channel_binding(&book).is_none(),
            ));
            break;
        }
    }
    expect(
        observed,
        Expected::contract(
            "installed gesture and point in axe_berserkers_call, no channel",
            Some((Some(GestureSlot::Default), Some(Span(300_000)), true)),
        ),
    );
}

#[test]
fn a_visible_cast_point_keeps_fractional_beats_but_no_inferred_recovery_or_commit() {
    use dotaoss_proto::{AbilityId, ActionPhaseView, CastView, HeroId, SlotId, UnitActionPhase};
    use gemdota2_testkit::Server;

    let server = Server::demo();
    let [mut player, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let mut source = player.frame().snapshot().clone();
    let hero = source.player(SlotId(0)).unwrap().unit.unwrap();
    let now = player.now();
    for (phase, disclosed, hz, expected) in [
        (UnitActionPhase::CastPoint, true, 20, Some(62_500)),
        (UnitActionPhase::CastPoint, true, 60, Some(20_833)),
        (UnitActionPhase::CastPoint, false, 20, None),
        (UnitActionPhase::CastBackswing, true, 20, None),
    ] {
        let unit = source.units.iter_mut().find(|u| u.id == hero).unwrap();
        unit.cast = Some(CastView {
            ability: disclosed.then_some(AbilityId::BERSERKERS_CALL),
            goes_off_in: dotaoss_proto::Ticks::new(4),
        });
        unit.action_phase = Some(ActionPhaseView {
            phase,
            elapsed: dotaoss_proto::Ticks::new(1250),
        });
        let mut world = start_live_seat(TickRate::new(hz).unwrap(), Team::Radiant, 1, now);
        ingest_tick(&mut world, now, source.clone(), vec![], |context| {
            expect(
                context.casts().count(),
                Expected::contract("cast point is no release", 0),
            );
        })
        .unwrap();
        let frame = world.sample(now).unwrap();
        expect(
            frame
                .windup(hero)
                .map(|w| (w.ability, w.age.micros(), w.remaining_ticks)),
            Expected::contract(
                "1250 public beats equal 1.25 intervals, preserving the supplied remaining count",
                expected.map(|age| (AbilityId::BERSERKERS_CALL, age, 4)),
            ),
        );
    }
}
