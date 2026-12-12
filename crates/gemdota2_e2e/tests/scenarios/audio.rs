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
        .load(
            &mut read,
            "soundevents/game_sounds_heroes/game_sounds_axe.vsndevts",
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
fn live_cast_commit_uses_the_installed_binding_and_a_projected_emitter() {
    use bota_proto::{AbilityId, AbilitySlot, EventKind, HeroId, SlotId, Target};
    use gemdota2_audio::{Emitter, View};
    use gemdota2_engine::api::{Action as Intent, Input};
    use gemdota2_testkit::{Client, Install, Server};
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
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let rate = player.app().rate().unwrap();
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
    track.bind_commit(AbilityId::BERSERKERS_CALL, &npc).unwrap();
    let frame = player.frame();
    let id = frame.hero(SlotId(0)).unwrap().observation().id;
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
            track.commits(context, Audience::Player(0), 0).unwrap();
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
