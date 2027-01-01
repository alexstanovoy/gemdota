#![cfg(all(feature = "cache", not(target_arch = "wasm32")))]
use gemdota_assets::{
    AssetState, Assets, BootDescriptor, BucketId, BucketRole, BucketSpec, Cache, CurrentIndex,
    Epoch, Error, Identity, Link, PartitionLayout, Previous, Screen, ScreenPlan, SourceSound, Tier,
    Writer,
    pack::{Held, compress_frame_lz4},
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

    let gc = cache.gc(&[]).unwrap();
    assert_eq!(gc.kept_roots, 1);
    assert_eq!(gc.removed_roots, 1);
    assert!(gc.removed_blobs >= 1);
    assert!(cache.verify_root(encoded_b.root_b3).is_ok());
}

#[test]
fn current_json_rejects_incompatible_schema_immediately() {
    let bad = r#"{"format": 13, "schema": 12, "shape": "0000000000000000000000000000000000000000000000000000000000000000", "roots": {}}"#;
    let err = CurrentIndex::from_json(bad).unwrap_err();
    assert!(matches!(err, Error::Incompatible { .. }));
    assert_eq!(
        err.to_string(),
        "pack schema 12 ≠ client 45 — run gemdota_cooker cook"
    );
}

fn two_bucket_writer(
    identity: Identity,
    first_payload: Vec<u8>,
    second_payload: Vec<u8>,
    swap_order: bool,
) -> (Writer, PartitionLayout) {
    let link_a = Link::<SourceSound>::from_digest([0x11; 16]);
    let link_b = Link::<SourceSound>::from_digest([0x22; 16]);
    let mut writer = Writer::new(identity, 64).unwrap();
    writer
        .insert(
            link_a,
            &SourceSound {
                bytes: first_payload.into(),
            },
        )
        .unwrap();
    writer
        .insert(
            link_b,
            &SourceSound {
                bytes: second_payload.into(),
            },
        )
        .unwrap();
    let mut buckets = vec![
        BucketSpec {
            role: BucketRole::Boot,
            name: "first".to_owned(),
            deps: Vec::new(),
            primary: vec![link_a.id()],
            extra: Vec::new(),
        },
        BucketSpec {
            role: BucketRole::Audio,
            name: "second".to_owned(),
            deps: Vec::new(),
            primary: vec![link_b.id()],
            extra: Vec::new(),
        },
    ];
    if swap_order {
        buckets.swap(0, 1);
    }
    let layout = PartitionLayout {
        buckets,
        plans: vec![ScreenPlan {
            screen: Screen::Boot,
            buckets: vec![BucketId(0), BucketId(1)],
        }],
        ..PartitionLayout::default()
    };
    (writer, layout)
}

