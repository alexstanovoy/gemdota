use dotaoss_proto::{
    AbilityId, AbilitySlot, AbilityView, Cheat, EventKind, Fixed, HeroId, ItemId, RuneKind, SlotId,
    Team, Vec2,
};
use gemdota2_audio::{
    ANNOUNCER, Action, Audience, Bindings, Book, Cast, Catalog, Clip, Cooker, Epoch, Key,
    MapAmbience, Media, Perspective, Phonemes, Point, Routing, Sample, Seed, SoundBank, Source,
    Trigger, VoiceBank, Zone,
};
use gemdota2_engine::api::{
    Action as Order, Clock, Input, Marker, Soundtrack, Speed, TerrainGrid, TickRate,
};
use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{Client, Expected, Manual, Server, expect};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

fn shared_axe_audio() -> &'static (gemdota2_testkit::Install, Cooker, Vec<u8>, Vec<u8>) {
    static SHARED: OnceLock<(gemdota2_testkit::Install, Cooker, Vec<u8>, Vec<u8>)> =
        OnceLock::new();
    SHARED.get_or_init(|| {
        let install = gemdota2_testkit::Install::open();
        let mut read = |path: &str| install.read(path);
        let mut cooker = Cooker::default();
        cooker
            .load(&mut read, "soundevents/soundevents_manifest.vrman")
            .unwrap();
        cooker
            .npc(
                &mut read,
                "scripts/npc/heroes/npc_dota_hero_axe.txt",
                "npc_dota_hero_axe",
            )
            .unwrap();
        let mixers = read("scripts/soundmixers.txt").unwrap();
        let vmix = read("sounds/graphs/__main__.vmix_c").unwrap();
        (install, cooker, mixers, vmix)
    })
}

fn install_event(root: &str) -> (Arc<Catalog>, Media) {
    install_events([root])
}

fn install_events<const N: usize>(roots: [&str; N]) -> (Arc<Catalog>, Media) {
    let (install, cooker, mixers, vmix) = shared_axe_audio();
    let routing = Routing::read(mixers, Some(vmix)).unwrap();
    let catalog = Catalog::compile(&cooker.graph, routing, roots).unwrap();
    let mut media = Media::new(16 << 20);
    for id in catalog.clips() {
        media
            .insert(
                id,
                Clip::decode(&install.read(catalog.path(id)).unwrap()).unwrap(),
            )
            .unwrap();
    }
    (Arc::new(catalog), media)
}

#[test]
fn a_projected_marker_reaches_the_engine_audio_stream_without_a_render() {
    let (catalog, media) = install_event("Hero_Axe.Attack");
    let event = catalog.event("Hero_Axe.Attack").unwrap();
    let marker = Marker {
        event,
        key: Key {
            occurrence: 8,
            role: 2,
            marker: 1,
            layer: 0,
        },
        audience: Audience::Player(1),
        source: Some(Source::WorldPoint(Point([1_500_000, 0, 0]))),
    };
    for (speed, onset) in [(Speed::Normal, 19_600), (Speed::Eight, 2_450)] {
        let mut audio = Soundtrack::new(
            catalog.clone(),
            Epoch::default(),
            Perspective::Player { seat: 1, team: 0 },
            Seed {
                match_id: 3,
                perspective: 1,
            },
            TickRate::new(30).unwrap(),
            0,
        );
        audio.speed(Some(speed)).unwrap();
        audio.schedule(12, 16384, marker).unwrap();
        audio
            .schedule(
                12,
                16384,
                Marker {
                    audience: Audience::Withheld,
                    ..marker
                },
            )
            .unwrap();
        audio.commit_until(Sample(onset), &media).unwrap();
        expect(
            audio
                .commands()
                .iter()
                .any(|c| matches!(c.action, Action::Start(_))),
            Expected::contract("half-open commit", false),
        );
        audio.commit_until(Sample(onset + 1), &media).unwrap();
        let starts = audio
            .drain()
            .filter_map(|c| match c.action {
                Action::Start(s) => Some((c.header.at, c.header.key, catalog.name(s.event))),
                _ => None,
            })
            .collect::<Vec<_>>();
        expect(
            starts,
            Expected::contract(
                "review §6, tick 12¼ at 48 kHz",
                // The installed root enables Impact and Post. Impact also
                // enables Damage_Melee.Gore. Only Post has a delay (50 ms).
                vec![
                    (Sample(onset), marker.key, "Hero_Axe.Attack"),
                    (Sample(onset), marker.key, "Hero_Axe.Attack.Impact"),
                    (Sample(onset), marker.key, "Damage_Melee.Gore"),
                ],
            ),
        );
        let delay = match speed {
            Speed::Normal => 2400,
            Speed::Eight => 300,
            _ => unreachable!(),
        };
        audio
            .commit_until(Sample(onset + delay + 1), &media)
            .unwrap();
        let delayed = audio
            .drain()
            .filter_map(|c| match c.action {
                Action::Start(s) => Some((c.header.at, catalog.name(s.event))),
                _ => None,
            })
            .collect::<Vec<_>>();
        expect(
            delayed,
            Expected::contract(
                "game_sounds_axe.vsndevts, Post.delay = 0.05 s",
                vec![(Sample(onset + delay), "Hero_Axe.Attack.Post")],
            ),
        );
    }
}

#[test]
fn a_clip_that_was_chosen_is_asked_for_before_every_take_of_the_cues_to_come() {
    let roots = ["Creep_Good_Melee.Attack", "Hero_Axe.Berserkers_Call"];
    let (catalog, _) = install_events(roots);
    let [blow, call] = roots.map(|root| catalog.event(root).unwrap());
    let clips = |event| {
        let mut clips = std::collections::BTreeSet::new();
        catalog.reachable_clips(event, &mut clips);
        Vec::from_iter(clips)
    };
    let mut audio = Soundtrack::new(
        catalog.clone(),
        Epoch::default(),
        Perspective::Player { seat: 1, team: 0 },
        Seed {
            match_id: 3,
            perspective: 1,
        },
        TickRate::new(30).unwrap(),
        0,
    );
    let cue = |audio: &mut Soundtrack, tick: i64, event, occurrence| {
        let marker = Marker {
            event,
            key: Key {
                occurrence,
                ..Key::default()
            },
            audience: Audience::Player(1),
            source: Some(Source::WorldPoint(Point([0; 3]))),
        };
        audio.schedule(tick, 0, marker).unwrap();
    };
    cue(&mut audio, 0, call, 0);
    audio.commit_until(Sample(1), &Media::new(0)).unwrap();
    for occurrence in 1..=3 {
        cue(&mut audio, 30, blow, occurrence);
    }
    let (chosen, takes) = (clips(call), clips(blow));
    expect(
        (takes.len() >= 8, takes < chosen, audio.waiting_count()),
        Expected::self_check(
            "the call waits for its clip, which is numbered after the many takes of a blow",
            (true, true, 1),
        ),
    );
    expect(
        [audio.needed_clips(false), audio.needed_clips(true)],
        Expected::contract(
            "the clip of the call alone, and before the takes when there is room to guess",
            [chosen.clone(), [chosen, takes].concat()],
        ),
    );
}

