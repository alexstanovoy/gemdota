use gemdota2_assets::{AssetState, Assets, Epoch, Pack, Tier};
use gemdota2_cooker::Plan;
use heatel::{Budget, Resource, sound::Sound};

#[test]
fn legacy_paths_resolve_to_the_exact_compiled_sound_and_do_not_duplicate_shards() {
    let game = super::install();
    let mut plan = Plan::new(Tier::Bc, 0);
    let key = plan
        .source_sound(r"Sounds\TalentContent\season_12\community_broadcasts\bts_1.WAV")
        .unwrap();
    let original = "sounds/talentcontent/season_12/community_broadcasts/bts_1.vsnd_c";
    assert_eq!(key, plan.source_sound(original).unwrap());
    let bytes = game.read(original).unwrap();
    let edit = Resource::parse(&bytes)
        .unwrap()
        .kv3(b"RED2")
        .unwrap()
        .unwrap();
    let files = edit.root.get("m_InputDependencies").unwrap().slice();
    assert!(files.iter().any(|v| {
        v.get("m_RelativeFilename")
            .and_then(heatel::kv3::Value::as_str)
            == Some("sounds/talentcontent/season_12/community_broadcasts/bts_1.mp3")
    }));
    let cooked = plan.cook(game, [0; 32]).unwrap();
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        assets
            .publish(
                pack.decode(req, &cooked.store.bundles[req.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    let AssetState::Ready(clip) = assets.get(pack.key(key).unwrap()) else {
        panic!("sound was not resolved")
    };
    assert_eq!(assets.census().ready, 1);
    assert_eq!(clip.bytes.as_slice(), bytes.as_slice());
    Sound::parse(&clip.bytes, &mut Budget::new(64 << 20)).unwrap();
}

#[test]
fn missing_waves_cannot_select_a_similar_recording() {
    let game = super::install();
    let mut plan = Plan::new(Tier::Bc, 0);
    let key = plan
        .source_sound("sounds/teamfancontent/ti_2023/89511038_2.wav")
        .unwrap();
    let cooked = plan.cook(game, [0; 32]).unwrap();
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let assets = Assets::new(&pack, Epoch::new(1));
    assert!(matches!(
        assets.get(pack.key(key).unwrap()),
        AssetState::Missing(_)
    ));
    assert_eq!(
        cooked.missing,
        ["sounds/teamfancontent/ti_2023/89511038_2.vsnd_c"]
    );
}

#[test]
fn an_addon_wave_requires_its_explicit_event_bank() {
    let root =
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap()).join("../dota_addons");
    let game = super::install();
    let path = "sounds/capture_point_channel.vsnd";
    assert!(!game.contains_resource(path));
    let bank = "soundevents/soundevents_conquest.vsndevts_c";
    let declared = game
        .resource(bank, |r| {
            Ok(heatel::sound::read_sound_events(
                r,
                &mut Budget::new(1 << 24),
            )?)
        })
        .unwrap();
    assert!(declared.iter().any(|e| e.files.iter().any(|f| f == path)));
    let mut plan = Plan::new(Tier::Bc, 0);
    assert!(
        plan.addon_sound(&root, "soundevents/soundevents_other.vsndevts_c", path)
            .unwrap()
            .is_none()
    );
    let link = plan.addon_sound(&root, bank, path).unwrap().unwrap();
    let cooked = plan.cook(game, [0; 32]).unwrap();
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(2));
    let key = pack.key(link).unwrap();
    let req = pack.request(key, assets.epoch()).unwrap();
    assets
        .publish(
            pack.decode(req, &cooked.store.bundles[req.ordinal()].bytes)
                .unwrap(),
        )
        .unwrap();
    let AssetState::Ready(wave) = assets.get(key) else {
        panic!("missing verified addon wave");
    };
    assert_eq!(
        wave.bytes.as_slice(),
        std::fs::read(root.join("conquest/sounds/capture_point_channel.vsnd_c"))
            .unwrap()
            .as_slice()
    );
}

#[test]
fn every_recovered_wave_has_the_same_stem_in_compiler_inputs() {
    use heatel::kv3::Value;
    use std::collections::BTreeSet;
    let game = super::install();
    let mut names = BTreeSet::new();
    for entry in game.entries().filter(|entry| entry.ext() == "vsndevts_c") {
        let events = game
            .resource(&entry.path(), |r| {
                Ok(heatel::sound::read_sound_events(
                    r,
                    &mut Budget::new(256 << 20),
                )?)
            })
            .unwrap();
        for name in events.into_iter().flat_map(|event| event.files) {
            let name = name.to_ascii_lowercase().replace('\\', "/");
            if let Some(path) = name.strip_suffix(".wav") {
                names.insert(path.to_owned());
            }
        }
    }
    let mut proven = 0;
    let mut missing = vec![];
    for path in names {
        let source = format!("{path}.wav");
        if !game.contains_resource(&source) {
            missing.push(source);
            continue;
        }
        let expected = format!("{path}.mp3");
        game.resource(&source, |r| {
            let declared = if let Some(edit) = r.kv3(b"RED2") {
                edit?
                    .root
                    .get("m_InputDependencies")
                    .unwrap()
                    .slice()
                    .iter()
                    .any(|entry| {
                        entry.get("m_RelativeFilename").and_then(Value::as_str) == Some(&expected)
                    })
            } else {
                r.block(b"REDI")
                    .unwrap()
                    .split(|&b| b == 0)
                    .any(|v| v == expected.as_bytes())
            };
            assert!(declared, "unproven source {source}");
            Ok(())
        })
        .unwrap();
        proven += 1;
    }
    assert_eq!(proven, 616);
    assert_eq!(missing, ["sounds/teamfancontent/ti_2023/89511038_2.wav"]);
}
