use gemdota2_audio::{
    Action, Audience, Catalog, Clip, Cooker, Epoch, Key, Media, Perspective, Point, Routing,
    Sample, Seed, Source,
};
use gemdota2_engine::api::{Marker, Soundtrack, Speed, TickRate};
use gemdota2_testkit::{Expected, expect};
use std::{path::PathBuf, sync::Arc};

fn install_event(root: &str) -> (Arc<Catalog>, Media) {
    let dota = PathBuf::from(
        std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota for the soundevent fixture"),
    );
    let mounts = [dota.clone(), dota.join("../core")].map(|path| {
        let source = heatel::DirSource::new(path);
        let archive = heatel::Vpk::open(&source, "pak01_dir.vpk").unwrap();
        (source, archive)
    });
    let mut read = |path: &str| {
        let (source, archive) = mounts
            .iter()
            .find(|(_, archive)| archive.get(path).is_some())
            .ok_or_else(|| format!("missing {path}"))?;
        archive.read_file(source, path).map_err(|e| e.to_string())
    };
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
