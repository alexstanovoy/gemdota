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
