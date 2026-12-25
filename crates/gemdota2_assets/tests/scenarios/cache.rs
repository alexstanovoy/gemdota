#![cfg(all(feature = "cache", not(target_arch = "wasm32")))]
use gemdota2_assets::{
    AssetState, Assets, BootDescriptor, Cache, CurrentIndex, Epoch, Error, Identity, Link,
    SourceSound, Tier, Writer,
};
use std::fs;
use std::path::PathBuf;

struct Scratch(PathBuf);
impl Scratch {
    fn new(case: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("assets-v13-{case}-{}", std::process::id()));
        drop(fs::remove_dir_all(&path));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

#[test]
fn cas_store_publishes_atomically_rejects_corrupt_blobs_and_gcs_unreferenced() {
    let root = Scratch::new("cas_store");
    let cache = Cache::new(&root.0);
    let id_a = Identity::new([9; 32], [1; 32], [2; 32], Tier::Bc);
    let id_b = Identity::new([9; 32], [1; 32], [3; 32], Tier::Bc);

    let a = Link::<SourceSound>::from_digest([1; 16]);
    let b = Link::<SourceSound>::from_digest([2; 16]);
    let boot_link = Link::<BootDescriptor>::boot_descriptor();

    let mut writer_a = Writer::new(id_a, 64).unwrap();
    writer_a
        .insert(
            a,
            &SourceSound {
                bytes: vec![1, 2, 3, 4].into(),
            },
        )
        .unwrap();
    writer_a
        .insert(boot_link, &BootDescriptor::default())
        .unwrap();
    let mut encoded_a = writer_a.finish().unwrap();

    // Corrupted bundle digest fails store_encoded before publishing current.json.
    encoded_a.bundles[0].bytes[0] ^= 0xff;
    assert!(matches!(
        cache.store_encoded(&encoded_a),
        Err(Error::Invalid("bundle digest"))
    ));
    assert!(!cache.current_path().exists());

    // Restore and store cleanly.
    encoded_a.bundles[0].bytes[0] ^= 0xff;
    let pack_a = cache.store_encoded(&encoded_a).unwrap();
    assert!(cache.current_path().is_file());
    assert!(cache.manifest_path(encoded_a.root_b3).is_file());

    let reopened = cache.open_current().unwrap();
    assert_eq!(reopened.graph(), pack_a.graph());
    let mut assets = Assets::new(&reopened, Epoch::new(1));
    let key_a = reopened.key(a).unwrap();
    let req_a = reopened.request(key_a, assets.epoch()).unwrap();

    // Corrupt blob on disk fails verification cleanly; re-storing repairs it.
    let blob_path = cache.bundle_path(req_a);
    let orig = fs::read(&blob_path).unwrap();
    let mut corrupt = orig.clone();
    corrupt[0] ^= 0x55;
    fs::write(&blob_path, &corrupt).unwrap();
    assert!(matches!(
        cache.load(&reopened, req_a),
        Err(Error::Invalid("bundle digest"))
    ));
    cache.store_encoded(&encoded_a).unwrap();
    assets
        .publish(cache.load(&reopened, req_a).unwrap())
        .unwrap();
    let AssetState::Ready(sound) = assets.get(key_a) else {
        panic!("sound missing");
    };
    assert_eq!(sound.bytes, [1, 2, 3, 4]);

    // Publish second revision and GC old root & unreferenced blobs.
    let mut writer_b = Writer::new(id_b, 64).unwrap();
    writer_b
        .insert(
            b,
            &SourceSound {
                bytes: vec![5, 6, 7, 8, 9].into(),
            },
        )
        .unwrap();
    let encoded_b = writer_b.finish().unwrap();
    cache.store_encoded(&encoded_b).unwrap();
    assert!(cache.verify_root(encoded_b.root_b3).is_ok());

    // A fresh in-progress `.tmp` staging file from another process must survive `gc`.
    let foreign_tmp = cache.root().join("blobs").join("deadbeef.99999.0.tmp");
    fs::write(&foreign_tmp, b"staging").unwrap();

    let gc = cache.gc(&[]).unwrap();
    assert_eq!(gc.kept_roots, 1);
    assert_eq!(gc.removed_roots, 1);
    assert!(gc.removed_blobs >= 1);
    assert!(
        foreign_tmp.is_file(),
        "gc must not delete fresh foreign .tmp files"
    );
    assert!(cache.verify_root(encoded_b.root_b3).is_ok());
}

#[test]
fn current_json_rejects_incompatible_schema_immediately() {
    let bad = r#"{"format": 13, "schema": 12, "shape": "0000000000000000000000000000000000000000000000000000000000000000", "roots": {}}"#;
    let err = CurrentIndex::from_json(bad).unwrap_err();
    assert!(matches!(err, Error::Incompatible { .. }));
    assert_eq!(
        err.to_string(),
        "pack schema 12 ≠ client 32 — run gemdota2_cooker cook"
    );
}
