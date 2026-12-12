use gemdota2_assets::{AssetState, Assets, Epoch, Pack, Tier, cook::Plan};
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
    let pack = Pack::open(&cooked.bytes.index, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        assets
            .publish(
                pack.decode(req, &cooked.bytes.shards[req.ordinal()])
                    .unwrap(),
            )
            .unwrap();
    }
    let AssetState::Ready(clip) = assets.get(pack.key(key).unwrap()) else {
        panic!("sound was not resolved")
    };
    assert_eq!(assets.census().ready, 1);
    assert_eq!(clip.bytes, bytes);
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
    let pack = Pack::open(&cooked.bytes.index, cooked.identity).unwrap();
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
    let pack = Pack::open(&cooked.bytes.index, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(2));
    let key = pack.key(link).unwrap();
    let req = pack.request(key, assets.epoch()).unwrap();
    assets
        .publish(
            pack.decode(req, &cooked.bytes.shards[req.ordinal()])
                .unwrap(),
        )
        .unwrap();
    let AssetState::Ready(wave) = assets.get(key) else {
        panic!("missing verified addon wave");
    };
    assert_eq!(
        wave.bytes,
        std::fs::read(root.join("conquest/sounds/capture_point_channel.vsnd_c")).unwrap()
    );
}