#[test]
fn store_ahead_streams_bit_exact_store_blocks_gc_while_leased_and_sweeps_aborted_blobs() {
    let identity = Identity::new([5; 32], [6; 32], [7; 32], Tier::Bc);
    let payload_a = vec![0x3a; 4096];
    let payload_b = (0..4096).map(|i| (i % 19) as u8).collect::<Vec<_>>();

    // Baseline in-memory store.
    let mem_dir = Scratch::new("stream_mem");
    let mem_cache = Cache::new(&mem_dir.0);
    let (writer, layout) = two_bucket_writer(identity, payload_a.clone(), payload_b.clone(), false);
    let baseline = writer
        .finish_partitioned(layout, compress_frame_lz4)
        .unwrap();
    mem_cache.store_encoded(&baseline).unwrap();

    // Streamed store using `write_lease` + `store_ahead` + `finish_store_with_encoder`.
    let stream_dir = Scratch::new("stream_ahead");
    let stream_cache = Cache::new(&stream_dir.0);
    let lease = stream_cache.write_lease().unwrap();
    let (writer, layout) = two_bucket_writer(identity, payload_a, payload_b, false);
    let partition = writer.partition(layout).unwrap();
    let mut buckets = Vec::new();
    for ord in 0..partition.bucket_count() {
        let mut bucket = partition.encode_bucket(ord, compress_frame_lz4).unwrap();
        stream_cache.store_ahead(bucket.bundle_mut()).unwrap();
        assert!(
            bucket.bundle_mut().bytes.is_empty(),
            "store_ahead must release payload bytes after writing"
        );
        assert!(bucket.bundle_mut().stored_len > 0);
        buckets.push(bucket);
    }

    // Active lease must block `gc` so unreferenced in-flight blobs cannot be swept.
    assert!(matches!(
        stream_cache.gc(&[]),
        Err(Error::Invalid("cache busy with active store"))
    ));

    let streamed = partition.finish(buckets, compress_frame_lz4).unwrap();
    assert_eq!(streamed.root_b3, baseline.root_b3);
    assert_eq!(streamed.manifest, baseline.manifest);
    assert_eq!(streamed.total_stored_bytes(), baseline.total_stored_bytes());

    let pack = stream_cache.begin_store(&streamed).unwrap();
    for bundle in &streamed.bundles {
        stream_cache.store_bundle(&pack, bundle).unwrap();
    }
    stream_cache
        .finish_store_with_encoder(&streamed, Some("lz4-flex:v1"))
        .unwrap();
    drop(lease);

    stream_cache.verify_root(streamed.root_b3).unwrap();
    for bundle in &baseline.bundles {
        let a = fs::read(mem_cache.blob_path(bundle.bundle_b3)).unwrap();
        let b = fs::read(stream_cache.blob_path(bundle.bundle_b3)).unwrap();
        assert_eq!(a, b);
    }

    // Simulate an aborted streaming write: drop its lease without publishing, then confirm `gc`
    // sweeps the orphan blob while keeping the published pack intact.
    let (orphan_writer, orphan_layout) =
        two_bucket_writer(identity, vec![0x99; 2048], vec![0x44; 2048], false);
    let orphan_partition = orphan_writer.partition(orphan_layout).unwrap();
    let mut orphan_bucket = orphan_partition
        .encode_bucket(0, compress_frame_lz4)
        .unwrap();
    {
        let _aborted_lease = stream_cache.write_lease().unwrap();
        stream_cache
            .store_ahead(orphan_bucket.bundle_mut())
            .unwrap();
    }
    let stats = stream_cache.gc(&[]).unwrap();
    assert_eq!(stats.removed_blobs, 1);
    assert_eq!(stats.kept_roots, 1);
    stream_cache.verify_root(streamed.root_b3).unwrap();
}

#[test]
fn previous_reuses_unchanged_bundles_only_when_encoder_stamp_matches() {
    let dir = Scratch::new("previous_reuse");
    let cache = Cache::new(&dir.0);
    let identity = Identity::new([3; 32], [4; 32], [5; 32], Tier::Bc);
    let payload_a = vec![0x7c; 8192];
    let payload_b = (0..8192).map(|i| ((i * 7) % 31) as u8).collect::<Vec<_>>();

    let (writer, layout) = two_bucket_writer(identity, payload_a.clone(), payload_b.clone(), false);
    let initial = writer
        .finish_partitioned(layout, compress_frame_lz4)
        .unwrap();
    let pack = cache.begin_store(&initial).unwrap();
    for bundle in &initial.bundles {
        cache.store_bundle(&pack, bundle).unwrap();
    }
    cache
        .finish_store_with_encoder(&initial, Some("lz4-flex:v1"))
        .unwrap();

    // Encoder mismatch must strictly refuse reuse.
    assert!(
        Previous::open_for_encoder(Cache::new(&dir.0), Tier::Bc, "zstd:v1:level=9:wlog=23")
            .is_none()
    );
    assert!(Previous::open_for_encoder(Cache::new(&dir.0), Tier::Astc, "lz4-flex:v1").is_none());

    // Exact stamp match enables reuse, even when bucket ordinals move (header bytes 14..16 rewritten).
    let prev = Previous::open_for_encoder(Cache::new(&dir.0), Tier::Bc, "lz4-flex:v1")
        .expect("matching encoder stamp must open Previous");
    let held = |digest: &[u8; 32], bucket: u16| prev.bundle(digest, bucket);

    let (swapped_writer, swapped_layout) =
        two_bucket_writer(identity, payload_a.clone(), payload_b.clone(), true);
    let expected_swapped = swapped_writer
        .finish_partitioned(swapped_layout, compress_frame_lz4)
        .unwrap();

    let (reuse_writer, reuse_layout) = two_bucket_writer(identity, payload_a, payload_b, true);
    let partition = reuse_writer.partition(reuse_layout).unwrap();
    let mut reused_buckets = Vec::new();
    for ord in 0..partition.bucket_count() {
        let bucket = partition
            .encode_bucket_after(Some(&held as &Held<'_>), ord, |_| {
                Err(Error::Invalid("encoder must not run on reused bundle"))
            })
            .unwrap();
        reused_buckets.push(bucket);
    }
    let reused = partition
        .finish(reused_buckets, compress_frame_lz4)
        .unwrap();
    assert_eq!(reused, expected_swapped);

    // Verify unstamped publish clears the root's stamp and refuses reuse.
    cache.store_encoded(&reused).unwrap();
    assert!(Previous::open_for_encoder(Cache::new(&dir.0), Tier::Bc, "lz4-flex:v1").is_none());
}

