use gemdota2_audio::{
    Action, Audience, Catalog, Clip, Cooker, Epoch, Key, Media, Perspective, Point, Routing,
    Sample, Seed, Source,
};
use gemdota2_engine::api::{Marker, Soundtrack, Speed, TickRate};
use gemdota2_testkit::{Expected, expect};
use std::sync::Arc;

fn install_event(root: &str) -> (Arc<Catalog>, Media) {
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
    let routing = Routing::read(
        &read("scripts/soundmixers.txt").unwrap(),
        Some(&read("sounds/graphs/__main__.vmix_c").unwrap()),
    )
    .unwrap();
    let catalog = Catalog::compile(&cooker.graph, routing, [root]).unwrap();
    let mut media = Media::new(16 << 20);
    for id in catalog.clips() {
        media
            .insert(id, Clip::decode(&read(catalog.path(id)).unwrap()).unwrap())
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
            TickRate::synthetic(30).unwrap(),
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
fn live_cast_commit_uses_the_typed_registry_and_a_projected_emitter() {
    use bota_proto::{AbilityId, AbilitySlot, EventKind, HeroId, SlotId, Target};
    use gemdota2_engine::api::{Action as Intent, Input};
    use gemdota2_testkit::{Client, Server};
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let rate = player.app().rate().unwrap();
    let frame = player.frame();
    let id = frame.hero(SlotId(0)).unwrap().observation().id;
    let (mut track, catalog, media, follow, event_name) = local_call(id, rate);
    let stamp = frame.presented();
    player.act(Input::Play(stamp, Intent::Learn(AbilitySlot(0))));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    let stamp = player.frame().presented();
    player.act(Input::Play(
        stamp,
        Intent::Cast(AbilitySlot(0), Target::None),
    ));
    let mut commit = None;
    for _ in 0..rate.hz() {
        Client::step_observing(&mut player, &mut other, |context| {
            for fact in context.facts() {
                if matches!(fact.event(),EventKind::AbilityCast{caster,ability:AbilityId::BERSERKERS_CALL,..} if *caster==id)
                {
                    // The demo horn is at tick one. Count from that observation
                    // independently of the presentation and audio time maps.
                    let tick = fact.tick().index();
                    commit = Some((
                        Sample((u64::from(tick) - 1) * 48_000 / u64::from(rate.hz())),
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
        TickRate::synthetic(20).unwrap(),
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
    use bota_proto::{AbilityId, EntityId, EventKind, Team, WorldView};
    use gemdota2_audio::{Bindings, Emitter, View};
    use gemdota2_engine::api::{Clock, World};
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
    let rate = TickRate::synthetic(60).unwrap();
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
    audio.bind_casts(&bindings, &[AbilityId::RUPTURE]).unwrap();
    let id = |idx| EntityId { idx, generation: 0 };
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
    let mut world = World::new(rate, Team::Radiant, 1);
    let frame = WorldView {
        tick: 1,
        viewer: Some(Team::Radiant),
        ..WorldView::default()
    };
    let edge = EventKind::AbilityCast {
        caster: id(1),
        ability: AbilityId::RUPTURE,
        target: Some(Box::new(id(3))),
        point: None,
        level: Some(1),
        facing: None,
        audience: None,
    };
    world
        .ingest(
            Clock::new(Manual::default()).now().unwrap(),
            Arc::new(frame),
            &[edge],
            |context| {
                audio
                    .commits(&context, Audience::Player(0), 0, |_| None)
                    .unwrap();
            },
        )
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

pub(super) fn local_call(
    id: bota_proto::EntityId,
    rate: TickRate,
) -> (
    Soundtrack,
    Arc<Catalog>,
    Media,
    gemdota2_audio::Follow,
    String,
) {
    use bota_proto::AbilityId;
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
    track
        .bind_casts(&bindings, &[AbilityId::BERSERKERS_CALL])
        .unwrap();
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
    use bota_proto::{AbilityId, AbilitySlot, ClientMsg, HeroId, Order, SlotId, Target};
    use gemdota2_engine::api::{InputRouter, KeyRoute, Keys};
    use gemdota2_testkit::{Client, Install, Server};
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let seat = SlotId(0);
    let actor = player.frame().hero(seat).unwrap().observation().id;
    let rate = player.app().rate().unwrap();
    let (mut track, catalog, media, _, _) = local_call(actor, rate);
    let mut keys = InputRouter::new(
        Keys::import(&Install::open().read("cfg/dotakeys.lst").unwrap(), "ARROW").unwrap(),
    );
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
                slot: AbilitySlot(0),
            },
        ),
        (
            2,
            Order::Cast {
                slot: AbilitySlot(0),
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
                    queue: false,
                    seen: Some(seen),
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
    for _ in 0..rate.hz() {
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
    let onset = Sample(u64::from(releases[0] - 1) * 48_000 / u64::from(rate.hz()));
    verify_pcm(&mut track, &catalog, &media, onset);
}
