use gemdota2_audio::*;
use heatel::{
    Budget, DirSource, Resource, Vpk,
    anim::{AnimationSet, EventData},
    panorama,
    sound::SoundEventGraph,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
#[ignore = "requires original build 6997 archives"]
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
    assert_eq!(seen, [1884, 1917]);
    assert_eq!((files, graph.event_names().len()), (946, 105628));
    let names: BTreeSet<_> = graph.event_names().map(str::to_ascii_lowercase).collect();
    let mut resolved = BTreeSet::new();
    let mut unresolved = BTreeSet::new();
    for key in table.definitions(Definition::Ability) {
        for name in table.events(Trigger::AbilityCast, key) {
            if !names.contains(&name.to_ascii_lowercase()) {
                unresolved.insert(name.to_owned());
            }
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
    assert_eq!(markers["AE_CL_PLAYSOUND"], 6614);
    assert_eq!(markers["AE_CL_SPEECH"], 448);
    assert_eq!(markers["AE_DOTA_PLAY_SOUND_ATTACK"], 188);
    assert_eq!(markers["AE_CL_STOPSOUND"], 74);
    assert_eq!(markers["AE_CL_PLAYSOUND_POSITION"], 30);
    assert_eq!(markers["AE_DOTA_PLAY_SOUND_ATTACK_BACKSTAB"], 5);
    assert_eq!(resolved.len(), 323);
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