#[test]
fn gc_removes_what_killed_cooks_left_half_written_but_nothing_of_a_cook_at_work() {
    let dir = Scratch::new("gc_staging");
    let cache = Cache::new(&dir.0);
    let identity = Identity::new([3; 32], [4; 32], [5; 32], Tier::Bc);
    let (writer, layout) = two_bucket_writer(identity, vec![1; 64], vec![2; 64], false);
    let store = writer
        .finish_partitioned(layout, compress_frame_lz4)
        .unwrap();
    cache.store_encoded(&store).unwrap();

    let hex = "ab".repeat(32);
    let left = [
        format!("blobs/{hex}.gd2b.99999.0.tmp"),
        format!("roots/{hex}.gd2m.99999.31.tmp"),
        "current.json.99999.0.tmp".to_owned(),
        "encoder.txt.99999.1.tmp".to_owned(),
    ]
    .map(|name| dir.0.join(name));
    // The directory is the user's, who may keep files of their own there.
    let own = ["notes.tmp", "current.json.old.0.tmp"].map(|name| dir.0.join(name));
    for path in left.iter().chain(&own) {
        fs::write(path, b"half").unwrap();
    }

    let lease = cache.write_lease().unwrap();
    assert!(matches!(
        cache.gc(&[]),
        Err(Error::Invalid("cache busy with active store"))
    ));
    assert!(left.iter().all(|path| path.is_file()));
    drop(lease);

    let stats = cache.gc(&[]).unwrap();
    assert_eq!((stats.removed_roots, stats.removed_blobs), (0, 0));
    assert_eq!(stats.freed_bytes, 4 * 4);
    assert!(left.iter().all(|path| !path.exists()));
    assert!(own.iter().all(|path| path.is_file()));
    cache.verify_root(store.root_b3).unwrap();
}

#[test]
fn a_damaged_store_has_nothing_to_reuse_and_the_next_cook_replaces_it() {
    let dir = Scratch::new("damaged_reuse");
    let cache = Cache::new(&dir.0);
    let identity = Identity::new([3; 32], [4; 32], [5; 32], Tier::Bc);
    let (writer, layout) = two_bucket_writer(identity, vec![1; 64], vec![2; 64], false);
    let store = writer
        .finish_partitioned(layout, compress_frame_lz4)
        .unwrap();
    let publish = || {
        let pack = cache.begin_store(&store).unwrap();
        for bundle in &store.bundles {
            cache.store_bundle(&pack, bundle).unwrap();
        }
        cache
            .finish_store_with_encoder(&store, Some("encoder"))
            .unwrap();
    };
    let can_reuse =
        || Previous::open_for_encoder(Cache::new(&dir.0), Tier::Bc, "encoder").is_some();

    publish();
    for path in [
        cache.current_path(),
        cache.manifest_path(store.root_b3),
        cache.encoder_path(),
    ] {
        let whole = fs::read(&path).unwrap();
        for damaged in [&whole[..whole.len() / 2], b"\xff\xfe", b""] {
            assert!(can_reuse());
            fs::write(&path, damaged).unwrap();
            assert!(!can_reuse(), "{} was damaged", path.display());
            publish();
            assert_eq!(fs::read(&path).unwrap(), whole);
        }
    }
    assert!(can_reuse());
    cache.verify_root(store.root_b3).unwrap();
}