#[test]
fn live_cast_commit_uses_the_typed_registry_and_a_projected_emitter() {
    use dotaoss_proto::{AbilityId, AbilitySlot, EventKind, HeroId, SlotId, Target};
    use gemdota2_engine::api::{Action as Intent, Input};
    use gemdota2_testkit::{Client, Server};
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let rate = player.app().rate().unwrap();
    let frame = player.frame();
    let id = frame.hero(SlotId::of::<0>()).unwrap().observation().id;
    let (mut track, catalog, media, follow, event_name) = local_call(id, rate);
    let stamp = frame.presented();
    player.act(Input::Play(stamp, Intent::Learn(AbilitySlot::of::<0>())));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    let stamp = player.frame().presented();
    player.act(Input::Play(
        stamp,
        Intent::Cast(AbilitySlot::of::<0>(), Target::None),
    ));
    let mut commit = None;
    for _ in 0..rate.per_second() {
        Client::step_observing(&mut player, &mut other, |context| {
            for fact in context.facts() {
                if matches!(fact.event(),EventKind::AbilityCast{caster,ability:AbilityId::BERSERKERS_CALL,..} if *caster==id)
                {
                    // The demo horn is at tick one. Count from that observation
                    // independently of the presentation and audio time maps.
                    let tick = fact.tick().index();
                    commit = Some((
                        Sample((u64::from(tick) - 1) * 48_000 / u64::from(rate.per_second())),
                        (u64::from(tick) << 32) | u64::from(fact.ordinal()),
                    ));
                }
            }
            track
                .commits(context, Audience::Player(0), 0, |_| None)
                .unwrap();
        });
        if commit.is_some() {
            break;
        }
    }
    let (sample, occurrence) = commit.expect("authorized cast committed");
    track.commit_until(Sample(sample.0 + 1), &media).unwrap();
    let starts = track
        .drain()
        .filter_map(|command| match command.action {
            Action::Start(start) if catalog.name(start.event) == event_name => Some((
                command.header.at,
                command.header.key.occurrence,
                start.source,
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    expect(
        starts,
        Expected::contract(
            "AbilitySound on the specified commit edge for this projected local emitter",
            vec![(sample, occurrence, Source::Follow(follow))],
        ),
    );
}

#[test]
fn the_committed_voice_controls_the_installed_face_and_loses_it_on_revocation() {
    use gemdota2_anim::{
        PoseValue,
        face::{FacePose, FaceRig},
    };
    use gemdota2_audio::{Emitter, Follow, Phonemes, Subject, View};
    let (catalog, media) = install_event("axe_axe_spawn_01");
    let event = catalog.event("axe_axe_spawn_01").unwrap();
    let data = gemdota2_testkit::Install::open();
    let table = Phonemes::read(&data.read("expressions/heroes/phonemes.txt").unwrap()).unwrap();
    let bytes = data.read("models/heroes/axe/axe.vmdl_c").unwrap();
    let rig = FaceRig::read(&heatel::Resource::parse(&bytes).unwrap())
        .unwrap()
        .unwrap();
    let mut pose = FacePose::new(&rig);
    let mut track = Soundtrack::new(
        catalog,
        Epoch::default(),
        Perspective::Player { seat: 0, team: 0 },
        Seed {
            match_id: 1,
            perspective: 0,
        },
        TickRate::new(20).unwrap(),
        0,
    );
    let subject = Subject {
        name: 1,
        generation: 7,
    };
    let target = Follow {
        subject,
        attachment: 0,
    };
    let mut view = View::default();
    view.emitters.insert(
        target,
        Emitter {
            local: true,
            ..Default::default()
        },
    );
    track.project(view).unwrap();
    track
        .schedule(
            0,
            0,
            Marker {
                event,
                key: Key::default(),
                audience: Audience::Player(0),
                source: Some(Source::Follow(target)),
            },
        )
        .unwrap();
    track.commit_until(Sample(4608), &media).unwrap();
    let voice = track
        .commands()
        .iter()
        .find_map(|command| {
            if let Action::Start(start) = command.action {
                Some(start.id)
            } else {
                None
            }
        })
        .unwrap();
    let sample = track.sample_face(subject, &table, None, &mut pose).unwrap();
    expect(
        sample,
        Expected::self_check(
            "the same voice is 96ms into its first syllable",
            Some((voice, 96_000)),
        ),
    );
    expect(
        pose.weights().iter().any(|weight| weight.0 != 0),
        Expected::contract("first vowel of the installed line moves the rig", true),
    );
    track.project(View::default()).unwrap();
    expect(
        track.sample_face(subject, &table, None, &mut pose).unwrap(),
        Expected::contract("revoked follow is no longer audible", None),
    );
    expect(
        pose.weights(),
        Expected::contract(
            "no retained speech on the 45 installed flex rules",
            &[PoseValue(0); 45][..],
        ),
    );
}

#[test]
fn typed_live_roles_do_not_replace_a_revoked_caster_with_the_target() {
    use dotaoss_proto::{AbilityId, EntityId, EventKind, Team, WorldView};
    use gemdota2_audio::{Bindings, Emitter, View};
    use gemdota2_engine::api::Clock;
    use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
    use gemdota2_testkit::{Install, Manual};
    let install = Install::open();
    let mut read = |path: &str| install.read(path);
    let mut bindings = Bindings::read(&mut read).unwrap();
    let mut cook = Cooker::default();
    cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    cook.npc(
        &mut read,
        "scripts/npc/heroes/npc_dota_hero_bloodseeker.txt",
        "npc_dota_hero_bloodseeker",
    )
    .unwrap();
    bindings.resolve(&cook);
    let catalog = Arc::new(
        Catalog::compile(
            &cook.graph,
            Routing::default(),
            bindings.events(gemdota2_audio::Trigger::AbilityCast, "bloodseeker_rupture"),
        )
        .unwrap(),
    );
    let mut media = Media::new(16 << 20);
    for clip in catalog.clips() {
        media
            .insert(
                clip,
                Clip::decode(&read(catalog.path(clip)).unwrap()).unwrap(),
            )
            .unwrap();
    }
    let rate = TickRate::new(60).unwrap();
    let mut audio = Soundtrack::new(
        catalog.clone(),
        Epoch::default(),
        Perspective::Player { seat: 0, team: 0 },
        Seed {
            match_id: 1,
            perspective: 0,
        },
        rate,
        0,
    );
    let bindings = stored(catalog.clone(), bindings).bindings;
    audio.bind(&bindings).unwrap();
    let id = |idx| EntityId::new(idx, 0);
    let target = Soundtrack::emitter(id(3), 0);
    let mut view = View::default();
    view.emitters.insert(
        target,
        Emitter {
            point: Point([250_000, 0, 0]),
            ..Emitter::default()
        },
    );
    audio.project(view).unwrap();
    let at = Clock::new(Manual::default()).now().unwrap();
    let mut world = start_live_seat(rate, Team::Radiant, 1, at);
    let frame = WorldView {
        tick: dotaoss_proto::Tick::new(1),
        viewer: Some(Team::Radiant),
        ..WorldView::default()
    };
    let edge = EventKind::AbilityCast {
        caster: id(1),
        ability: AbilityId::RUPTURE,
        target: Some(Box::new(id(3))),
        point: None,
        aim_end: None,
        level: Some(1),
        facing: None,
        audience: None,
    };
    ingest_tick(&mut world, at, frame, vec![edge], |context| {
        audio
            .commits(&context, Audience::Player(0), 0, |_| None)
            .unwrap();
    })
    .unwrap();
    audio.commit_until(Sample(1), &media).unwrap();
    let heard = audio
        .drain()
        .filter_map(|c| match c.action {
            Action::Start(s) => Some((catalog.name(s.event).to_ascii_lowercase(), s.source)),
            _ => None,
        })
        .collect::<Vec<_>>();
    expect(
        heard,
        Expected::contract(
            "build 6997 replay 9105888027 tick 23262, only the target is granted",
            vec![(
                "hero_bloodseeker.rupture".to_string(),
                Source::Follow(target),
            )],
        ),
    );
}

/// A bank of just these, as a pack holds it. It keeps only the bindings whose events were compiled.
fn stored(catalog: Arc<Catalog>, bindings: Bindings) -> SoundBank {
    let bank = SoundBank {
        catalog,
        bindings,
        ambience: Default::default(),
        phonemes: Phonemes::default(),
    };
    SoundBank::decode(&bank.encode().unwrap()).unwrap()
}

/// A bank of nothing but these roles, with its clips and the stock names of its sounds. `hero` is
/// whose script to read besides those of all units.
fn struck_bank<const N: usize>(
    hero: &str,
    roles: [(Trigger, &str); N],
) -> (SoundBank, Media, [String; N]) {
    let install = gemdota2_testkit::Install::open();
    let mut read = |path: &str| install.read(path);
    let mut bindings = Bindings::read(&mut read).unwrap();
    let mut cook = Cooker::default();
    cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    let script = format!("scripts/npc/heroes/{hero}.txt");
    cook.npc(&mut read, &script, hero).unwrap();
    bindings.resolve(&cook);
    let struck = roles.map(|(role, key)| {
        let event = bindings.events(role, key).next();
        event.expect("a bound stock event").to_owned()
    });
    let roots = struck.iter().map(String::as_str);
    let catalog = Catalog::compile(&cook.graph, Routing::default(), roots).unwrap();
    let bank = stored(Arc::new(catalog), bindings);
    let mut media = Media::new(16 << 20);
    for clip in bank.catalog.clips() {
        let decoded = Clip::decode(&read(bank.catalog.path(clip)).unwrap()).unwrap();
        media.insert(clip, decoded).unwrap();
    }
    (bank, media, struck)
}

/// A hero strikes Pudge for half a minute while one of the two listens. Returns the blows and the
/// critical strikes that the listener was told of, and those it heard.
fn strikes(
    (hero, name): (HeroId, &str),
    (ability, key): (AbilityId, &str),
    listens: usize,
) -> [[usize; 2]; 2] {
    let roles = [(Trigger::AttackLaunched, name), (Trigger::AbilityCrit, key)];
    let (bank, media, struck) = struck_bank(name, roles);
    let server = Server::solo_cheats();
    let mut clients = server.playing([hero, HeroId::PUDGE]);
    let give = |client: &mut Client, order| {
        let stamp = client.frame().presented();
        client.act(Input::Play(stamp, order));
    };
    let place = Vec2::from_ints(9216, 9216);
    for client in &mut clients {
        give(client, Order::Setup(Cheat::Levels { count: 24 }));
        give(client, Order::Setup(Cheat::Teleport { at: place }));
    }
    let [striker, victim] = &mut clients;
    for _ in 0..30 {
        Client::step(striker, victim);
    }
    let (foe, slot) = {
        let frame = striker.frame();
        let [own, foe] = [0, 1].map(|slot| {
            frame
                .hero(SlotId::new(slot).expect("valid slot"))
                .unwrap()
                .observation()
        });
        let mut abilities = own.abilities.iter();
        let slot = abilities.position(|held| held.id == ability);
        (foe.id, slot.expect("the ability that strikes"))
    };
    give(
        striker,
        Order::Learn(AbilitySlot::new(slot as u8).expect("valid slot")),
    );
    Client::step(striker, victim);
    give(striker, Order::Attack(dotaoss_proto::Target::Unit(foe)));

    let rate = striker.app().rate().unwrap();
    // A handle means something only to the side it was given to.
    let striker = {
        let frame = clients[listens].frame();
        frame.hero(SlotId::of::<0>()).unwrap().observation().id
    };
    let [x, y] = [place.x, place.y].map(|v| (v.raw >> 16) * 1000);
    let listener = gemdota2_audio::Listener::new(Point([x, y, 0]), [1, 0, 0]).unwrap();
    let seat = listens as u16;
    let seed = Seed {
        match_id: 1,
        perspective: u64::from(seat),
    };
    let (mut told, mut heard) = ([0; 2], [0; 2]);
    let mut track = None;
    for tick in 1..=900_u64 {
        let [striking, victim] = &mut clients;
        if tick % 60 == 0 {
            give(victim, Order::Setup(Cheat::Refresh));
        }
        let (listening, other) = match listens {
            0 => (striking, victim),
            _ => (victim, striking),
        };
        Client::step_observing(listening, other, |context| {
            let track = track.get_or_insert_with(|| {
                let from = context.game_tick().unwrap();
                let who = Perspective::Player { seat, team: seat };
                let catalog = bank.catalog.clone();
                let mut track = Soundtrack::new(catalog, Epoch::default(), who, seed, rate, from);
                track.bind(&bank.bindings).unwrap();
                track
            });
            for fact in context.facts() {
                match fact.event() {
                    EventKind::AttackLaunched { attacker, .. } if *attacker == striker => {
                        told[0] += 1;
                    }
                    EventKind::Damaged {
                        source: Some(source),
                        critical: true,
                        ..
                    } if *source == striker => told[1] += 1,
                    _ => {}
                }
            }
            let height = |_| Some(Fixed::ZERO);
            let ground = TerrainGrid::default();
            track.project_tick(context, listener, &ground).unwrap();
            let own = Audience::Player(seat);
            track.commits(context, own, 0, height).unwrap();
        });
        let track: &mut Soundtrack = track.as_mut().expect("a tick was observed");
        let end = Sample(tick * 48_000 / u64::from(rate.per_second()));
        track.commit_until(end, &media).unwrap();
        for command in track.drain() {
            if let Action::Start(start) = command.action {
                // The stock swing starts a layer of its own, which has another name.
                let name = bank.catalog.name(start.event);
                if let Some(which) = struck.iter().position(|event| event == name) {
                    heard[which] += 1;
                }
            }
        }
    }
    [told, heard]
}

#[test]
fn a_melee_blow_is_heard_as_it_is_struck_and_a_critical_one_once_more() {
    let assassin = (HeroId::PHANTOM_ASSASSIN, "npc_dota_hero_phantom_assassin");
    let coup = (AbilityId::COUP_DE_GRACE, "phantom_assassin_coup_de_grace");
    let dawnbreaker = (HeroId::DAWNBREAKER, "npc_dota_hero_dawnbreaker");
    let luminosity = (AbilityId::LUMINOSITY, "dawnbreaker_luminosity");
    // The side that is struck is not told which abilities the other has learned.
    for [told, heard] in [
        strikes(assassin, coup, 0),
        strikes(assassin, coup, 1),
        strikes(dawnbreaker, luminosity, 0),
    ] {
        expect(
            (told[0] > 10, told[1] > 1),
            Expected::self_check("blows land, some of them critical", (true, true)),
        );
        expect(
            heard,
            Expected::contract(
                "one swing for each blow told, one strike for each critical",
                told,
            ),
        );
    }
}

#[test]
fn a_critical_strike_never_takes_the_sound_of_an_ability_that_cannot_have_struck() {
    let name = "npc_dota_hero_phantom_assassin";
    let roles = [
        (Trigger::AbilityCrit, "phantom_assassin_coup_de_grace"),
        (Trigger::AbilityProc, "roshan_bash"),
    ];
    let (bank, media, _) = struck_bank(name, roles);
    let server = Server::demo();
    let [mut assassin, _pudge] = server.playing([HeroId::PHANTOM_ASSASSIN, HeroId::PUDGE]);
    let mut view = assassin.frame().snapshot().clone();
    view.tick = dotaoss_proto::Tick::new(1);
    view.clock.game = 0;
    view.clock.day = dotaoss_proto::Ticks::new(1);
    let own = view
        .player(SlotId::of::<0>())
        .and_then(|player| player.unit)
        .unwrap();
    let rate = assassin.app().rate().unwrap();
    let bash = AbilityId::from_key("roshan_bash").unwrap();
    // What one unit that has `ability` alone sounds like in the tick of one fact about it.
    let hears = |ability: AbilityId, level: Option<u8>, fact: EventKind| {
        let mut view = view.clone();
        let unit = view.units.iter_mut().find(|unit| unit.id == own).unwrap();
        let coup = unit.abilities.iter().copied();
        let coup = coup.filter(|held| held.id == AbilityId::COUP_DE_GRACE);
        let held = coup.map(|held| AbilityView {
            id: ability,
            level,
            ..held
        });
        unit.abilities = held.collect();
        let at = [unit.pos.x, unit.pos.y].map(|v| (v.raw >> 16) * 1000);
        let who = Perspective::Player { seat: 0, team: 0 };
        let seed = Seed {
            match_id: 1,
            perspective: 0,
        };
        let catalog = bank.catalog.clone();
        let mut track = Soundtrack::new(catalog, Epoch::default(), who, seed, rate, 0);
        track.bind(&bank.bindings).unwrap();
        let listener = gemdota2_audio::Listener::new(Point([at[0], at[1], 0]), [1, 0, 0]).unwrap();
        let at = Clock::new(Manual::default()).now().unwrap();
        let mut world = start_live_seat(rate, Team::Radiant, 1, at);
        let height = |_| Some(Fixed::ZERO);
        ingest_tick(&mut world, at, view, vec![fact], |context| {
            let ground = TerrainGrid::default();
            track.project_tick(&context, listener, &ground).unwrap();
            track
                .commits(&context, Audience::Player(0), 0, height)
                .unwrap();
        })
        .unwrap();
        track.commit_until(Sample(4800), &media).unwrap();
        let started = track.drain().filter_map(|command| match command.action {
            Action::Start(start) => Some(bank.catalog.name(start.event).to_owned()),
            _ => None,
        });
        started.collect::<Vec<_>>()
    };
    let strike = || EventKind::Damaged {
        source: Some(own),
        target: own,
        amount: 100,
        kind: dotaoss_proto::DamageKind::Physical,
        inflictor: None,
        removal: false,
        critical: true,
    };
    let bashes = EventKind::AbilityCast {
        caster: own,
        ability: bash,
        target: None,
        point: None,
        aim_end: None,
        level: Some(1),
        facing: None,
        audience: None,
    };
    let coup = AbilityId::COUP_DE_GRACE;
    expect(
        [
            hears(coup, Some(1), strike()),
            hears(coup, None, strike()),
            hears(coup, Some(0), strike()),
            hears(bash, None, strike()),
            hears(bash, None, bashes),
        ],
        Expected::contract(
            "her strike if she has or may have learned it, and Roshan's bash only when he bashes",
            [
                vec!["Hero_PhantomAssassin.CoupDeGrace".to_owned()],
                vec!["Hero_PhantomAssassin.CoupDeGrace".to_owned()],
                Vec::new(),
                Vec::new(),
                vec!["Roshan.Bash".to_owned()],
            ],
        ),
    );
}

/// The bank of a speaker with so many books, each of all its stock rules that a match can call for.
pub(super) fn spoken(cook: &mut Cooker, speaker: &str, voice: &str, books: usize) -> VoiceBank {
    let install = gemdota2_testkit::Install::open();
    let mut read = |path: &str| install.read(path);
    let sounds = format!("soundevents/voscripts/game_sounds_vo_{voice}.vsndevts");
    cook.load(&mut read, &sounds).unwrap();
    let rules = format!("scripts/talker/response_rules_{voice}.vrr");
    let heroes = HeroId::all().filter_map(HeroId::key);
    let abilities = AbilityId::all().filter(|id| !id.is_retired());
    let items = ItemId::all().filter(|id| !id.is_retired());
    let things = abilities.filter_map(AbilityId::key);
    let things = things.chain(items.filter_map(ItemId::key));
    let things = things.chain(RuneKind::ALL.map(RuneKind::dota_constant));
    let targets = heroes.map(str::to_owned).collect();
    let things = things.map(str::to_owned).collect();
    let books = (0..books).map(|_| {
        let book = Book::read(&mut read, &rules).unwrap();
        let class = book.classname.clone().unwrap_or_default();
        let mut lines = book.candidates(match speaker {
            ANNOUNCER => Cast::Announcer(&class),
            _ => Cast::Hero {
                class: &class,
                targets: &targets,
                things: &things,
            },
        });
        let known = |event: &String| cook.graph.event_definition(event).is_some();
        lines.retain(|line| line.events.iter().all(known));
        let lines = lines.iter().map(|line| (line.rule, line.response));
        book.retain(&lines.collect())
    });
    let books = books.collect();
    VoiceBank::compile(&cook.graph, speaker, books).unwrap()
}

#[test]
fn a_speaker_is_known_by_its_name_and_not_by_how_many_books_it_has() {
    let mut cook = Cooker::default();
    let install = gemdota2_testkit::Install::open();
    cook.load(
        &mut |path| install.read(path),
        "soundevents/soundevents_manifest.vrman",
    )
    .unwrap();
    let banks = [
        spoken(&mut cook, "npc_dota_hero_axe", "axe", 2),
        spoken(&mut cook, "announcer", "announcer", 1),
    ];
    let mut catalog = Catalog::compile(&cook.graph, Routing::default(), ["General.Coins"]).unwrap();
    for bank in &banks {
        catalog.require_stacks(&cook.graph, bank.stacks()).unwrap();
    }
    let server = Server::demo();
    let [mut axe, _pudge] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let mut view = axe.frame().snapshot().clone();
    view.tick = dotaoss_proto::Tick::new(1);
    view.clock.game = 0;
    view.clock.day = dotaoss_proto::Ticks::new(1);
    let rate = axe.app().rate().unwrap();
    let who = Perspective::Player { seat: 0, team: 0 };
    let seed = Seed {
        match_id: 1,
        perspective: 0,
    };
    let mut track = Soundtrack::new(Arc::new(catalog), Epoch::default(), who, seed, rate, 0);
    for bank in &banks {
        track.add_voice(bank).unwrap();
    }
    let listener = gemdota2_audio::Listener::new(Point([0; 3]), [1, 0, 0]).unwrap();
    let mut speakers = || {
        let at = Clock::new(Manual::default()).now().unwrap();
        let mut world = start_live_seat(rate, Team::Radiant, 1, at);
        let height = |_| Some(Fixed::ZERO);
        ingest_tick(&mut world, at, view.clone(), Vec::new(), |context| {
            let ground = TerrainGrid::default();
            track.project_tick(&context, listener, &ground).unwrap();
            let own = Audience::Player(0);
            track.commits(&context, own, 0, height).unwrap();
        })
        .unwrap();
        track.finish(Team::Radiant, None).unwrap();
        let voices: BTreeSet<String> = track
            .needed_clips(true)
            .into_iter()
            .filter_map(|clip| {
                let voice = track.catalog().path(clip).strip_prefix("sounds/vo/")?;
                voice.split('/').next().map(str::to_owned)
            })
            .collect();
        let next = Epoch {
            feed: track.epoch().feed + 1,
            ..Epoch::default()
        };
        let end = gemdota2_audio::End::Cancelled;
        track.reset(next, who, seed, Sample(0), 0, end).unwrap();
        Vec::from_iter(voices)
    };
    expect(
        [speakers(), speakers()],
        Expected::contract(
            "the hero greets the world and the announcer tells the result, in every epoch",
            [["announcer", "axe"], ["announcer", "axe"]].map(|all| all.map(str::to_owned).to_vec()),
        ),
    );
}

#[test]
fn a_place_of_one_map_is_not_heard_on_another() {
    use heatel::sound::soundscapes::SoundscapeEntry;
    let install = gemdota2_testkit::Install::open();
    let mut read = |path: &str| install.read(path);
    let mut cook = Cooker::default();
    cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    let scapes = Cooker::soundscapes(&mut read, "scripts/soundscapes_manifest.txt").unwrap();
    let endless = |entry: &SoundscapeEntry| matches!(entry, SoundscapeEntry::Loop { .. });
    let hums = scapes.iter().iter().filter(|scape| {
        let entries = &scape.entries;
        !entries.is_empty() && entries.iter().all(endless)
    });
    let hums: Vec<_> = hums.take(2).map(|s| cook.ambience(s).unwrap()).collect();
    let events = hums.iter().flat_map(|scape| scape.events());
    let catalog = Catalog::compile(&cook.graph, Routing::default(), events).unwrap();
    // Each of the two maps has one place, and both are where the listener stands.
    let maps = hums.iter().map(|scape| MapAmbience {
        zones: vec![Zone {
            origin: Point([0; 3]),
            radius: 1000,
            program: scape.bind(&catalog).unwrap(),
        }],
        ..MapAmbience::default()
    });
    let maps: BTreeMap<u16, MapAmbience> = (0..).zip(maps).collect();
    let mut media = Media::new(16 << 20);
    for clip in catalog.clips() {
        let hum = Clip::pcm(48_000, 1, vec![0.25; 480]).unwrap();
        media.insert(clip, hum.with_loop(0..480).unwrap()).unwrap();
    }
    let rate = TickRate::new(30).unwrap();
    let who = Perspective::Player { seat: 0, team: 0 };
    let seed = Seed {
        match_id: 1,
        perspective: 0,
    };
    let catalog = Arc::new(catalog);
    let mut track = Soundtrack::new(catalog.clone(), Epoch::default(), who, seed, rate, 0);
    track.bind(&gemdota2_audio::Bindings::default()).unwrap();
    track.set_ambience(Arc::new(maps));
    let at = Clock::new(Manual::default()).now().unwrap();
    let mut world = start_live_seat(rate, Team::Radiant, 1, at);
    let view = dotaoss_proto::WorldView {
        tick: dotaoss_proto::Tick::new(1),
        viewer: Some(Team::Radiant),
        ..Default::default()
    };
    ingest_tick(&mut world, at, view, Vec::new(), |context| {
        let own = Audience::Player(0);
        track.commits(&context, own, 0, |_| None).unwrap();
    })
    .unwrap();
    let mut sounding = BTreeMap::new();
    let heard = [0, 1, 2].map(|map| {
        let here = Point([0; 3]);
        track.set_place(dotaoss_proto::MapId(map), here).unwrap();
        let end = Sample(4800 * (u64::from(map) + 1));
        track.commit_until(end, &media).unwrap();
        for command in track.drain() {
            match command.action {
                Action::Start(start) => {
                    sounding.insert(start.id, catalog.name(start.event).to_owned());
                }
                Action::Stop { id, .. } => drop(sounding.remove(&id)),
                _ => {}
            }
        }
        BTreeSet::from_iter(sounding.values().cloned())
    });
    let own = |scape: &gemdota2_audio::Scape| scape.events().map(str::to_owned).collect();
    expect(
        heard,
        Expected::contract(
            "the hum of the place on each map, and none on a map that has no places",
            [own(&hums[0]), own(&hums[1]), BTreeSet::new()],
        ),
    );
}

pub(super) fn local_call(
    id: dotaoss_proto::EntityId,
    rate: TickRate,
) -> (
    Soundtrack,
    Arc<Catalog>,
    Media,
    gemdota2_audio::Follow,
    String,
) {
    use gemdota2_audio::{Emitter, View};
    use gemdota2_testkit::Install;
    let install = Install::open();
    let mut cooker = Cooker::default();
    let npc = cooker
        .npc(
            &mut |path| install.read(path),
            "scripts/npc/heroes/npc_dota_hero_axe.txt",
            "npc_dota_hero_axe",
        )
        .unwrap();
    let event_name = &npc.ability_sounds["axe_berserkers_call"];
    let (catalog, media) = install_event(event_name);
    let mut track = Soundtrack::new(
        catalog.clone(),
        Epoch::default(),
        Perspective::Player { seat: 0, team: 0 },
        Seed {
            match_id: 1,
            perspective: 0,
        },
        rate,
        0,
    );
    let mut bindings = gemdota2_audio::Bindings::read(&mut |p| install.read(p)).unwrap();
    bindings.resolve(&cooker);
    let bindings = stored(catalog.clone(), bindings).bindings;
    track.bind(&bindings).unwrap();
    let follow = Soundtrack::emitter(id, 0);
    let mut grant = View::default();
    grant.emitters.insert(
        follow,
        Emitter {
            local: true,
            player: true,
            ..Emitter::default()
        },
    );
    track.project(grant).unwrap();
    (track, catalog, media, follow, event_name.clone())
}

pub(super) fn verify_pcm(track: &mut Soundtrack, catalog: &Catalog, media: &Media, onset: Sample) {
    let end = Sample(onset.0 + 4800);
    track.commit_until(end, media).unwrap();
    let mix = |block: usize| {
        let mut output = vec![[0.; 2]; end.0.try_into().unwrap()];
        let used = gemdota2_testkit::mix_offline(
            catalog,
            media,
            Epoch::default(),
            track.commands(),
            &mut output,
            block.try_into().unwrap(),
        )
        .unwrap();
        expect(
            used,
            Expected::contract(
                "every command in the committed prefix is consumed",
                track.commands().len(),
            ),
        );
        output
            .into_iter()
            .map(|frame| frame.map(f32::to_bits))
            .collect::<Vec<_>>()
    };
    let full = mix(usize::try_from(end.0).unwrap());
    let (before, after) = full.split_at(onset.0 as usize);
    expect(
        before.iter().all(|s| *s == [0; 2]),
        Expected::contract("silence until the authorized release sample", true),
    );
    expect(
        after.iter().any(|s| s.iter().any(|v| v & 0x7fff_ffff != 0)),
        Expected::contract(
            "the installed cast produces a signal in the next 100 ms",
            true,
        ),
    );
    for block in [127, 512] {
        let partitioned = mix(block);
        let first = full.iter().zip(&partitioned).position(|(a, b)| a != b);
        expect(
            (partitioned.len(), first),
            Expected::self_check(
                "both channels are bit-identical through every block boundary",
                (full.len(), None),
            ),
        );
    }
}

#[test]
fn installed_keys_to_live_release_to_offline_pcm_without_a_render_callback() {
    use dotaoss_proto::{AbilityId, AbilitySlot, ClientMsg, HeroId, Order, SlotId, Target};
    use gemdota2_engine::api::{InputRouter, KeyRoute};
    use gemdota2_testkit::{Client, Server};
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let seat = SlotId::of::<0>();
    let actor = player.frame().hero(seat).unwrap().observation().id;
    let rate = player.app().rate().unwrap();
    let (mut track, catalog, media, _, _) = local_call(actor, rate);
    let mut keys = InputRouter::new(super::load_keys("ARROW"));
    let learn = keys
        .press("O".parse().unwrap(), &player.frame(), seat)
        .unwrap();
    expect(
        matches!(learn, KeyRoute::Learn),
        Expected::contract("stock learn key arms a single activation", true),
    );
    for (seq, order) in [
        (
            1,
            Order::Learn {
                slot: AbilitySlot::of::<0>(),
            },
        ),
        (
            2,
            Order::Cast {
                slot: AbilitySlot::of::<0>(),
                target: Target::None,
            },
        ),
    ] {
        let frame = player.frame();
        let KeyRoute::Issue(input) = keys.press("Q".parse().unwrap(), &frame, seat).unwrap() else {
            panic!("expected an immediate hotkey action")
        };
        let seen = frame.header().tick;
        let sent = player.act(input);
        expect(
            sent[0].message(),
            Expected::contract(
                "one learning press then a no-target cast",
                &ClientMsg::Order {
                    seq,
                    order,
                    unit: None,
                    queue: dotaoss_proto::QueueMode::Now,
                    seen: Some(dotaoss_proto::Tick::new(seen)),
                    layout: Some(0),
                },
            ),
        );
        if seq == 1 {
            for _ in 0..4 {
                Client::step(&mut player, &mut other);
            }
        }
    }
    let mut releases = Vec::new();
    for _ in 0..rate.per_second() {
        Client::step_observing(&mut player, &mut other, |tick| {
            for cast in tick
                .casts()
                .filter(|c| c.caster() == actor && c.ability() == AbilityId::BERSERKERS_CALL)
            {
                releases.push(cast.fact().tick().index());
            }
            track
                .commits(tick, Audience::Player(0), 0, |_| None)
                .unwrap();
        });
    }
    expect(releases.len(), Expected::contract("one successful cast", 1));
    let onset = Sample(u64::from(releases[0] - 1) * 48_000 / u64::from(rate.per_second()));
    verify_pcm(&mut track, &catalog, &media, onset);
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn sound_bank_lazy_decode_plays_live_cast_pcm_and_unblocks_on_missing_clip() {
    use dotaoss_proto::{AbilitySlot, HeroId, SlotId, Target};
    use gemdota2_audio::{Bindings, SAMPLE_RATE};
    use gemdota2_engine::api::{
        Action as Intent, Clock, Control, Duration, Input, Perspective as EnginePerspective, Tick,
    };
    use gemdota2_feed::Match;
    use gemdota2_present::Presenter;
    use gemdota2_testkit::{
        Client, Manual, Server,
        capture::{cases, native::mount_pack_any},
    };
    use std::fs;

    let native = super::deterministic_capture::native_harness();
    let fx = super::deterministic_capture::fixture(native);

    // Part A: SoundBank hydrated directly from a scoped pack lazily decodes `.vsnd_c` clips
    // on demand when Axe casts Berserker's Call and outputs non-silent PCM via DeviceReader.
    let spell_spec = cases::find_case("hero_spell_gpu_particles_live")
        .expect("registered hero_spell_gpu_particles_live case")
        .build_spec(&fx.replay_path, &fx.pack_dir);
    let replay_bytes = spell_spec
        .load_replay_bytes()
        .expect("load rich spell replay bytes");
    let seek_start = spell_spec
        .play_from_tick
        .expect("hero_spell_gpu_particles_live play_from_tick");
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");
    let session = Match::recording(replay_bytes, base, EnginePerspective::Spectator)
        .expect("open rich replay");
    let mut presenter = Presenter::new(session, base, [640, 360]);
    mount_pack_any(presenter.client_mut(), base, &fx.pack_dir).expect("mount pack");
    presenter.hydrate_pack(base);

    let mut reader = presenter
        .supervisor_mut()
        .attach(SAMPLE_RATE, 2)
        .expect("attach stereo audio reader");
    let mut t = base.after(Duration::from_nanos(1_000_000_000)).unwrap();
    presenter
        .input(t, Input::Transport(Control::Seek(Tick::new(seek_start))))
        .expect("seek before cast");
    presenter
        .input(t, Input::Focus(Some(SlotId::of::<0>())))
        .expect("focus Radiant Axe");
    presenter.center_on_hero(t);

    let frame_step = Duration::from_nanos(16_666_667);
    let mut pcm = vec![0.0_f32; 1600];
    let mut peak_abs = 0.0_f32;
    for _ in 0..90 {
        presenter.step_headless(t).expect("step headless audio");
        reader.fill(&mut pcm);
        for &sample in &pcm {
            peak_abs = peak_abs.max(sample.abs());
        }
        t = t.after(frame_step).unwrap();
    }
    let part_a_counts = presenter.audio_counts();
    expect(
        (
            part_a_counts.started > 0,
            presenter.audio_waiting_clips(),
            presenter.audio_frames_produced() > 0,
            peak_abs > 1e-4,
        ),
        Expected::contract(
            "SoundBank lazy .vsnd_c decode starts live cast voice, leaves 0 stuck waiting clips, and produces non-silent PCM",
            (true, 0, true, true),
        ),
    );

    // Part B: a missing/uncooked clip triggers `decode_failed`, leaves 0 stuck waiting clips,
    // does not retry endlessly, and does not block subsequent valid clips from playing.
    let scratch = Scratch::new("audio_missing_clip");
    let path = scratch.join("match.drp");
    {
        let server = Server::solo_cheats_recording(path.clone());
        let [mut lina, mut axe] = server.playing([HeroId::LINA, HeroId::AXE]);
        let ls = lina.frame().presented();
        lina.act(Input::Play(ls, Intent::Learn(AbilitySlot::of::<0>())));
        let a_s = axe.frame().presented();
        axe.act(Input::Play(a_s, Intent::Learn(AbilitySlot::of::<0>())));
        let ls = lina.frame().presented();
        lina.act(Input::Play(
            ls,
            Intent::Setup(dotaoss_proto::Cheat::Teleport {
                at: dotaoss_proto::Vec2::from_ints(cases::MID_CENTER, cases::MID_CENTER),
            }),
        ));
        let a_s = axe.frame().presented();
        axe.act(Input::Play(
            a_s,
            Intent::Setup(dotaoss_proto::Cheat::Teleport {
                at: dotaoss_proto::Vec2::from_ints(cases::MID_CENTER + 250, cases::MID_CENTER),
            }),
        ));
        for _ in 0..4 {
            Client::step(&mut lina, &mut axe);
        }
        // Cast Lina Dragon Slave (clip absent from Axe+Pudge scoped pack) first.
        let ls = lina.frame().presented();
        lina.act(Input::Play(
            ls,
            Intent::Cast(
                AbilitySlot::of::<0>(),
                Target::Pos(dotaoss_proto::Vec2::from_ints(
                    cases::MID_CENTER + 250,
                    cases::MID_CENTER,
                )),
            ),
        ));
        for _ in 0..25 {
            Client::step(&mut lina, &mut axe);
        }
        // Cast Axe Berserker's Call (clip present in Axe+Pudge scoped pack) afterward.
        let a_s = axe.frame().presented();
        axe.act(Input::Play(
            a_s,
            Intent::Cast(AbilitySlot::of::<0>(), Target::None),
        ));
        for _ in 0..25 {
            Client::step(&mut lina, &mut axe);
        }
        lina.act(Input::Leave);
        axe.act(Input::EndTurn);
        lina.until("missing-clip replay ended", |app| {
            matches!(app.phase(), gemdota2_engine::api::Phase::Ended(_))
        });
    }
    let part_b_replay = fs::read(&path).expect("read Lina+Axe replay");

    let install = gemdota2_testkit::Install::open();
    let mut read_install = |p: &str| install.read(p);
    let mut cooker = Cooker::default();
    cooker
        .load(&mut read_install, "soundevents/soundevents_manifest.vrman")
        .expect("load soundevents manifest");
    cooker
        .npc(
            &mut read_install,
            "scripts/npc/heroes/npc_dota_hero_lina.txt",
            "npc_dota_hero_lina",
        )
        .expect("load lina npc");
    cooker
        .npc(
            &mut read_install,
            "scripts/npc/heroes/npc_dota_hero_axe.txt",
            "npc_dota_hero_axe",
        )
        .expect("load axe npc");
    let mut bindings = Bindings::read(&mut read_install).expect("read bindings");
    bindings.resolve(&cooker);
    let routing = Routing::read(
        &read_install("scripts/soundmixers.txt").expect("read soundmixers"),
        Some(&read_install("sounds/graphs/__main__.vmix_c").expect("read main vmix")),
    )
    .expect("compile routing");
    let roots: Vec<String> = bindings
        .events(gemdota2_audio::Trigger::AbilityCast, "lina_dragon_slave")
        .chain(bindings.events(gemdota2_audio::Trigger::AbilityCast, "axe_berserkers_call"))
        .map(str::to_owned)
        .collect();
    let catalog = Arc::new(
        Catalog::compile(&cooker.graph, routing, roots.iter().map(String::as_str))
            .expect("compile Lina+Axe catalog"),
    );

    let mut clock_b = Clock::new(Manual::default());
    let base_b = clock_b.now().expect("base clock B");
    let session_b = Match::recording(part_b_replay, base_b, EnginePerspective::Spectator)
        .expect("open Lina+Axe replay");
    let mut presenter_b = Presenter::new(session_b, base_b, [640, 360]);
    mount_pack_any(presenter_b.client_mut(), base_b, &fx.pack_dir).expect("mount pack B");
    presenter_b.hydrate_pack(base_b);

    let mut track_b = Soundtrack::new(
        catalog,
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 1,
            perspective: 200,
        },
        TickRate::new(30).unwrap(),
        0,
    );
    let bindings = stored(track_b.catalog().clone(), bindings).bindings;
    track_b.bind(&bindings).expect("bind Lina + Axe casts");
    let routing_arc = track_b.routing().clone();
    presenter_b.mount_audio(routing_arc, Media::new(16 << 20), track_b);
    let mut reader_b = presenter_b
        .supervisor_mut()
        .attach(SAMPLE_RATE, 2)
        .expect("attach reader B");

    let mut tb = base_b.after(Duration::from_nanos(1_000_000_000)).unwrap();
    presenter_b
        .input(tb, Input::Transport(Control::Seek(Tick::new(1))))
        .expect("seek tick 1");
    presenter_b
        .input(tb, Input::Focus(Some(SlotId::of::<1>())))
        .expect("focus Axe");
    presenter_b.center_on_hero(tb);

    let mut peak_b = 0.0_f32;
    let mut mid_decode_failures = 0u64;
    let mut mid_waiting = usize::MAX;
    let mut mid_errors = 0u64;
    for frame in 0..120u32 {
        presenter_b.step_headless(tb).expect("step headless B");
        reader_b.fill(&mut pcm);
        for &sample in &pcm {
            peak_b = peak_b.max(sample.abs());
        }
        if frame == 50 {
            mid_decode_failures = presenter_b.audio_counts().decode_failures;
            mid_waiting = presenter_b.audio_waiting_clips();
            mid_errors = presenter_b.audio_errors();
        }
        tb = tb.after(frame_step).unwrap();
    }
    let final_counts_b = presenter_b.audio_counts();
    let final_errors_b = presenter_b.audio_errors();
    expect(
        (
            mid_decode_failures > 0,
            mid_waiting,
            final_counts_b.started > 0,
            presenter_b.audio_waiting_clips(),
            final_errors_b == mid_errors,
            peak_b > 1e-4,
        ),
        Expected::contract(
            "missing .vsnd_c clip fails cleanly via decode_failed without sticking waiting queue or retrying, and subsequent valid clip plays non-silent PCM",
            (true, 0, true, 0, true, true),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn cooked_pack_v14_qoa_clips_preserve_metadata_and_snr_across_sound_bank() {
    use gemdota2_assets::{AssetState, BootDescriptor, Cache, Link, SourceSound};
    use gemdota2_audio::{Clip as AudioClip, SoundBank as AudioSoundBank};
    use gemdota2_client::Client;
    use gemdota2_engine::api::Clock;
    use gemdota2_feed::Match;
    use gemdota2_testkit::Manual;
    use std::collections::BTreeSet;

    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let cache = Cache::new(pack_dir);
    let pack = Arc::new(cache.open_current().expect("open playable Pack v14"));
    let now = Clock::new(Manual::default()).now().expect("manual clock");
    let mut client = Client::new(Match::network(), now, [640, 360]);
    let epoch = client
        .mount_pack(now, Arc::clone(&pack))
        .expect("mount Pack v14");

    // Load BootDescriptor + SoundBank + all buckets that contain SourceSound entries via Client.
    let mut sound_buckets = BTreeSet::new();
    let boot_key = pack
        .key(Link::<BootDescriptor>::boot_descriptor())
        .expect("pack boot key");
    if let Some(req) = pack.request(boot_key, epoch) {
        sound_buckets.insert(req.ordinal());
    }
    for key in pack.keys::<SourceSound>() {
        if let Some(req) = pack.request(key, epoch) {
            sound_buckets.insert(req.ordinal());
        }
    }
    for ord in sound_buckets {
        let req = pack
            .request_for_bucket(gemdota2_assets::BucketId(ord as u16), epoch)
            .expect("bucket request");
        let comp = cache.load(&pack, req).expect("load sound bucket");
        client
            .on_pack_ready(now, comp)
            .expect("publish sound bucket");
    }

    let bank_link = {
        let assets = client.session().app().assets().expect("mounted assets");
        match assets.get(boot_key) {
            AssetState::Ready(boot) => boot.sound_bank.expect("playable pack has sound_bank"),
            other => panic!("boot descriptor not ready: {other:?}"),
        }
    };
    let bank_key = pack.key(bank_link).expect("sound_bank key");
    if let Some(req) = pack.request(bank_key, epoch)
        && !matches!(
            client
                .session()
                .app()
                .assets()
                .expect("mounted assets")
                .get(bank_key),
            AssetState::Ready(_)
        )
    {
        let comp = cache.load(&pack, req).expect("load sound_bank bucket");
        client
            .on_pack_ready(now, comp)
            .expect("publish sound_bank bucket");
    }
    let assets = client.session().app().assets().expect("mounted assets");
    let bank_asset = match assets.get(bank_key) {
        AssetState::Ready(a) => a,
        other => panic!("sound_bank not ready: {other:?}"),
    };
    let bank = AudioSoundBank::decode(&bank_asset.bytes).expect("decode SoundBank");
    let install = gemdota2_testkit::Install::open();

    let mut qoa_count = 0usize;
    let mut checked_clips = 0usize;
    let mut checked_looping = 0usize;
    let mut min_snr_ratio = f64::INFINITY;
    let mut total_sig_pow = 0.0_f64;
    let mut total_err_pow = 0.0_f64;
    let mut metadata_mismatches = 0usize;
    let mut decode_errors = 0usize;
    let mut checked_qoa_bytes = 0u64;
    let mut total_orig_bytes = 0u64;
    let mut playable_clip: Option<(gemdota2_audio::ClipId, AudioClip)> = None;

    for clip_id in bank.catalog.clips() {
        let path = bank.catalog.path(clip_id);
        let Ok(link) =
            Link::<SourceSound>::sound(path).or_else(|_| Link::<SourceSound>::sound_file(path))
        else {
            continue;
        };
        let Some(key) = pack.key(link) else {
            continue;
        };
        let AssetState::Ready(sound) = assets.get(key) else {
            continue;
        };
        let cooked_bytes: &[u8] = &sound.bytes;
        if !cooked_bytes.starts_with(b"GD2AUD\0\x01") {
            continue;
        }
        qoa_count += 1;
        let cooked_clip = match AudioClip::decode(cooked_bytes) {
            Ok(c) => c,
            Err(_) => {
                decode_errors += 1;
                continue;
            }
        };
        let is_loop = cooked_clip.loop_range().is_some();
        if playable_clip.is_none() && cooked_clip.peak_millionths() > 10_000 {
            playable_clip = Some((clip_id, cooked_clip.clone()));
        }
        let should_verify = checked_clips < 20 || (is_loop && checked_looping < 4);
        if !should_verify {
            continue;
        }
        let Ok(orig_bytes) = install.read(path) else {
            continue;
        };
        let Ok(orig_clip) = AudioClip::decode(&orig_bytes) else {
            continue;
        };
        checked_qoa_bytes += cooked_bytes.len() as u64;
        total_orig_bytes += orig_bytes.len() as u64;
        checked_clips += 1;
        if is_loop {
            checked_looping += 1;
        }
        let orig_lips_len = orig_clip.lips().map(|l| l.phonemes.len());
        let cooked_lips_len = cooked_clip.lips().map(|l| l.phonemes.len());
        if cooked_clip.rate() != orig_clip.rate()
            || cooked_clip.channels() != orig_clip.channels()
            || cooked_clip.frames() != orig_clip.frames()
            || cooked_clip.loop_range() != orig_clip.loop_range()
            || cooked_lips_len != orig_lips_len
            || cooked_clip.samples().len() != orig_clip.samples().len()
        {
            metadata_mismatches += 1;
            continue;
        }
        let mut sig_pow = 0.0_f64;
        let mut err_pow = 0.0_f64;
        for (&orig, &qoa) in orig_clip.samples().iter().zip(cooked_clip.samples().iter()) {
            let o = f64::from(orig);
            let d = o - f64::from(qoa);
            sig_pow += o * o;
            err_pow += d * d;
        }
        if sig_pow > 1e-4 {
            let ratio = if err_pow <= 1e-18 {
                1.0e9
            } else {
                sig_pow / err_pow
            };
            min_snr_ratio = min_snr_ratio.min(ratio);
            total_sig_pow += sig_pow;
            total_err_pow += err_pow;
        }
    }
    // 20 dB = 100x signal-to-noise power ratio; 28 dB ~= 631x aggregate signal-to-noise ratio.
    let aggregate_snr_ok = total_sig_pow > 1e-4 && total_sig_pow >= 631.0 * total_err_pow;

    // Insert a real cooked QOA clip into Media and verify audible non-silent PCM.
    let (sample_clip_id, sample_clip) =
        playable_clip.expect("playable cooked QOA clip in Pack v14");
    let playable_peak = sample_clip
        .samples()
        .iter()
        .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
    let mut media = Media::new(16 << 20);
    media
        .insert(sample_clip_id, sample_clip)
        .expect("insert cooked QOA clip");

    expect(
        (
            qoa_count >= 10,
            checked_clips >= 10,
            decode_errors,
            metadata_mismatches,
            min_snr_ratio >= 100.0 && aggregate_snr_ok,
            total_orig_bytes > 0 && checked_qoa_bytes * 2 < total_orig_bytes,
            media.pcm_bytes() > 0 && playable_peak > 0.01,
        ),
        Expected::contract(
            "Cooked Pack v14 QOA clips (GD2AUD\\0\\x01) decode with 0 errors, preserve exact rate/channels/frames/loop/lipsync metadata, achieve >=20 dB min / >=28 dB aggregate SNR, shrink raw PCM WAV bytes by >2x, and yield audible PCM",
            (true, true, 0, 0, true, true, true),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
mod chromium {
    use super::*;

    /// The one Hero Demo played in Chromium that the tests below ask about.
    fn end_user_web_audio() -> &'static gemdota2_testkit::capture::EndUserWebAudioReport {
        static REPORT: std::sync::OnceLock<gemdota2_testkit::capture::EndUserWebAudioReport> =
            std::sync::OnceLock::new();
        REPORT.get_or_init(|| {
            let native = super::super::deterministic_capture::native_harness();
            let pack_dir = super::super::deterministic_capture::playable_showcase_pack_dir(native);
            gemdota2_testkit::capture::run_end_user_web_audio_check(pack_dir)
                .expect("run real headless Chromium index.html audio check")
        })
    }

    /// What the page plays of sounds that are known to the sample, for the tests below.
    fn web_audio_path() -> &'static gemdota2_testkit::capture::WebAudioPathReport {
        use gemdota2_testkit::capture::{WebAudioPathReport, run_web_audio_path_check};
        static REPORT: std::sync::OnceLock<WebAudioPathReport> = std::sync::OnceLock::new();
        REPORT.get_or_init(|| {
            run_web_audio_path_check().expect("run the audio path in headless Chromium")
        })
    }

    #[test]
    fn a_page_plays_every_frame_when_the_mixer_meant_it_and_nothing_before() {
        let report = web_audio_path();
        expect(
            (
                report.off < 1e-6,
                report.not_a_number,
                report.early,
                report.on_time,
                report.returned,
            ),
            Expected::owner(
                "the mixer and the page count the same frames, and memory goes round",
                (true, 0, 0, 0.5, 5),
            ),
        );
    }

    #[test]
    fn a_page_turns_from_sound_to_sound_without_a_step_even_amid_a_turn() {
        let step = web_audio_path().step;
        expect(
            (step < 0.01, step),
            Expected::owner("no change of what is to be heard clicks", (true, step)),
        );
    }

    #[test]
    fn a_browser_that_does_not_run_at_the_rate_of_the_mixer_is_refused_with_a_reason() {
        let report = web_audio_path();
        expect(
            (
                report.connected_at_another_rate,
                report.rate_errors.join(", "),
            ),
            Expected::owner(
                "sound at the wrong pitch and time is no sound",
                (
                    0,
                    "Error: AudioContext runs at 44100 Hz instead of 48000 Hz".to_owned(),
                ),
            ),
        );
    }

    #[test]
    fn a_sound_that_cannot_be_sent_costs_neither_the_frame_at_work_nor_the_sounds_to_come() {
        let report = web_audio_path();
        expect(
            (
                report.thrown.clone(),
                report.told_amid,
                report.send_errors.join(", "),
                report.let_go,
                report.sounds_again,
            ),
            Expected::owner(
                "the page is told once the frame is over, and connects again",
                (None, 0, "Error: out of memory".to_owned(), true, 0.5),
            ),
        );
    }

    #[test]
    fn web_frames_that_come_late_are_not_heard_and_a_freeze_costs_only_what_nobody_could_mix() {
        let report = end_user_web_audio();
        let played = [&report.uneven, &report.frozen, &report.thawed];
        let missing: Vec<_> = played
            .into_iter()
            .filter(|stretch| stretch.starved_ms > stretch.excused_ms)
            .collect();
        expect(
            (missing, report.frozen.longest_ms >= 400.),
            Expected::owner(
                "uneven frames play on, and so does all but the length of a freeze",
                (Vec::new(), true),
            ),
        );
    }

    #[test]
    fn web_end_user_index_html_audio_attaches_on_gesture_and_delivers_live_pcm() {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpStream,
            path::Path,
            process::{Child, Command, Stdio},
        };

        struct Running(Child);
        impl Drop for Running {
            fn drop(&mut self) {
                drop(self.0.kill());
                drop(self.0.wait());
            }
        }

        // 1. Verify tools/serve_web.py serves /audio/device.js and /audio/worklet.js with
        //    text/javascript MIME and rejects path traversal and probe/ files with 404.
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root");
        let server = Command::new("python3")
            .arg(repo_root.join("tools/serve_web.py"))
            .arg("--pkg")
            .arg(repo_root.join("crates/gemdota2_web"))
            .arg("--bind")
            .arg("127.0.0.1")
            .arg("--port")
            .arg("0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn serve_web.py");
        let mut server = Running(server);
        // It tells its address once it listens.
        let mut told = String::new();
        let mut output = BufReader::new(server.0.stdout.take().expect("piped"));
        output.read_line(&mut told).expect("read its first line");
        let srv_port: u16 = told
            .trim_end()
            .trim_end_matches('/')
            .rsplit(':')
            .next()
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("serve_web.py told no port: {told:?}"));

        let http_get = |path: &str| -> (u16, String, String) {
            let mut s =
                TcpStream::connect(("127.0.0.1", srv_port)).expect("connect to serve_web.py");
            s.set_read_timeout(Some(gemdota2_scratch::hang_guard()))
                .expect("limit the wait");
            write!(
                s,
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{srv_port}\r\nConnection: close\r\n\r\n"
            )
            .expect("write HTTP request");
            let mut raw = Vec::new();
            s.read_to_end(&mut raw).expect("read HTTP response");
            let text = String::from_utf8_lossy(&raw).into_owned();
            let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
            let status = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|c| c.parse::<u16>().ok())
                .unwrap_or(0);
            let content_type = head
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("content-type:"))
                .map(|l| l.split_once(':').map_or("", |(_, v)| v.trim()).to_owned())
                .unwrap_or_default();
            (status, content_type, body.to_owned())
        };

        let (dev_status, dev_ctype, dev_body) = http_get("/audio/device.js");
        let (wrk_status, wrk_ctype, wrk_body) = http_get("/audio/worklet.js");
        let (trav_status, _, _) = http_get("/audio/../client.js");
        let (enc_trav_status, _, _) = http_get("/audio/%2e%2e/client.js");
        let (probe_status, _, _) = http_get("/audio/probe/check.py");
        drop(server);

        expect(
            (
                dev_status,
                dev_ctype.starts_with("text/javascript"),
                dev_body.contains("export function audioDevice"),
                wrk_status,
                wrk_ctype.starts_with("text/javascript"),
                wrk_body.contains("registerProcessor(\"gemdota2-stereo\""),
                trav_status,
                enc_trav_status,
                probe_status,
            ),
            Expected::contract(
                "serve_web.py serves /audio/device.js and /audio/worklet.js with text/javascript MIME and rejects traversal and probe paths with 404",
                (200, true, true, 200, true, true, 404, 404, 404),
            ),
        );

        // 2. Boot REAL index.html in headless Chromium Hero Demo, perform a trusted user gesture,
        //    cast Shadowraze, and assert AudioContext + AudioWorklet attach with zero errors and
        //    non-zero stereo PCM samples delivered.
        let report = end_user_web_audio();
        expect(
            (
                report.before_gesture_contexts,
                report.contexts_created >= 1,
                report.context_state == "running",
                report.sample_rate >= 8_000,
                report.worklet_loaded,
                report.worklet_node_created,
                report.worklet_started,
                report.blocks_delivered >= 4,
                report.non_zero_samples > 0 && report.peak_abs > 1e-4,
                report.console_errors.is_empty(),
                report.page_errors.is_empty(),
            ),
            Expected::contract(
                "Real index.html in headless Chromium respects autoplay before gesture, unlocks AudioContext + AudioWorklet on trusted click, incurs 0 console/page errors, and delivers non-zero stereo PCM samples on Hero Demo cast",
                (
                    0, true, true, true, true, true, true, true, true, true, true,
                ),
            ),
        );
    }
}

#[test]
fn audio_output_prefetch_lead_recovers_and_honors_master_mute() {
    use dotaoss_proto::{AbilitySlot, HeroId, SlotId, Target};
    use gemdota2_audio::{AudioGains, SAMPLE_RATE};
    use gemdota2_engine::api::{
        Action as Intent, Clock, Duration, Input, Perspective as EnginePerspective,
    };
    use gemdota2_feed::Match;
    use gemdota2_present::Presenter;
    use gemdota2_testkit::{Client, Manual, Server};

    let scratch = Scratch::new("audio_prefetch_lead");
    let path = scratch.join("match.drp");
    let actor;
    let rate;
    {
        let server = Server::solo_cheats_recording(path.clone());
        let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::LINA]);
        actor = radiant
            .frame()
            .hero(SlotId::of::<0>())
            .expect("radiant hero")
            .observation()
            .id;
        rate = radiant.app().rate().expect("tick rate");
        let t0 = radiant.frame().presented();
        radiant.act(Input::Play(t0, Intent::Learn(AbilitySlot::of::<0>())));
        for _ in 0..4 {
            Client::step(&mut radiant, &mut dire);
        }
        let t1 = radiant.frame().presented();
        radiant.act(Input::Play(
            t1,
            Intent::Cast(AbilitySlot::of::<0>(), Target::None),
        ));
        for _ in 0..45 {
            Client::step(&mut radiant, &mut dire);
        }
    }
    let replay_bytes = std::fs::read(&path).expect("read replay");

    let (track, catalog, media, _, _) = local_call(actor, rate);
    let routing = catalog.routing().clone();
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");
    let session =
        Match::recording(replay_bytes, base, EnginePerspective::Spectator).expect("open recording");
    let mut presenter = Presenter::new(session, base, [640, 360]);
    presenter.mount_audio(routing, media, track);

    // Step one frame so the replay epoch is established, then attach a reader and immediately
    // pull 4 x 512 stereo frames (matching AudioWorklet's 4-slot startup prefetch) BEFORE
    // pumping further audio.
    let mut t = base.after(Duration::from_nanos(16_666_667)).unwrap();
    presenter.step_headless(t).expect("initial epoch step");

    let mut reader = presenter
        .supervisor_mut()
        .attach(SAMPLE_RATE, 2)
        .expect("attach reader");
    let mut block = vec![0.0_f32; 512 * 2];
    for _ in 0..4 {
        reader.fill(&mut block);
    }

    // Pumping frames must recover past the 2048-frame prefetch gap and deliver real PCM.
    let mut peak = 0.0_f32;
    for _ in 0..60 {
        t = t.after(Duration::from_nanos(16_666_667)).unwrap();
        presenter.step_headless(t).expect("step headless");
        reader.fill(&mut block);
        for &s in &block {
            peak = peak.max(s.abs());
        }
    }

    // Muting master volume (Settings Audio) must silence subsequent output cleanly.
    presenter.set_audio_gains(AudioGains {
        master: 0,
        ..AudioGains::UNITY
    });
    for _ in 0..24 {
        t = t.after(Duration::from_nanos(16_666_667)).unwrap();
        presenter.step_headless(t).expect("step headless muted");
        reader.fill(&mut block);
    }
    let muted_peak = block.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));

    expect(
        (peak > 1e-4, muted_peak < 1e-6),
        Expected::contract(
            "AudioStage lead buffer catches up past 4-slot AudioWorklet startup prefetch to deliver non-zero PCM and silences cleanly when master gain is muted",
            (true, true),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn hero_demo_shadow_fiend_cast_produces_live_pcm() {
    use dotaoss_proto::HeroId;
    use gemdota2_audio::SAMPLE_RATE;
    use gemdota2_client::Modifiers;
    use gemdota2_engine::api::{Clock, Duration};
    use gemdota2_feed::Match;
    use gemdota2_present::Presenter;
    use gemdota2_testkit::{Manual, capture::native::mount_pack_any};

    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let mut clock = Clock::new(Manual::default());
    let mut t = clock.now().expect("base");
    let mut presenter = Presenter::new(Match::network(), t, [1280, 720]);
    mount_pack_any(presenter.client_mut(), t, pack_dir).expect("mount pack");
    presenter.hydrate_pack(t);
    // Simulate spending 5 seconds on boot / Main Menu before launching Hero Demo; stale
    // boot timestamps must never jump the audio horizon ahead of tick 0 and expire casts.
    t = t.after(Duration::from_nanos(5_000_000_000)).unwrap();
    presenter
        .launch_demo(t, HeroId::SHADOW_FIEND)
        .expect("launch demo");
    presenter.hydrate_pack(t);
    let mut reader = presenter
        .supervisor_mut()
        .attach(SAMPLE_RATE, 2)
        .expect("attach");
    let mut block = vec![0.0_f32; 512 * 2];
    for _ in 0..4 {
        reader.fill(&mut block);
    }
    let step_ns = Duration::from_nanos(16_666_667);
    for _ in 0..10 {
        t = t.after(step_ns).unwrap();
        presenter.step_headless(t).expect("step");
    }
    // Establish a no-cast baseline window before learning/casting Shadowraze.
    let mut frame_block = vec![0.0_f32; 800 * 2];
    let mut baseline_peak = 0.0_f32;
    for _ in 0..20 {
        t = t.after(step_ns).unwrap();
        presenter.step_headless(t).expect("baseline step");
        reader.fill(&mut frame_block);
        for &s in &frame_block {
            baseline_peak = baseline_peak.max(s.abs());
        }
    }
    let started_before_cast = presenter.audio_counts().started;
    let stats = presenter.mount_stats();
    let c_o = presenter
        .on_key(t, "KeyO", Modifiers::default(), true, false)
        .unwrap();
    let _ = presenter
        .on_key(t, "KeyO", Modifiers::default(), false, false)
        .unwrap();
    t = t.after(step_ns).unwrap();
    presenter.step_headless(t).expect("step");
    let c_q1 = presenter
        .on_key(t, "KeyQ", Modifiers::default(), true, false)
        .unwrap();
    let _ = presenter
        .on_key(t, "KeyQ", Modifiers::default(), false, false)
        .unwrap();
    for _ in 0..6 {
        t = t.after(step_ns).unwrap();
        presenter.step_headless(t).expect("step");
    }
    let c_q2 = presenter
        .on_key(t, "KeyQ", Modifiers::default(), true, false)
        .unwrap();
    let _ = presenter
        .on_key(t, "KeyQ", Modifiers::default(), false, false)
        .unwrap();
    // Pull 800 stereo frames per 16.667 ms step (exact 1.0x 48 kHz real-time playback rate).
    let mut peak = 0.0_f32;
    let mut saw_raze_cooldown = false;
    for _ in 0..80 {
        t = t.after(step_ns).unwrap();
        presenter.step_headless(t).expect("step");
        if presenter.client().world_view(t).is_some_and(|v| {
            v.units.iter().any(|u| {
                u.hero == Some(HeroId::SHADOW_FIEND)
                    && u.abilities
                        .first()
                        .is_some_and(|a| a.cooldown_left().count() > 0)
            })
        }) {
            saw_raze_cooldown = true;
        }
        reader.fill(&mut frame_block);
        for &s in &frame_block {
            peak = peak.max(s.abs());
        }
    }
    expect(
        (
            stats.has_audio,
            c_o && c_q1 && c_q2,
            saw_raze_cooldown,
            presenter.audio_counts().started > started_before_cast,
            peak > baseline_peak.max(1e-4),
        ),
        Expected::contract(
            "Hero Demo Shadow Fiend accepts learn+cast keys, puts Shadowraze on cooldown, starts new cast audio, and produces PCM peak strictly above no-cast baseline",
            (true, true, true, true, true),
        ),
    );
}
