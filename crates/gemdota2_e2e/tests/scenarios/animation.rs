use dotaoss_proto::{EntityId, EventKind, SkippedTick, Team, WorldView};
use gemdota2_anim::{GameTime, OccurrenceId, SequenceGraph};
use gemdota2_engine::api::{Clock, TickRate};
use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota2_scratch::Scratch;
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
        clock: dotaoss_proto::MatchClock {
            game: -50,
            day: dotaoss_proto::Ticks::new(50),
            ..Default::default()
        },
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
        clock: dotaoss_proto::MatchClock {
            game: -1,
            day: dotaoss_proto::Ticks::new(1),
            ..Default::default()
        },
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
    let slot = AbilitySlot::of::<0>();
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
        let hero = frame.hero(SlotId::of::<0>()).unwrap();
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
    use dotaoss_proto::{AbilityId, ActionPhase, Beat, HeroId, Inflictor, SlotId, UnitActionView};
    use gemdota2_testkit::Server;

    let server = Server::demo();
    let [mut player, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let mut source = player.frame().snapshot().clone();
    source.tick = dotaoss_proto::Tick::new(source.tick.index().max(2));
    let hero = source.player(SlotId::of::<0>()).unwrap().unit.unwrap();
    let now = player.now();
    let call_point =
        dotaoss_core::ability_def(AbilityId::BERSERKERS_CALL).map_or(0, |def| def.point);
    for (phase, disclosed, hz, expected) in [
        (ActionPhase::CastPoint, true, 20, Some(62_500)),
        (ActionPhase::CastPoint, true, 60, Some(20_833)),
        (ActionPhase::CastPoint, false, 20, None),
        (ActionPhase::CastBackswing, true, 20, None),
    ] {
        let rate = TickRate::new(hz).unwrap();
        let unit = source.units.iter_mut().find(|u| u.id == hero).unwrap();
        let phase_zero = Beat::new(u64::from(source.tick.index()) * Beat::PER_TICK - 1250);
        unit.activity.rate_bp = dotaoss_proto::ActivityView::NOMINAL_RATE_BP;
        unit.action = Some(UnitActionView {
            began: source.tick,
            phase,
            inflictor: disclosed.then_some(Inflictor::Ability(AbilityId::BERSERKERS_CALL)),
            phase_zero,
        });
        let mut world = start_live_seat(rate, Team::Radiant, 1, now);
        ingest_tick(&mut world, now, source.clone(), vec![], |context| {
            expect(
                context.casts().count(),
                Expected::contract("cast point is no release", 0),
            );
        })
        .unwrap();
        let frame = world.sample(now).unwrap();
        let expected_ticks = dotaoss_core::phase_ticks_left_at(
            dotaoss_proto::GameSpan::from_millis(call_point),
            1250,
            dotaoss_proto::Fixed::from_int(dotaoss_core::rules::BASE_ATTACK_SPEED),
            rate,
        )
        .unwrap()
        .count();
        expect(
            frame
                .windup(hero)
                .map(|w| (w.ability, w.age.micros(), w.remaining_ticks)),
            Expected::contract(
                "1250 public beats equal 1.25 intervals, preserving the computed remaining count",
                expected.map(|age| (AbilityId::BERSERKERS_CALL, age, expected_ticks)),
            ),
        );
    }
}

