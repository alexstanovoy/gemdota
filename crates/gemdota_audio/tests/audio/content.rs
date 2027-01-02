use gemdota_audio::*;
use heatel::{
    Budget, DirSource, Resource, Vpk,
    anim::{AnimationSet, EventData},
    panorama,
    sound::SoundEventGraph,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
#[ignore = "requires original build 7029 archives"]
fn full_archive_census_preserves_authored_markers_and_panorama_bindings() {
    let src = DirSource::new(std::env::var("DOTA_DIR").unwrap());
    let vpk = Vpk::open(&src, "pak01_dir.vpk").unwrap();
    let mut read = |p: &str| vpk.read_file(&src, p).map_err(|e| e.to_string());
    let mut table = Bindings::read(&mut read).unwrap();
    let mut markers = BTreeMap::new();
    let mut graph = SoundEventGraph::default();
    let mut files = 0;
    let mut seen = [0; 2];
    for path in vpk.entries().map(|e| e.path()) {
        if path.starts_with("panorama/layout/") && path.ends_with(".vxml_c") {
            let doc = panorama::read_layout(&read(&path).unwrap()).unwrap();
            seen[0] += 1;
            table.layout(&doc);
        } else if path.starts_with("panorama/styles/") && path.ends_with(".vcss_c") {
            let doc = panorama::read_style(&read(&path).unwrap()).unwrap();
            seen[1] += 1;
            table.stylesheet(&doc);
        } else if path.ends_with(".vsndevts_c") && path.starts_with("soundevents/") {
            let bytes = read(&path).unwrap();
            let resource = Resource::parse(&bytes).unwrap();
            graph
                .read_events(&resource, &mut Budget::new(64 << 20))
                .unwrap();
            files += 1;
        }
    }
    assert_eq!(seen, [1908, 1944]);
    assert_eq!((files, graph.event_names().len()), (955, 111202));
    let names: BTreeSet<_> = graph.event_names().map(str::to_ascii_lowercase).collect();
    let mut resolved = BTreeSet::new();
    let mut unresolved = BTreeSet::new();
    for key in table.definitions(Definition::Ability) {
        if let Some(name) = table.quiz(key)
            && !names.contains(&name.to_ascii_lowercase())
        {
            unresolved.insert(name.to_owned());
        }
    }
    assert_eq!(unresolved.len(), 20);
    let heroes: Vec<_> = table
        .definitions(Definition::Hero)
        .map(str::to_owned)
        .collect();
    for hero in heroes {
        let data = read(&format!("scripts/npc/heroes/{hero}.txt")).unwrap();
        let entries = heatel::keyvalues::parse_kv(heatel::keyvalues::text(&data).unwrap()).unwrap();
        let model = entries
            .get("DOTAHeroes")
            .unwrap()
            .get(&hero)
            .unwrap()
            .nonempty("Model")
            .unwrap();
        let model = read(&format!("{model}_c")).unwrap();
        let set = AnimationSet::read(&Resource::parse(&model).unwrap()).unwrap();
        for m in set.clips.iter().flat_map(|c| &c.events) {
            if m.name.contains("SOUND") || m.name.contains("SPEECH") {
                *markers.entry(m.name.clone()).or_insert(0usize) += 1;
            }
            if let EventData::PlaySound { sound, .. } = &m.data
                && names.contains(&sound.to_ascii_lowercase())
            {
                resolved.insert(sound.clone());
            }
            table.animation(m);
        }
    }
    assert_eq!(markers["AE_CL_PLAYSOUND"], 6633);
    assert_eq!(markers["AE_CL_SPEECH"], 449);
    assert_eq!(markers["AE_DOTA_PLAY_SOUND_ATTACK"], 189);
    assert_eq!(markers["AE_CL_STOPSOUND"], 74);
    assert_eq!(markers["AE_CL_PLAYSOUND_POSITION"], 30);
    assert_eq!(markers["AE_DOTA_PLAY_SOUND_ATTACK_BACKSTAB"], 5);
    assert_eq!(resolved.len(), 326);
    let mut cooker = Cooker::default();
    cooker.graph = graph;
    table.resolve(&cooker);
    let coverage = table.coverage();
    assert_eq!(coverage[&Trigger::Panorama], 173);
    eprintln!("linked {:?}", coverage);
    let missing: Vec<_> = table
        .missing
        .iter()
        .filter(|row| matches!(row.trigger, Trigger::Panorama | Trigger::Marker))
        .map(|r| r.event.as_str())
        .collect();
    eprintln!(
        "missing {} {:?}",
        missing.len(),
        missing.iter().take(8).collect::<Vec<_>>()
    );
    assert!(
        table
            .events(Trigger::Panorama, "ui_friends_slide_in")
            .next()
            .is_some()
    );
}

#[test]
#[ignore = "red: GD-G16-047: a voice clip outside any mix group fails the stack instead of playing silence"]
fn phoenix_may_be_told_to_move_over_and_over() {
    use crate::support::Install;
    use std::sync::Arc;

    let install = Install::open();
    let mut read = |p: &str| install.read(p);
    let mut cooker = Cooker::default();
    cooker
        .load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    cooker
        .load(
            &mut read,
            "soundevents/voscripts/game_sounds_vo_phoenix.vsndevts",
        )
        .unwrap();
    let book =
        Arc::new(Book::read(&mut read, "scripts/talker/response_rules_phoenix.vrr").unwrap());
    let routing = Routing::read(
        &read("scripts/soundmixers.txt").unwrap(),
        Some(&read("sounds/graphs/__main__.vmix_c").unwrap()),
    )
    .unwrap();
    let events: Vec<&str> = book
        .events()
        .filter(|name| cooker.graph.event_definition(name).is_some())
        .collect();
    let bank = Arc::new(Catalog::compile(&cooker.graph, routing, events).unwrap());
    let mut media = Media::new(8 << 20);
    for clip in bank.clips() {
        media
            .insert(clip, Clip::pcm(SAMPLE_RATE, 1, vec![0.25; 480]).unwrap())
            .unwrap();
    }
    let mut engine = AudioEngine::new(
        Arc::clone(&bank),
        Epoch::default(),
        Perspective::Player { seat: 1, team: 0 },
        Seed {
            match_id: 1,
            perspective: 1,
        },
        Sample(0),
        AudioTime::default(),
    );
    let book_id = engine.register_book(book).unwrap();
    let speaker = Follow {
        subject: Subject {
            name: 1,
            generation: 1,
        },
        attachment: 0,
    };
    let mut view = View::default();
    view.emitters.insert(
        speaker,
        Emitter {
            local: true,
            class: "npc_dota_hero_phoenix".into(),
            ..Default::default()
        },
    );
    engine.project(Epoch::default(), view).unwrap();

    let mut cries = 0usize;
    let mut at_sample = 0u64;
    for order in 0..40u64 {
        let req = Request {
            epoch: Epoch::default(),
            key: Key {
                occurrence: order + 1,
                ..Default::default()
            },
            at: Time::Game(engine.clock().game_at(Sample(at_sample))),
            audience: Audience::Player(1),
            source: Some(Source::Follow(speaker)),
        };
        let query = Query {
            speaker: Speaker::Unit(speaker.subject),
            book: book_id,
            concept: "TLK_DOTA_MOVE",
            facts: &[("classname", "npc_dota_hero_phoenix")],
            muted: false,
            interrupt: false,
        };
        if engine.respond(req, query).unwrap().is_some() {
            cries += 1;
        }
        at_sample += 5 * u64::from(SAMPLE_RATE);
        engine
            .advance(Sample(at_sample), &media)
            .expect("an unroutable clip should play as silence, not fail the stack");
    }
    assert!(cries > 0, "Phoenix answers move orders");
}
