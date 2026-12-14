#![cfg(all(feature = "cache", not(target_arch = "wasm32")))]
use gemdota2_assets::{
    AssetState, Assets, Cache, Epoch, Error, Identity, Link, SourceSound, Tier, Writer,
};
use std::fs;
use std::path::PathBuf;

struct Scratch(PathBuf);
impl Scratch {
    fn new(case: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("assets-{case}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn cache_cannot_publish_partial_or_mixed_data_and_repairs_a_corrupt_shard() {
    let root = Scratch::new("cache");
    let cache = Cache::new(&root.0);
    let id = Identity::new([1; 32], [2; 32], Tier::Bc);
    assert!(cache.open(id).unwrap().is_none());
    let mut writer = Writer::new(id, 8).unwrap();
    let a = Link::from_digest([1; 16]);
    let b = Link::from_digest([2; 16]);
    writer
        .insert(
            a,
            &SourceSound {
                bytes: vec![1, 2, 3, 4],
            },
        )
        .unwrap();
    writer
        .insert(
            b,
            &SourceSound {
                bytes: vec![5, 6, 7, 8],
            },
        )
        .unwrap();
    let mut bytes = writer.finish().unwrap();
    bytes.shards.swap(0, 1);
    assert!(matches!(
        cache.store(id, &bytes),
        Err(Error::Invalid("shard size or digest"))
    ));
    assert!(cache.open(id).unwrap().is_none());
    bytes.shards.swap(0, 1);
    let pack = cache.store(id, &bytes).unwrap();
    assert!(
        cache
            .open(Identity::new([1; 32], [2; 32], Tier::Astc))
            .unwrap()
            .is_none()
    );
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let key = pack.key(b).unwrap();
    let req = pack.request(key, assets.epoch()).unwrap();
    let path = cache.shard_path(req);
    fs::write(&path, [1; 8]).unwrap();
    assert!(matches!(
        cache.load(&pack, req),
        Err(Error::Invalid("shard size or digest"))
    ));
    cache.store(id, &bytes).unwrap();
    let reopened = cache.open(id).unwrap().unwrap();
    assets.publish(cache.load(&reopened, req).unwrap()).unwrap();
    let AssetState::Ready(sound) = assets.get(key) else {
        panic!("sound missing")
    };
    assert_eq!(sound.bytes, [5, 6, 7, 8]);
    fs::write(cache.index_path(id), [0; 128]).unwrap();
    assert!(matches!(cache.open(id), Err(Error::Invalid("pack magic"))));
}

#[test]
fn descriptor_round_trips_and_rejects_tampering_or_mismatched_graph() {
    use gemdota2_assets::{
        AbilitySpecials, DefaultKeymap, Descriptor, HudArt, MapFrame, ShopCatalog,
    };
    let root = Scratch::new("descriptor");
    let cache = Cache::new(&root.0);
    let id = Identity::new([5; 32], [6; 32], Tier::Bc);
    let mut writer = Writer::new(id, 64).unwrap();
    let link = Link::from_digest([9; 16]);
    writer
        .insert(
            link,
            &SourceSound {
                bytes: vec![1, 2, 3, 4],
            },
        )
        .unwrap();
    let encoded = writer.finish().unwrap();
    let pack = cache.store(id, &encoded).unwrap();
    let desc = Descriptor {
        identity: id,
        graph: pack.graph(),
        map_world: None,
        water_flow: None,
        map_frame: Some(MapFrame {
            sim_offset: [9216, 9216],
            world_bounds: [-256, -256, 18944, 18944],
            fog_bounds: [-256, -256, 18944, 18944],
            minimap_bounds: [-256, -256, 18944, 18944],
        }),
        hud_layouts: vec!["panorama/layout/hud/dota_hud_main.vxml_c".into()],
        hud_layout_manifest: vec![gemdota2_assets::NamedPath {
            name: "DOTAHud".into(),
            path: "panorama/layout/hud/dota_hud_main.vxml_c".into(),
        }],
        fonts: vec!["panorama/fonts/radiance-regular.otf".into()],
        locales: vec!["resource/localization/dota_english.txt".into()],
        hud_art: HudArt::default(),
        shop_catalog: ShopCatalog::default(),
        default_keymap: DefaultKeymap::default(),
        ability_specials: AbilitySpecials::default(),
        sound_manifests: vec!["soundevents/soundevents_manifest.vrman_c".into()],
        sound_mixers: Some("scripts/soundmixers.txt".into()),
        sound_vmix: Some("sounds/graphs/__main__.vmix_c".into()),
        ability_scripts: vec![],
        hero_scripts: vec![],
        ability_particles: vec![],
        appearances: vec![],
        default_portrait: None,
        scene_worlds: vec![],
        ui_particles: vec![],
    };
    cache.store_descriptor(&desc).unwrap();
    let (loaded, reopened) = cache.open_descriptor().unwrap();
    assert_eq!(loaded, desc);
    assert_eq!(reopened.graph(), pack.graph());

    // Tampered descriptor digest must fail.
    let mut tampered = desc.encode();
    tampered[20] ^= 0xff;
    assert!(matches!(
        Descriptor::decode(&tampered),
        Err(Error::Invalid("descriptor digest"))
    ));

    // Wrong graph binding must fail as Stale.
    let mut stale = desc;
    stale.graph[0] ^= 0xff;
    cache.store_descriptor(&stale).unwrap();
    assert!(matches!(cache.open_descriptor(), Err(Error::Stale)));
}

#[cfg(feature = "cook")]
#[test]
fn full_digest_covers_nested_payloads_and_is_independent_of_install_location() {
    use gemdota2_assets::cook::install_digest;
    let a = Scratch::new("a");
    let b = Scratch::new("b");
    for root in [&a.0, &b.0] {
        fs::write(root.join("steam.inf"), "ClientVersion=6997").unwrap();
        fs::create_dir(root.join("maps")).unwrap();
        fs::write(root.join("maps/test.vpk"), [1, 2, 3]).unwrap();
    }
    let expected = install_digest(&a.0).unwrap();
    assert_eq!(expected, install_digest(&b.0).unwrap());
    fs::write(b.0.join("maps/test.vpk"), [1, 2, 4]).unwrap();
    assert_ne!(expected, install_digest(&b.0).unwrap());
}