#[cfg(feature = "render")]
#[test]
fn death_animation_corpse_live_replay_parity_unpickable_decay_and_respawn() {
    use dotaoss_proto::{Cheat, HeroId, MapId, Target, Vec2};
    use gemdota2_client::Client;
    use gemdota2_engine::api::{Action, Control, Gesture, Input, InstanceKey, Perspective, Tick};
    use gemdota2_feed::{LocalConfig, Match};
    use gemdota2_testkit::capture::cases;
    use gemdota2_ui::Pointer;

    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = gemdota2_assets::Cache::new(pack_dir);
    let pack = std::sync::Arc::new(cache.open_current().expect("open playable showcase pack"));

    let at = |nanos: u64| {
        let mut c = Clock::new(Manual { nanos });
        c.now().expect("manual clock")
    };
    let step_client = |client: &mut Client, nanos: &mut u64, dt_ns: u64| {
        *nanos += dt_ns;
        let t = at(*nanos);
        super::pack_cache::pump_client_needed(client, &cache, &pack, t);
        client.advance_frame(t).expect("advance");
        client.hydrate_pack(t);
        client.prepare_frame(t).expect("prepare")
    };

    // --- Part 1: Live Hero Demo (kill -> ACT_DOTA_DIE -> unpickable & no HP bar -> sink/decay -> respawn clear) ---
    let mut nanos = 1_000_000_000_u64;
    let mut live = Client::new(
        Match::local(
            LocalConfig::hero_demo(MapId::DEMO, HeroId::SHADOW_FIEND, "Tester"),
            at(nanos),
        )
        .expect("local demo"),
        at(nanos),
        [1280, 720],
    );
    live.mount_pack(at(nanos), pack.clone()).expect("mount");
    for _ in 0..10 {
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
    }
    let sf_snap = live.world_view(at(nanos)).expect("live view");
    let sf_unit = sf_snap
        .units
        .iter()
        .find(|u| u.hero == Some(HeroId::SHADOW_FIEND))
        .expect("SF alive")
        .clone();
    let sf_id = sf_unit.id;
    let enemy_pos = Vec2::from_ints(
        (sf_unit.pos.x.raw >> 16) + 180,
        (sf_unit.pos.y.raw >> 16) + 40,
    );

    // Spawn enemy Lina beside SF via authoritative Cheat::CreateHero.
    let stamp = live
        .session()
        .snapshot(at(nanos))
        .frame
        .expect("frame")
        .presented();
    live.input(
        at(nanos),
        Input::Play(
            stamp,
            Action::Cheat(Cheat::CreateHero {
                hero: HeroId::LINA,
                enemy: true,
                at: enemy_pos,
            }),
        ),
    )
    .expect("spawn enemy Lina");

    let mut lina_id = None;
    let mut lina_pos = enemy_pos;
    for _ in 0..12 {
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
        if let Some(view) = live.world_view(at(nanos))
            && let Some(u) = view.units.iter().find(|u| u.hero == Some(HeroId::LINA))
        {
            lina_id = Some(u.id);
            lina_pos = u.pos;
            break;
        }
    }
    let lina_id = lina_id.expect("enemy Lina spawned");
    let lina_key = InstanceKey {
        slot: lina_id.index(),
        generation: lina_id.generation(),
    };

    // Let Lina's rig settle in alive idle pose and capture baseline palette + digest.
    let mut alive_draw_digest = None;
    for _ in 0..6 {
        if let Some(prep) = step_client(&mut live, &mut nanos, 33_333_333)
            && let Some(a) = prep
                .draw
                .actors
                .iter()
                .find(|a| a.draw_key.instance_key == lina_key && a.draw_key.part == 0)
        {
            alive_draw_digest = Some(a.anim_digest);
        }
    }
    let alive_palette = live
        .actor_pose_palette(lina_id)
        .expect("Lina alive idle pose palette");
    let alive_digest = alive_draw_digest.expect("Lina alive actor draw");

    // Level enemy Lina up so her respawn timer is >40 s (well beyond the ~4.5 s corpse decay),
    // then kill her cleanly -> EventKind::Died drops Lina from WorldView::units.
    let stamp = live
        .session()
        .snapshot(at(nanos))
        .frame
        .expect("frame")
        .presented();
    live.input(
        at(nanos),
        Input::Play(stamp, Action::Cheat(Cheat::LevelBots { count: 15 })),
    )
    .expect("level enemy Lina");
    let _ = step_client(&mut live, &mut nanos, 33_333_333);
    let stamp = live
        .session()
        .snapshot(at(nanos))
        .frame
        .expect("frame")
        .presented();
    live.input(
        at(nanos),
        Input::Play(
            stamp,
            Action::Cheat(Cheat::Destroy {
                target: Target::Unit(lina_id),
            }),
        ),
    )
    .expect("kill Lina");

    // Step past playout delay (~100 ms) into ACT_DOTA_DIE (~0.5 s after death).
    let mut first_corpse_digest = None;
    let mut later_corpse_digest = None;
    let mut corpse_parts = 0usize;
    for _ in 0..20 {
        if let Some(prep) = step_client(&mut live, &mut nanos, 33_333_333)
            && live.cast().has_corpse(lina_id)
        {
            let parts: Vec<_> = prep
                .draw
                .actors
                .iter()
                .filter(|a| a.draw_key.instance_key == lina_key)
                .collect();
            corpse_parts = corpse_parts.max(parts.len());
            if let Some(base) = parts.iter().find(|a| a.draw_key.part == 0) {
                if first_corpse_digest.is_none() {
                    first_corpse_digest = Some(base.anim_digest);
                }
                later_corpse_digest = Some(base.anim_digest);
            }
        }
    }
    let lina_in_alive_view = live
        .world_view(at(nanos))
        .is_some_and(|v| v.unit(lina_id).is_some());
    let die_palette = live
        .actor_pose_palette(lina_id)
        .expect("Lina ACT_DOTA_DIE corpse pose palette");

    // Center camera directly on Lina's corpse and probe a 5x5 grid around screen center:
    // corpse MUST be unpickable (picker never returns lina_id).
    live.focus_point(at(nanos), lina_pos);
    let _ = step_client(&mut live, &mut nanos, 16_000_000);
    let lina_z_base = live.terrain().height_at(lina_pos).raw;
    let mut picked_corpse = false;
    for dy in [-40_i32, -20, 0, 20, 40] {
        for dx in [-40_i32, -20, 0, 20, 40] {
            let pixel = [(640 + dx) as u32, (360 + dy) as u32];
            if let Ok(Some(gemdota2_engine::api::Hover::Unit(id))) =
                live.on_pointer(at(nanos), Pointer::Mouse, Gesture::Move, pixel, false)
                && id == lina_id
            {
                picked_corpse = true;
            }
        }
    }

    expect(
        (
            lina_in_alive_view,
            live.cast().has_corpse(lina_id),
            corpse_parts >= 1,
            die_palette != alive_palette,
            first_corpse_digest.is_some() && first_corpse_digest != Some(alive_digest),
            later_corpse_digest != first_corpse_digest,
            picked_corpse,
        ),
        Expected::contract(
            "killed hero drops from WorldView yet remains rendered playing advancing ACT_DOTA_DIE with distinct pose and is unpickable",
            (false, true, true, true, true, true, false),
        ),
    );

    // Advance through Lina's death clip + dota_unit_sink_delay (2.0 s) and verify opaque
    // terrain sink (`tint == [1.0; 4]`, origin[2] descends below terrain before Hero Demo's 4 s respawn).
    let mut saw_opaque_sink = false;
    let mut all_tints_opaque = true;
    for _ in 0..115 {
        if let Some(prep) = step_client(&mut live, &mut nanos, 33_333_333)
            && let Some(base) = prep
                .draw
                .actors
                .iter()
                .find(|a| a.draw_key.instance_key == lina_key && a.draw_key.part == 0)
        {
            if base.instance.tint != [1.0, 1.0, 1.0, 1.0] {
                all_tints_opaque = false;
            }
            if base.instance.from.origin[2] < lina_z_base {
                saw_opaque_sink = true;
                break;
            }
        }
    }
    // Spawn and kill a non-respawning Dire lane creep to verify full ConVar-driven sink
    // (`dota_unit_sink_delay = 2.0 s`, `dota_unit_sink_speed = 50.0 u/s`) and complete retirement.
    let stamp = live
        .session()
        .snapshot(at(nanos))
        .frame
        .expect("frame")
        .presented();
    live.input(
        at(nanos),
        Input::Play(
            stamp,
            Action::Cheat(Cheat::CreateCreeps {
                enemy: true,
                at: enemy_pos,
            }),
        ),
    )
    .expect("spawn enemy creeps");
    let mut creep_id = None;
    let mut creep_pos = enemy_pos;
    for _ in 0..12 {
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
        if let Some(view) = live.world_view(at(nanos))
            && let Some(u) = view.units.iter().find(|u| {
                u.team == Team::Dire
                    && matches!(
                        u.kind,
                        dotaoss_proto::UnitKind::CreepMelee | dotaoss_proto::UnitKind::CreepRanged
                    )
                    && u.template.is_some()
            })
        {
            creep_id = Some(u.id);
            creep_pos = u.pos;
            break;
        }
    }
    let creep_id = creep_id.expect("spawned Dire creep");
    let creep_z_base = live.terrain().height_at(creep_pos).raw;
    for _ in 0..2 {
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
    }
    let creep_key = InstanceKey {
        slot: creep_id.index(),
        generation: creep_id.generation(),
    };
    let stamp = live
        .session()
        .snapshot(at(nanos))
        .frame
        .expect("frame")
        .presented();
    live.input(
        at(nanos),
        Input::Play(
            stamp,
            Action::Cheat(Cheat::Destroy {
                target: Target::Unit(creep_id),
            }),
        ),
    )
    .expect("kill Dire creep");
    let mut creep_corpse_active = false;
    for _ in 0..16 {
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
        if live.cast().has_corpse(creep_id) {
            creep_corpse_active = true;
            break;
        }
    }
    // Step through full sink and verify monotonic terrain descent (> 40 u) with opaque tint,
    // then complete retirement after scaled mesh height sinks at 50 u/s.
    let mut min_creep_z = creep_z_base;
    for _ in 0..260 {
        if let Some(prep) = step_client(&mut live, &mut nanos, 33_333_333)
            && let Some(base) = prep
                .draw
                .actors
                .iter()
                .find(|a| a.draw_key.instance_key == creep_key && a.draw_key.part == 0)
        {
            if base.instance.tint != [1.0, 1.0, 1.0, 1.0] {
                all_tints_opaque = false;
            }
            min_creep_z = min_creep_z.min(base.instance.from.origin[2]);
        }
    }
    let creep_sank_depth_u = (creep_z_base - min_creep_z) >> 16;
    let final_prep = step_client(&mut live, &mut nanos, 33_333_333).expect("final prep");
    let creep_still_drawn = final_prep
        .draw
        .actors
        .iter()
        .any(|a| a.draw_key.instance_key == creep_key);
    expect(
        (
            all_tints_opaque,
            saw_opaque_sink || creep_sank_depth_u >= 40,
            creep_sank_depth_u >= 40,
            creep_corpse_active,
            live.cast().has_corpse(creep_id),
            creep_still_drawn,
        ),
        Expected::contract(
            "corpses keep opaque tint=[1;4], descend cleanly at dota_unit_sink_speed after dota_unit_sink_delay, and retire after full sink",
            (true, true, true, true, false, false),
        ),
    );

    // Structures and illusions MUST NOT leave corpses.
    let tower_id = live.world_view(at(nanos)).and_then(|v| {
        v.units
            .iter()
            .find(|u| u.kind == dotaoss_proto::UnitKind::Tower && u.team == Team::Dire)
            .map(|u| u.id)
    });
    let mut structure_left_corpse = false;
    if let Some(tid) = tower_id {
        let stamp = live
            .session()
            .snapshot(at(nanos))
            .frame
            .expect("frame")
            .presented();
        live.input(
            at(nanos),
            Input::Play(
                stamp,
                Action::Cheat(Cheat::Destroy {
                    target: Target::Unit(tid),
                }),
            ),
        )
        .expect("destroy tower");
        for _ in 0..10 {
            let _ = step_client(&mut live, &mut nanos, 33_333_333);
            if live.cast().has_corpse(tid) {
                structure_left_corpse = true;
            }
        }
    }
    // Spawn an allied Naga Siren in Hero Demo, cast Mirror Image (AbilitySlot(0)) to create
    // real illusions (`u.is_illusion == true`), destroy an illusion, and assert zero corpse.
    let stamp = live
        .session()
        .snapshot(at(nanos))
        .frame
        .expect("frame")
        .presented();
    live.input(
        at(nanos),
        Input::Play(
            stamp,
            Action::Cheat(Cheat::CreateHero {
                hero: HeroId::NAGA_SIREN,
                enemy: false,
                at: enemy_pos,
            }),
        ),
    )
    .expect("spawn Naga Siren");
    let mut naga_id = None;
    for _ in 0..10 {
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
        if let Some(view) = live.world_view(at(nanos))
            && let Some(u) = view
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::NAGA_SIREN) && !u.is_illusion)
        {
            naga_id = Some(u.id);
            break;
        }
    }
    let mut illusion_seen = false;
    let mut illusion_left_corpse = false;
    if let Some(nid) = naga_id {
        let stamp = live
            .session()
            .snapshot(at(nanos))
            .frame
            .expect("frame")
            .presented();
        live.input(at(nanos), Input::Select(stamp, nid))
            .expect("select Naga");
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
        let stamp = live
            .session()
            .snapshot(at(nanos))
            .frame
            .expect("frame")
            .presented();
        live.input(
            at(nanos),
            Input::Play(
                stamp,
                Action::UnitCheat {
                    cheat: Cheat::Levels { count: 6 },
                    skip_own_hero: false,
                },
            ),
        )
        .expect("level Naga");
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
        let stamp = live
            .session()
            .snapshot(at(nanos))
            .frame
            .expect("frame")
            .presented();
        live.input(
            at(nanos),
            Input::Play(
                stamp,
                Action::UnitCheat {
                    cheat: Cheat::MaxAbilities,
                    skip_own_hero: false,
                },
            ),
        )
        .expect("max Naga abilities");
        for _ in 0..4 {
            let _ = step_client(&mut live, &mut nanos, 33_333_333);
        }
        let stamp = live
            .session()
            .snapshot(at(nanos))
            .frame
            .expect("frame")
            .presented();
        live.input(
            at(nanos),
            Input::Play(
                stamp,
                Action::Cast(dotaoss_proto::AbilitySlot::of::<0>(), Target::None),
            ),
        )
        .expect("cast Mirror Image");
        let mut illu_id = None;
        for _ in 0..60 {
            let _ = step_client(&mut live, &mut nanos, 33_333_333);
            if let Some(view) = live.world_view(at(nanos))
                && let Some(u) = view.units.iter().find(|u| u.is_illusion)
            {
                illu_id = Some(u.id);
                break;
            }
        }
        if let Some(iid) = illu_id {
            illusion_seen = true;
            let stamp = live
                .session()
                .snapshot(at(nanos))
                .frame
                .expect("frame")
                .presented();
            live.input(
                at(nanos),
                Input::Play(
                    stamp,
                    Action::Cheat(Cheat::Destroy {
                        target: Target::Unit(iid),
                    }),
                ),
            )
            .expect("destroy illusion");
            for _ in 0..10 {
                let _ = step_client(&mut live, &mut nanos, 33_333_333);
                if live.cast().has_corpse(iid) {
                    illusion_left_corpse = true;
                }
            }
        }
        let stamp = live
            .session()
            .snapshot(at(nanos))
            .frame
            .expect("frame")
            .presented();
        drop(live.input(at(nanos), Input::Select(stamp, sf_id)));
    }
    expect(
        (structure_left_corpse, illusion_seen, illusion_left_corpse),
        Expected::contract(
            "destroyed structures and Manta illusions leave zero corpses",
            (false, true, false),
        ),
    );

    // Immediate clear on Respawn: kill player hero SF, confirm corpse appears, then Respawn immediately.
    let stamp = live
        .session()
        .snapshot(at(nanos))
        .frame
        .expect("frame")
        .presented();
    live.input(at(nanos), Input::Play(stamp, Action::Cheat(Cheat::Suicide)))
        .expect("suicide SF");
    let mut sf_corpse_seen = false;
    for _ in 0..16 {
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
        if live.cast().has_corpse(sf_id) {
            sf_corpse_seen = true;
            break;
        }
    }
    let stamp = live
        .session()
        .snapshot(at(nanos))
        .frame
        .expect("frame")
        .presented();
    live.input(at(nanos), Input::Play(stamp, Action::Cheat(Cheat::Respawn)))
        .expect("respawn SF");
    let mut sf_respawned_clean = false;
    for _ in 0..16 {
        let _ = step_client(&mut live, &mut nanos, 33_333_333);
        let sf_alive = live
            .world_view(at(nanos))
            .is_some_and(|v| v.unit(sf_id).is_some_and(|u| u.hp > 0));
        if sf_alive && !live.cast().has_corpse(sf_id) {
            sf_respawned_clean = true;
            break;
        }
    }
    expect(
        (sf_corpse_seen, sf_respawned_clean),
        Expected::contract(
            "hero corpse renders on death and clears immediately upon respawn",
            (true, true),
        ),
    );

    // --- Part 2: TRUE Live == Replay parity on the EXACT same recorded match ---
    {
        use dotaoss_proto::Role;
        use gemdota2_engine::api::Phase;

        let scratch = Scratch::new("corpse_live_replay_parity");
        let parity_path = scratch.join("match.drp");
        drop(std::fs::remove_file(&parity_path));

        let send_all = |client: &mut Client, wire: &mut gemdota2_testkit::RawWire| {
            client
                .send_all(|msg| wire.send(msg))
                .expect("send outbound client msgs");
        };
        fn pump_until(
            client: &mut Client,
            wire: &mut gemdota2_testkit::RawWire,
            p_nanos: &mut u64,
            label: &str,
            mut pred: impl FnMut(&Client, gemdota2_engine::api::Instant) -> bool,
        ) {
            for _ in 0..80 {
                let mut c = Clock::new(Manual { nanos: *p_nanos });
                let t = c.now().expect("manual clock");
                if pred(client, t) {
                    return;
                }
                client
                    .send_all(|msg| wire.send(msg))
                    .expect("send outbound client msgs");
                if let Some(msg) = wire.recv().expect("recv server msg") {
                    *p_nanos += 1_000_000;
                    let mut c2 = Clock::new(Manual { nanos: *p_nanos });
                    client
                        .on_server_msg(c2.now().expect("manual clock"), msg)
                        .expect("ingest server msg");
                }
            }
            panic!("timed out waiting for {label}");
        }

        let live_corpse_tick;
        let live_corpse_game_time;
        let live_lina_id;
        let live_corpse_digest;
        let live_corpse_palette;
        let live_corpse_z;
        {
            let server = gemdota2_testkit::Server::solo_cheats_recording(parity_path.clone());
            let mut p_nanos = 1_000_000_000_u64;
            let mut rad = Client::new(Match::network(), at(p_nanos), [1280, 720]);
            rad.mount_pack(at(p_nanos), pack.clone())
                .expect("mount rad pack");
            let mut rad_wire = server.connect_wire();
            rad.input(
                at(p_nanos),
                Input::Connect {
                    name: "LiveRad".into(),
                    role: Role::Player,
                },
            )
            .expect("connect rad");
            pump_until(
                &mut rad,
                &mut rad_wire,
                &mut p_nanos,
                "rad lobby",
                |c, _| c.phase() == Phase::Lobby,
            );

            let mut dire_wire = server.connect_wire();
            let mut dire = Client::new(Match::network(), at(p_nanos), [1280, 720]);
            dire.input(
                at(p_nanos),
                Input::Connect {
                    name: "LiveDire".into(),
                    role: Role::Player,
                },
            )
            .expect("connect dire");
            send_all(&mut dire, &mut dire_wire);
            pump_until(
                &mut rad,
                &mut rad_wire,
                &mut p_nanos,
                "rad selecting",
                |c, _| c.phase() == Phase::Selecting,
            );
            pump_until(
                &mut dire,
                &mut dire_wire,
                &mut p_nanos,
                "dire selecting",
                |c, _| c.phase() == Phase::Selecting,
            );
            rad.input(at(p_nanos), Input::LockIn(HeroId::SHADOW_FIEND))
                .expect("lock SF");
            dire.input(at(p_nanos), Input::LockIn(HeroId::LINA))
                .expect("lock Lina");
            send_all(&mut rad, &mut rad_wire);
            send_all(&mut dire, &mut dire_wire);
            pump_until(
                &mut rad,
                &mut rad_wire,
                &mut p_nanos,
                "rad playing",
                |c, t| c.phase() == Phase::Playing && c.session().snapshot(t).frame.is_some(),
            );
            pump_until(
                &mut dire,
                &mut dire_wire,
                &mut p_nanos,
                "dire playing",
                |c, t| c.phase() == Phase::Playing && c.session().snapshot(t).frame.is_some(),
            );

            let step_net = |rad: &mut Client,
                            rad_wire: &mut gemdota2_testkit::RawWire,
                            dire: &mut Client,
                            dire_wire: &mut gemdota2_testkit::RawWire,
                            p_nanos: &mut u64| {
                *p_nanos += 33_333_334;
                let t = at(*p_nanos);
                let rad_before = rad.session().app().latest_tick();
                let dire_before = dire.session().app().latest_tick();
                drop(rad.input(t, Input::EndTurn));
                drop(dire.input(t, Input::EndTurn));
                send_all(rad, rad_wire);
                send_all(dire, dire_wire);
                for _ in 0..16 {
                    if rad.session().app().latest_tick() != rad_before {
                        break;
                    }
                    if let Some(msg) = rad_wire.recv().expect("recv rad") {
                        rad.on_server_msg(t, msg).expect("ingest rad");
                    }
                }
                for _ in 0..16 {
                    if dire.session().app().latest_tick() != dire_before {
                        break;
                    }
                    if let Some(msg) = dire_wire.recv().expect("recv dire") {
                        dire.on_server_msg(t, msg).expect("ingest dire");
                    }
                }
                super::pack_cache::pump_client_needed(rad, &cache, &pack, t);
                rad.hydrate_pack(t);
                rad.advance_frame(t).expect("rad advance");
                rad.prepare_frame(t).expect("rad prepare")
            };

            // Teleport both heroes next to Radiant Mid T1 in open vision, let rigs hydrate, then kill Lina live.
            let (t1_x, t1_y) = rad
                .world_view(at(p_nanos))
                .expect("rad initial view")
                .units
                .iter()
                .filter(|u| u.team == Team::Radiant && u.kind == dotaoss_proto::UnitKind::Tower)
                .min_by_key(|u| {
                    let dx = (u.pos.x.raw >> 16) + 500;
                    let dy = (u.pos.y.raw >> 16) + 500;
                    i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy)
                })
                .map(|u| (u.pos.x.raw >> 16, u.pos.y.raw >> 16))
                .expect("Radiant Mid T1 tower");
            let mid_sf = Vec2::from_ints(t1_x + 40, t1_y - 120);
            let mid_lina = Vec2::from_ints(t1_x + 210, t1_y + 20);
            let rs = rad
                .session()
                .snapshot(at(p_nanos))
                .frame
                .expect("rad frame")
                .presented();
            rad.input(
                at(p_nanos),
                Input::Play(rs, Action::Cheat(Cheat::Teleport { at: mid_sf })),
            )
            .expect("tp sf");
            let ds = dire
                .session()
                .snapshot(at(p_nanos))
                .frame
                .expect("dire frame")
                .presented();
            dire.input(
                at(p_nanos),
                Input::Play(ds, Action::Cheat(Cheat::Teleport { at: mid_lina })),
            )
            .expect("tp lina");
            for _ in 0..10 {
                let _ = step_net(
                    &mut rad,
                    &mut rad_wire,
                    &mut dire,
                    &mut dire_wire,
                    &mut p_nanos,
                );
            }
            live_lina_id = rad
                .world_view(at(p_nanos))
                .expect("rad view")
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::LINA))
                .expect("Lina visible to live Radiant")
                .id;
            let ds = dire
                .session()
                .snapshot(at(p_nanos))
                .frame
                .expect("dire frame")
                .presented();
            dire.input(at(p_nanos), Input::Play(ds, Action::Cheat(Cheat::Suicide)))
                .expect("Lina live suicide");

            let lina_inst_key = InstanceKey {
                slot: live_lina_id.index(),
                generation: live_lina_id.generation(),
            };
            let mut captured = None;
            let mut corpse_frames = 0u32;
            for _ in 0..30 {
                let prep = step_net(
                    &mut rad,
                    &mut rad_wire,
                    &mut dire,
                    &mut dire_wire,
                    &mut p_nanos,
                );
                if rad.cast().has_corpse(live_lina_id)
                    && let Some(prep) = prep
                    && let Some(base) =
                        prep.draw.actors.iter().find(|a| {
                            a.draw_key.instance_key == lina_inst_key && a.draw_key.part == 0
                        })
                    && let Some(pal) = rad.actor_pose_palette(live_lina_id)
                {
                    let gt = rad
                        .session()
                        .snapshot(at(p_nanos))
                        .frame
                        .expect("rad frame")
                        .game_time();
                    corpse_frames += 1;
                    captured = Some((
                        prep.cut.tick,
                        gt,
                        base.anim_digest,
                        pal,
                        base.instance.from.origin[2],
                    ));
                    if corpse_frames >= 12 {
                        break;
                    }
                }
            }
            let (ct, gt, cd, cp, cz) =
                captured.expect("live client rendered Lina ACT_DOTA_DIE corpse");
            live_corpse_tick = ct;
            live_corpse_game_time = gt;
            live_corpse_digest = cd;
            live_corpse_palette = cp;
            live_corpse_z = cz;

            drop(rad.input(at(p_nanos), Input::Leave));
            drop(dire.input(at(p_nanos), Input::EndTurn));
            send_all(&mut rad, &mut rad_wire);
            send_all(&mut dire, &mut dire_wire);
            pump_until(
                &mut rad,
                &mut rad_wire,
                &mut p_nanos,
                "rad ended",
                |c, _| matches!(c.phase(), Phase::Ended(_)),
            );
        }

        let drp_bytes = std::fs::read(&parity_path).expect("read live-recorded drp");
        drop(std::fs::remove_file(&parity_path));
        let mut rp_nanos = 1_000_000_000_u64;
        let mut rep = Client::new(
            Match::recording(drp_bytes, at(rp_nanos), Perspective::Team(Team::Radiant))
                .expect("open live-recorded replay"),
            at(rp_nanos),
            [1280, 720],
        );
        rep.mount_pack(at(rp_nanos), pack.clone())
            .expect("mount replay pack");
        let lina_inst_key = InstanceKey {
            slot: live_lina_id.index(),
            generation: live_lina_id.generation(),
        };
        // Seek cleanly before death so Replay starts at fraction=0 on an integer tick,
        // then advance continuously through death to exact `live_corpse_game_time`.
        let seek_before = live_corpse_tick.saturating_sub(25);
        rep.input(
            at(rp_nanos),
            Input::Transport(Control::Seek(Tick::new(seek_before))),
        )
        .expect("seek before live death");
        let _ = step_client(&mut rep, &mut rp_nanos, 1_000);
        let mut replay_match = None;
        for _ in 0..80 {
            if let Some(prep) = step_client(&mut rep, &mut rp_nanos, 33_333_333)
                && prep.cut.tick == live_corpse_tick
            {
                let rep_gt = rep
                    .session()
                    .snapshot(at(rp_nanos))
                    .frame
                    .expect("rep frame")
                    .game_time();
                let matched_prep = if live_corpse_game_time.micros() > rep_gt.micros() {
                    let delta_ns = (live_corpse_game_time.micros() - rep_gt.micros()) as u64 * 1000;
                    step_client(&mut rep, &mut rp_nanos, delta_ns).unwrap_or(prep)
                } else {
                    prep
                };
                let final_rep_gt = rep
                    .session()
                    .snapshot(at(rp_nanos))
                    .frame
                    .expect("rep frame")
                    .game_time();
                expect(
                    final_rep_gt.micros(),
                    Expected::contract(
                        "replay and live sample identical GameTime for corpse parity",
                        live_corpse_game_time.micros(),
                    ),
                );
                if let Some(base) = matched_prep
                    .draw
                    .actors
                    .iter()
                    .find(|a| a.draw_key.instance_key == lina_inst_key && a.draw_key.part == 0)
                    && let Some(pal) = rep.actor_pose_palette(live_lina_id)
                {
                    replay_match = Some((base.anim_digest, pal, base.instance.from.origin[2]));
                    break;
                }
            }
        }
        let (rep_digest, rep_palette, rep_z) =
            replay_match.expect("replay rendered Lina corpse at exact live_corpse_tick");
        expect(
            (
                rep_digest == live_corpse_digest,
                rep_palette == live_corpse_palette,
                rep_z == live_corpse_z,
            ),
            Expected::contract(
                "true Live match and Replay playback of the same recorded .drp produce bit-identical ACT_DOTA_DIE corpse digest, pose palette, and terrain Z",
                (true, true, true),
            ),
        );
    }

    // --- Part 3: Replay continuous vs Seek-backwards clear vs Seek-forward bit-exact parity + FoW ---
    let rec = cases::death_corpse_replay();
    let rec_lina_key = InstanceKey {
        slot: rec.lina_id.index(),
        generation: rec.lina_id.generation(),
    };
    let mut r_nanos = 1_000_000_000_u64;
    let mut replay = Client::new(
        Match::recording(
            rec.bytes.clone(),
            at(r_nanos),
            Perspective::Team(Team::Radiant),
        )
        .expect("open death replay"),
        at(r_nanos),
        [1280, 720],
    );
    replay
        .mount_pack(at(r_nanos), pack.clone())
        .expect("mount replay pack");
    replay
        .input(
            at(r_nanos),
            Input::Transport(Control::Seek(Tick::new(rec.alive_tick))),
        )
        .expect("seek alive_tick");
    let _ = step_client(&mut replay, &mut r_nanos, 16_000_000);
    // Play forward continuously past death_tick to corpse_tick.
    let mut cont_digest = None;
    for _ in 0..80 {
        if let Some(prep) = step_client(&mut replay, &mut r_nanos, 33_333_333)
            && replay
                .world_view(at(r_nanos))
                .is_some_and(|v| v.tick.index() >= rec.corpse_tick)
        {
            cont_digest = prep
                .draw
                .actors
                .iter()
                .find(|a| a.draw_key.instance_key == rec_lina_key && a.draw_key.part == 0)
                .map(|a| a.anim_digest);
            break;
        }
    }
    let cont_palette = replay
        .actor_pose_palette(rec.lina_id)
        .expect("continuous replay corpse palette");
    let cont_tick = replay
        .world_view(at(r_nanos))
        .expect("cont view")
        .tick
        .index();

    // Seek backwards before death: corpse MUST clear immediately and Lina must be alive.
    replay
        .input(
            at(r_nanos),
            Input::Transport(Control::Seek(Tick::new(rec.alive_tick))),
        )
        .expect("seek rewind before death");
    let _ = step_client(&mut replay, &mut r_nanos, 16_000_000);
    let corpse_after_rewind = replay.cast().has_corpse(rec.lina_id);
    let alive_after_rewind = replay
        .world_view(at(r_nanos))
        .is_some_and(|v| v.unit(rec.lina_id).is_some());

    // Replay forward again from `alive_tick` to the exact same tick `cont_tick`:
    // corpse pose & digest MUST match the first playback bit-for-bit!
    let mut replay2_digest = None;
    for _ in 0..80 {
        if let Some(prep) = step_client(&mut replay, &mut r_nanos, 33_333_333)
            && replay
                .world_view(at(r_nanos))
                .is_some_and(|v| v.tick.index() >= cont_tick)
        {
            replay2_digest = prep
                .draw
                .actors
                .iter()
                .find(|a| a.draw_key.instance_key == rec_lina_key && a.draw_key.part == 0)
                .map(|a| a.anim_digest);
            break;
        }
    }
    let replay2_palette = replay
        .actor_pose_palette(rec.lina_id)
        .expect("replayed corpse palette");

    // Seek before unseen_death_tick and play forward THROUGH the Dire fountain creep death
    // (completely inside Radiant Fog of War): Radiant perspective MUST NOT spawn any phantom corpse!
    replay
        .input(
            at(r_nanos),
            Input::Transport(Control::Seek(Tick::new(
                rec.unseen_death_tick.saturating_sub(12),
            ))),
        )
        .expect("seek before unseen_death_tick");
    let mut max_unseen_corpses = 0usize;
    for _ in 0..24 {
        let _ = step_client(&mut replay, &mut r_nanos, 33_333_333);
        max_unseen_corpses = max_unseen_corpses.max(replay.cast().active_corpse_count());
        if replay
            .world_view(at(r_nanos))
            .is_some_and(|v| v.tick.index() >= rec.unseen_death_tick)
        {
            break;
        }
    }

    expect(
        (
            corpse_after_rewind,
            alive_after_rewind,
            cont_digest.is_some() && replay2_digest == cont_digest,
            replay2_palette == cont_palette,
            max_unseen_corpses,
        ),
        Expected::contract(
            "replay rewind clears corpse, re-playback matches ACT_DOTA_DIE bit-for-bit, and Fog-of-War unseen deaths spawn zero corpses",
            (false, true, true, true, 0),
        ),
    );
}

