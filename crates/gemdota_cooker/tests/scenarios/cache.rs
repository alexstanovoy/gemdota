use gemdota_assets::{
    BucketId, BucketRole, BucketSpec, Cache, Codec, Error as AssetError, PartitionLayout, Previous,
    Screen, ScreenPlan, Tier, texture::Class,
};
use gemdota_cooker::{
    EncodeOptions, Install, Plan,
    codec::{DEFAULT_ZSTD_LEVEL, encoder_stamp},
    install_digest, store_pack_with_encoder,
};
use rayon::ThreadPoolBuilder;
use std::fs;
use std::path::PathBuf;

struct Scratch(PathBuf);
impl Scratch {
    fn new(case: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("cooker-{case}-{}", std::process::id()));
        drop(fs::remove_dir_all(&path));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn full_digest_covers_nested_payloads_and_is_independent_of_install_location() {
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

#[test]
fn partitioned_streamed_and_reused_zstd_cook_is_bit_exact_and_refuses_encoder_mismatch() {
    let dota_dir = super::dota_dir();
    let game_root = dota_dir.parent().expect("game dir");
    let demo_root = game_root.join("dota_addons/hero_demo");
    let install = Install::open(&dota_dir)
        .unwrap()
        .overlay_at(&demo_root, "maps/hero_demo_main.vpk")
        .unwrap()
        .overlay_dir(&demo_root)
        .unwrap();

    let build_plan = || {
        let mut plan = Plan::new(Tier::Bc, 1);
        plan.world("maps/hero_demo_main/world.vwrld_c").unwrap();
        plan.model("models/heroes/axe/axe.vmdl_c", Class::Hero)
            .unwrap();
        plan.particle(
            "particles/units/heroes/hero_axe/axe_beserkers_call_owner.vpcf_c",
            Class::Hero,
        )
        .unwrap();
        plan
    };
    let build_layout =
        |writer: &gemdota_assets::Writer,
         _: std::collections::BTreeMap<gemdota_assets::Id, String>| {
            let mut world_ids = Vec::new();
            let mut other_ids = Vec::new();
            for (id, deps) in writer.entries_graph() {
                if deps.is_none() {
                    continue;
                }
                if matches!(
                    id.kind(),
                    gemdota_assets::Kind::World | gemdota_assets::Kind::WorldChunk
                ) {
                    world_ids.push(id);
                } else {
                    other_ids.push(id);
                }
            }
            Ok(PartitionLayout {
                buckets: vec![
                    BucketSpec {
                        role: BucketRole::MapDemo,
                        name: "world".to_owned(),
                        deps: vec![BucketId(1)],
                        primary: world_ids,
                        extra: Vec::new(),
                    },
                    BucketSpec {
                        role: BucketRole::Hero,
                        name: "assets".to_owned(),
                        deps: Vec::new(),
                        primary: other_ids,
                        extra: Vec::new(),
                    },
                ],
                plans: vec![ScreenPlan {
                    screen: Screen::Boot,
                    buckets: vec![BucketId(0), BucketId(1)],
                }],
                ..PartitionLayout::default()
            })
        };

    // 1. Single-threaded in-memory baseline (Zstd default level 9).
    let one_thread = ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let baseline = one_thread
        .install(|| build_plan().cook_partitioned(&install, [0x42; 32], Codec::Zstd, build_layout))
        .unwrap();
    assert!(baseline.missing.is_empty());

    // 2. Multi-threaded streamed cook directly into a CAS store under a write lease.
    let store_dir = Scratch::new("streamed_zstd");
    let cache = Cache::new(&store_dir.0);
    let stamp = encoder_stamp(Codec::Zstd, DEFAULT_ZSTD_LEVEL);
    let many_threads = ThreadPoolBuilder::new().num_threads(8).build().unwrap();
    let streamed = {
        let _lease = cache.write_lease().unwrap();
        let cooked = many_threads
            .install(|| {
                build_plan().cook_partitioned_with(
                    &install,
                    [0x42; 32],
                    Codec::Zstd,
                    EncodeOptions {
                        zstd_level: None,
                        stream_to: Some(&cache),
                        reuse_from: None,
                    },
                    build_layout,
                )
            })
            .unwrap();
        assert!(
            cooked.store.bundles.iter().all(|b| b.bytes.is_empty()),
            "streamed cook must drop bundle bytes once written"
        );
        assert!(matches!(
            cache.gc(&[]),
            Err(AssetError::Invalid("cache busy with active store"))
        ));
        store_pack_with_encoder(&cache, &cooked.store, Some(&stamp)).unwrap();
        cooked
    };

    assert_eq!(streamed.store.root_b3, baseline.store.root_b3);
    assert_eq!(streamed.store.manifest, baseline.store.manifest);
    assert_eq!(
        streamed.store.total_stored_bytes(),
        baseline.store.total_stored_bytes()
    );
    cache.verify_root(streamed.store.root_b3).unwrap();
    for bundle in &baseline.store.bundles {
        let on_disk = fs::read(cache.blob_path(bundle.bundle_b3)).unwrap();
        assert_eq!(on_disk, bundle.bytes);
    }

    // 3. Incremental cook reusing unchanged bundles with matching encoder stamp.
    let previous = Previous::open_for_encoder(Cache::new(&store_dir.0), Tier::Bc, &stamp)
        .unwrap()
        .expect("matching encoder stamp must enable bundle reuse");
    let reused = {
        let _lease = cache.write_lease().unwrap();
        let cooked = many_threads
            .install(|| {
                build_plan().cook_partitioned_with(
                    &install,
                    [0x42; 32],
                    Codec::Zstd,
                    EncodeOptions {
                        zstd_level: Some(DEFAULT_ZSTD_LEVEL),
                        stream_to: Some(&cache),
                        reuse_from: Some(&previous),
                    },
                    build_layout,
                )
            })
            .unwrap();
        store_pack_with_encoder(&cache, &cooked.store, Some(&stamp)).unwrap();
        cooked
    };
    assert_eq!(reused.store.root_b3, baseline.store.root_b3);
    assert_eq!(reused.store.manifest, baseline.store.manifest);
    cache.verify_root(reused.store.root_b3).unwrap();

    // 4. Different Zstd level or codec must strictly refuse bundle reuse.
    assert!(
        Previous::open_for_encoder(
            Cache::new(&store_dir.0),
            Tier::Bc,
            &encoder_stamp(Codec::Zstd, 5)
        )
        .unwrap()
        .is_none()
    );
    assert!(
        Previous::open_for_encoder(
            Cache::new(&store_dir.0),
            Tier::Bc,
            &encoder_stamp(Codec::Lz4, DEFAULT_ZSTD_LEVEL)
        )
        .unwrap()
        .is_none()
    );
}