#[cfg(feature = "render")]
#[test]
fn attack_animation_rate_scales_with_attack_speed_and_keeps_natural_recovery_for_muerta() {
    use dotaoss_proto::{ActionPhase, Cheat, HeroId, ItemId, MapId, Target, Vec2};
    use gemdota2_cooker::{CookOptions, HeroSelection};
    use gemdota2_engine::api::{Action, Input};
    use gemdota2_feed::{LocalConfig, Match};
    use gemdota2_testkit::resolve_dota_dir;

    let native = super::deterministic_capture::native_harness();
    let mut opts = CookOptions::for_map(
        resolve_dota_dir(),
        gemdota2_cooker::MapChoice::Demo,
        HeroSelection::List(
            ["npc_dota_hero_muerta", "npc_dota_hero_axe"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        ),
    );
    opts.include_audio = false;
    opts.tier = native.asset_tier();
    let pack_dir = super::pack_cache::ensure_dual_pack(&opts);
    let cache = gemdota2_assets::Cache::new(&pack_dir);
    let pack = std::sync::Arc::new(cache.open_current().expect("open muerta pack"));

    let at = |nanos: u64| {
        let mut c = Clock::new(Manual { nanos });
        c.now().expect("manual clock")
    };

    let _gpu = super::gpu_permit();
    let mut nanos = 1_000_000_000_u64;
    let viewport = [1280, 720];
    let mut presenter = gemdota2_present::Presenter::new(
        Match::local(
            LocalConfig::hero_demo(MapId::DEMO, HeroId::MUERTA, "Tester"),
            at(nanos),
        )
        .expect("start local demo"),
        at(nanos),
        viewport,
    );
    native
        .mount_pack_cached(presenter.client_mut(), at(nanos), &pack_dir)
        .expect("mount");
    presenter
        .attach_render_device(
            native.render_device(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
            viewport,
            gemdota2_render::Batching::Indirect,
        )
        .expect("attach");
    let screen = native.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("muerta_attack_screen"),
        size: wgpu::Extent3d {
            width: viewport[0],
            height: viewport[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let screen_view = screen.create_view(&wgpu::TextureViewDescriptor::default());
    let step = |presenter: &mut gemdota2_present::Presenter, nanos: &mut u64| {
        *nanos += 33_333_333;
        let t = at(*nanos);
        super::pack_cache::pump_client_needed(presenter.client_mut(), &cache, &pack, t);
        presenter.hydrate_pack(t);
        presenter.present(t, &screen_view).expect("present");
        t
    };
    let read_screen = || {
        let row = viewport[0] * 4;
        let bytes = u64::from(row * viewport[1]);
        let buf = native.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("muerta_readback"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut enc = native
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        enc.copy_texture_to_buffer(
            screen.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(viewport[1]),
                },
            },
            screen.size(),
        );
        native.queue().submit([enc.finish()]);
        super::effects::device::read(native.device(), native.queue(), &buf, bytes)
    };
    for _ in 0..16 {
        step(&mut presenter, &mut nanos);
    }

    let play = |presenter: &mut gemdota2_present::Presenter, nanos: &mut u64, action: Action| {
        let t = at(*nanos);
        let stamp = presenter
            .client()
            .session()
            .snapshot(t)
            .frame
            .expect("frame")
            .presented();
        presenter
            .input(t, Input::Play(stamp, action))
            .expect("order");
    };
    let muerta_pos = presenter
        .client()
        .world_view(at(nanos))
        .expect("view")
        .units
        .iter()
        .find(|u| u.hero == Some(HeroId::MUERTA))
        .expect("muerta")
        .pos;
    let enemy_spot = Vec2::from_ints((muerta_pos.x.raw >> 16) + 320, muerta_pos.y.raw >> 16);
    presenter.focus_point(
        at(nanos),
        Vec2::from_ints((muerta_pos.x.raw >> 16) + 120, muerta_pos.y.raw >> 16),
    );
    play(
        &mut presenter,
        &mut nanos,
        Action::Cheat(Cheat::CreepSpawning { on: false }),
    );
    play(
        &mut presenter,
        &mut nanos,
        Action::Cheat(Cheat::CreateHero {
            hero: HeroId::AXE,
            enemy: true,
            at: enemy_spot,
        }),
    );
    play(
        &mut presenter,
        &mut nanos,
        Action::Cheat(Cheat::Levels { count: 10 }),
    );
    play(
        &mut presenter,
        &mut nanos,
        Action::Cheat(Cheat::MaxAbilities),
    );
    for _ in 0..15 {
        step(&mut presenter, &mut nanos);
    }

    let t = at(nanos);
    let view = presenter.client().world_view(t).expect("view");
    let muerta_id = view
        .units
        .iter()
        .find(|u| u.hero == Some(HeroId::MUERTA))
        .expect("muerta")
        .id;
    let axe_id = view
        .units
        .iter()
        .find(|u| u.hero == Some(HeroId::AXE))
        .expect("axe")
        .id;
    let capture_dir = super::deterministic_capture::capture_out_dir();

    let sample_attack_rates = |presenter: &mut gemdota2_present::Presenter,
                               nanos: &mut u64,
                               tag: &str|
     -> (Vec<f32>, Vec<f32>) {
        play(presenter, nanos, Action::Attack(Target::Unit(axe_id)));
        let mut windup_rates = Vec::new();
        let mut backswing_rates = Vec::new();
        let mut saved_windup = false;
        let mut saved_backswing = false;
        for _ in 0..90 {
            let now = step(presenter, nanos);
            let Some(v) = presenter.client().world_view(now) else {
                continue;
            };
            let Some(u) = v.unit(muerta_id) else {
                continue;
            };
            let Some(rate) = presenter.client().cast().sequence_rate(muerta_id) else {
                continue;
            };
            let speed = rate.clip as f32 / rate.game.get() as f32;
            match u.action.map(|p| p.phase) {
                Some(ActionPhase::AttackWindup) => {
                    windup_rates.push(speed);
                    if !saved_windup && windup_rates.len() == 4 {
                        saved_windup = true;
                        if let Some(out) = &capture_dir {
                            std::fs::create_dir_all(out.join("muerta_attack"))
                                .expect("mkdir muerta_attack");
                            let px = read_screen();
                            gemdota2_testkit::capture::save_png(
                                &out.join("muerta_attack").join(format!("{tag}_windup.png")),
                                viewport[0],
                                viewport[1],
                                &px,
                            )
                            .expect("save windup png");
                        }
                    }
                }
                Some(ActionPhase::AttackBackswing) => {
                    backswing_rates.push(speed);
                    if !saved_backswing && backswing_rates.len() == 4 {
                        saved_backswing = true;
                        if let Some(out) = &capture_dir {
                            std::fs::create_dir_all(out.join("muerta_attack"))
                                .expect("mkdir muerta_attack");
                            let px = read_screen();
                            gemdota2_testkit::capture::save_png(
                                &out.join("muerta_attack")
                                    .join(format!("{tag}_backswing.png")),
                                viewport[0],
                                viewport[1],
                                &px,
                            )
                            .expect("save backswing png");
                        }
                    }
                }
                _ => {}
            }
        }
        (windup_rates, backswing_rates)
    };

    // 1. Base attack speed (~100-140 AS) with Gunslinger active.
    let (base_windup, base_backswing) = sample_attack_rates(&mut presenter, &mut nanos, "base");
    let base_w = base_windup.first().copied().expect("base windup rate");
    let base_b_max = base_backswing.iter().copied().fold(0.0_f32, f32::max);
    let base_b_min = base_backswing.iter().copied().fold(f32::INFINITY, f32::min);

    // 2. Boost attack speed dramatically with 4 Moon Shards (+560 AS -> ~4x+ rate).
    let moon_shard = ItemId::from_key("item_moon_shard").expect("moon shard");
    for _ in 0..4 {
        play(
            &mut presenter,
            &mut nanos,
            Action::Cheat(Cheat::Item { item: moon_shard }),
        );
    }
    for _ in 0..8 {
        step(&mut presenter, &mut nanos);
    }
    let (fast_windup, fast_backswing) = sample_attack_rates(&mut presenter, &mut nanos, "fast");
    let fast_w = fast_windup.first().copied().expect("fast windup rate");
    let fast_b_max = fast_backswing.iter().copied().fold(0.0_f32, f32::max);

    expect(
        (
            !base_backswing.is_empty(),
            (base_b_max - base_w).abs() < 0.05 && (base_b_min - base_w).abs() < 0.05,
            base_b_max < 2.5,
            fast_w > base_w * 2.0,
            !fast_backswing.is_empty() && (fast_b_max - fast_w).abs() < 0.05,
        ),
        Expected::contract(
            "Muerta attack backswing stays at the AS-scaled windup rate (no 8x flourish speed-up) and scales up cleanly with Moon Shards",
            (true, true, true, true, true),
        ),
    );
}
