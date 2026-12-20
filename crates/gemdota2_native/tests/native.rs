#![cfg(target_os = "linux")]
use gemdota2_audio::*;
use gemdota2_native::NativeDevice;
use std::{process::Command as Process, sync::Arc};

#[test]
#[ignore = "requires CPAL with Linux ALSA null plugin"]
fn isolated_alsa_null_output_can_reopen_without_reusing_a_generation() {
    let config = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/null.conf");
    // Use a fresh ALSA cache. Never change the desktop audio service or open a
    // physical output, even when this test is selected from a workspace run.
    if std::env::var_os("ALSA_CONFIG_PATH").as_deref() != Some(config.as_os_str()) {
        let status = Process::new(std::env::current_exe().unwrap())
            .env("ALSA_CONFIG_PATH", config)
            .args([
                "--ignored",
                "--exact",
                "isolated_alsa_null_output_can_reopen_without_reusing_a_generation",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    assert_eq!(
        std::fs::read_to_string(config).unwrap(),
        "pcm.!default {\n    type null\n}\n"
    );
    let mut s = DeviceSupervisor::new(
        Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(0)),
        2048,
    )
    .unwrap();
    let mut output = NativeDevice::open(&mut s).unwrap();
    assert_eq!(output.config().channels(), 2);
    assert_eq!(output.config().sample_rate(), SAMPLE_RATE);
    s.produce(&Media::new(0), &[], Sample(512)).unwrap();
    output.play().unwrap();
    let first = output.generation();
    s.detach();
    assert!(output.recover(&mut s).unwrap());
    assert!(output.generation() > first);
    assert!(!output.recover(&mut s).unwrap());
    s.detach();
}

#[test]
fn native_cold_boot_missing_and_corrupt_blobs_surface_boot_error_and_recover_via_backoff() {
    use gemdota2_assets::{
        BLOCKING_RETRY_BASE_NS, BootDescriptor, BucketId, BucketRole, BucketSpec, Cache, Identity,
        Link, MatchDescriptor, PartitionLayout, Screen, ScreenPlan, SourceSound, Tier, Writer,
        pack::bundle::compress_frame_lz4,
    };
    use gemdota2_native::loader::NativePackLoader;
    use gemdota2_present::api::{Clock, HostTime, Instant as EngineInstant, Match, Presenter};
    use std::time::Duration;

    let id = Identity::new([21; 32], [22; 32], [23; 32], Tier::Bc);
    let mut writer = Writer::new(id, 1 << 20).expect("writer");
    let boot_link = Link::boot_descriptor();
    let match_link = Link::match_descriptor();
    let menu_snd = Link::<SourceSound>::from_digest([9; 16]);
    writer
        .insert(boot_link, &BootDescriptor::default())
        .expect("insert boot");
    writer
        .insert(match_link, &MatchDescriptor::default())
        .expect("insert match");
    writer
        .insert(
            menu_snd,
            &SourceSound {
                bytes: vec![0x5A; 256].into(),
            },
        )
        .expect("insert menu");
    let layout = PartitionLayout {
        buckets: vec![
            BucketSpec {
                role: BucketRole::Boot,
                name: "boot".into(),
                deps: Vec::new(),
                primary: vec![boot_link.id(), match_link.id()],
                extra: Vec::new(),
            },
            BucketSpec {
                role: BucketRole::Menu,
                name: "menu".into(),
                deps: vec![BucketId(0)],
                primary: vec![menu_snd.id()],
                extra: Vec::new(),
            },
        ],
        plans: vec![
            ScreenPlan {
                screen: Screen::Boot,
                buckets: vec![BucketId(0)],
            },
            ScreenPlan {
                screen: Screen::Menu,
                buckets: vec![BucketId(0), BucketId(1)],
            },
        ],
        boot_descriptor: Some(boot_link),
        match_descriptor: Some(match_link),
        ..PartitionLayout::default()
    };
    let encoded = writer
        .finish_partitioned(layout, compress_frame_lz4)
        .expect("encode store");

    let store_dir =
        std::env::temp_dir().join(format!("gemdota2-native-boot-e2e-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&store_dir));
    let cache = Cache::new(&store_dir);
    cache.store_encoded(&encoded).expect("store encoded pack");

    let menu_blob = cache.blob_path(encoded.bundles[1].bundle_b3);
    let saved_menu_bytes = std::fs::read(&menu_blob).expect("read menu blob");

    let make_at = |ns: u64| -> EngineInstant {
        Clock::new(HostTime::measured(Duration::from_nanos(ns)))
            .now()
            .expect("clock")
    };

    // Case A (N-P0-1): Missing menu `.gd2b` blob on disk exhausts transient worker retries,
    // surfaces `boot_error` & reaches terminal `is_screen_ready()` (no silent hang!), then
    // recovers cleanly once the blob is restored and host-time backoff expires!
    std::fs::remove_file(&menu_blob).expect("remove menu blob");
    {
        let (mut loader, pack) = NativePackLoader::open(&store_dir).expect("open store");
        let mut presenter = Presenter::new(Match::network(), make_at(0), [1280, 720]);
        let epoch = presenter.mount_pack(make_at(0), pack).expect("mount pack");
        let _ = loader.rebind_epoch(epoch);
        let mut now_ns = 1_000_000_u64;
        let (b, p) = presenter.desired_shard_requests_prioritized();
        loader.sync_wants(now_ns, &b, &p);

        for _ in 0..200 {
            loader.wait_timeout(Duration::from_millis(10));
            for (req, res) in loader.drain() {
                now_ns += 1_000_000;
                match res {
                    Ok(comp) => presenter.on_pack_ready(make_at(now_ns), comp).unwrap(),
                    Err(rejected) => presenter
                        .on_pack_failed(make_at(now_ns), req, rejected)
                        .unwrap(),
                }
            }
            let (b, p) = presenter.desired_shard_requests_prioritized();
            loader.sync_wants(now_ns, &b, &p);
            if presenter.boot_error().is_some() && presenter.is_screen_ready() {
                break;
            }
        }
        assert!(
            presenter.boot_error().is_some(),
            "missing menu blob on disk must surface boot_error instead of hanging"
        );
        assert!(
            presenter.is_screen_ready(),
            "exhausted cold-boot failure must reach terminal screen readiness"
        );

        // Restore blob on disk, advance host time past 1s backoff, and verify automatic recovery.
        std::fs::write(&menu_blob, &saved_menu_bytes).expect("restore menu blob");
        now_ns += BLOCKING_RETRY_BASE_NS + 100_000_000;
        let (b, p) = presenter.desired_shard_requests_prioritized();
        loader.sync_wants(now_ns, &b, &p);

        for _ in 0..200 {
            loader.wait_timeout(Duration::from_millis(10));
            for (req, res) in loader.drain() {
                now_ns += 1_000_000;
                match res {
                    Ok(comp) => presenter.on_pack_ready(make_at(now_ns), comp).unwrap(),
                    Err(rejected) => presenter
                        .on_pack_failed(make_at(now_ns), req, rejected)
                        .unwrap(),
                }
            }
            let (b, p) = presenter.desired_shard_requests_prioritized();
            loader.sync_wants(now_ns, &b, &p);
            if presenter.desired_shard_requests().is_empty() {
                break;
            }
        }
        assert!(
            presenter.desired_shard_requests().is_empty(),
            "restored menu blob must finish loading after host-time backoff"
        );
        assert!(
            presenter.boot_error().is_none(),
            "transient boot_error must clear automatically once missing blob recovers"
        );
    }

    // Case B (N-P0-1): Corrupt/tampered menu `.gd2b` blob on disk fails BLAKE3 digest check
    // permanently (`rejected = true`) and immediately surfaces `boot_error` without hanging.
    let mut corrupt = saved_menu_bytes;
    *corrupt.last_mut().expect("non-empty blob") ^= 0xFF;
    std::fs::write(&menu_blob, &corrupt).expect("write corrupt menu blob");
    {
        let (mut loader, pack) = NativePackLoader::open(&store_dir).expect("open store");
        let mut presenter = Presenter::new(Match::network(), make_at(0), [1280, 720]);
        let epoch = presenter.mount_pack(make_at(0), pack).expect("mount pack");
        let _ = loader.rebind_epoch(epoch);
        let mut now_ns = 1_000_000_u64;
        let (b, p) = presenter.desired_shard_requests_prioritized();
        loader.sync_wants(now_ns, &b, &p);

        for _ in 0..200 {
            loader.wait_timeout(Duration::from_millis(10));
            for (req, res) in loader.drain() {
                now_ns += 1_000_000;
                match res {
                    Ok(comp) => presenter.on_pack_ready(make_at(now_ns), comp).unwrap(),
                    Err(rejected) => presenter
                        .on_pack_failed(make_at(now_ns), req, rejected)
                        .unwrap(),
                }
            }
            let (b, p) = presenter.desired_shard_requests_prioritized();
            loader.sync_wants(now_ns, &b, &p);
            if presenter.boot_error().is_some() && presenter.is_screen_ready() {
                break;
            }
        }
        assert!(
            presenter
                .boot_error()
                .is_some_and(|e| e.contains("rejected")),
            "corrupt menu blob must surface permanent rejected boot_error (got {:?})",
            presenter.boot_error()
        );
        assert!(presenter.is_screen_ready());
        assert!(presenter.desired_shard_requests().is_empty());
    }

    drop(std::fs::remove_dir_all(&store_dir));
}

#[test]
fn r3_3_native_host_exits_nonzero_on_bad_pack_and_missing_tier() {
    use gemdota2_assets::{
        BootDescriptor, BucketId, BucketRole, BucketSpec, Cache, Compression, Identity, Link,
        MatchDescriptor, PartitionLayout, Screen, ScreenPlan, Tier, Writer,
        pack::bundle::compress_frame_lz4,
    };
    use gemdota2_native::loader::{NativePackLoader, spawn_pack_open};

    let bin = env!("CARGO_BIN_EXE_gemdota2_native");

    // 1. Missing --pack directory MUST exit non-zero with explicit error on stderr.
    let missing_dir = std::env::temp_dir().join(format!(
        "gemdota2-native-missing-pack-{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&missing_dir));
    let out_missing = Process::new(bin)
        .args(["--pack", &missing_dir.display().to_string()])
        .output()
        .expect("spawn gemdota2_native with missing pack");
    assert!(
        !out_missing.status.success(),
        "R3-3: missing --pack must exit non-zero, got {:?}",
        out_missing.status
    );
    let stderr_missing = String::from_utf8_lossy(&out_missing.stderr);
    assert!(
        stderr_missing.contains("current.json"),
        "R3-3: missing --pack stderr must identify missing current.json (got {stderr_missing:?})"
    );

    // 2. Corrupt current.json with `--demo --hero axe --pack BAD` MUST exit non-zero (never silently drop --demo!).
    let corrupt_dir = std::env::temp_dir().join(format!(
        "gemdota2-native-corrupt-pack-{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&corrupt_dir));
    std::fs::create_dir_all(&corrupt_dir).expect("create corrupt dir");
    std::fs::write(corrupt_dir.join("current.json"), "{not-valid-json").expect("write corrupt");
    let out_demo = Process::new(bin)
        .args([
            "--demo",
            "--hero",
            "axe",
            "--pack",
            &corrupt_dir.display().to_string(),
        ])
        .output()
        .expect("spawn gemdota2_native --demo --hero axe with corrupt pack");
    assert!(
        !out_demo.status.success(),
        "R3-3: `--demo --hero axe --pack BAD` must exit non-zero instead of silently dropping demo"
    );
    let stderr_demo = String::from_utf8_lossy(&out_demo.stderr);
    assert!(
        stderr_demo.contains("invalid pack index"),
        "R3-3: corrupt --pack stderr must report invalid pack index (got {stderr_demo:?})"
    );
    drop(std::fs::remove_dir_all(&corrupt_dir));

    // 3. BC-only store opened for an ASTC-only GPU adapter MUST fail loudly (zero silent BC fallback).
    let id = Identity::new([31; 32], [32; 32], [33; 32], Tier::Bc);
    let mut writer = Writer::new(id, 1 << 20).expect("writer");
    let boot = Link::boot_descriptor();
    let md = Link::match_descriptor();
    writer.insert(boot, &BootDescriptor::default()).unwrap();
    writer.insert(md, &MatchDescriptor::default()).unwrap();
    let encoded = writer
        .finish_partitioned(
            PartitionLayout {
                buckets: vec![BucketSpec {
                    role: BucketRole::Boot,
                    name: "boot".into(),
                    deps: Vec::new(),
                    primary: vec![boot.id(), md.id()],
                    extra: Vec::new(),
                }],
                plans: vec![ScreenPlan {
                    screen: Screen::Boot,
                    buckets: vec![BucketId(0)],
                }],
                boot_descriptor: Some(boot),
                match_descriptor: Some(md),
                ..PartitionLayout::default()
            },
            compress_frame_lz4,
        )
        .expect("encode bc-only pack");
    let tier_dir = std::env::temp_dir().join(format!(
        "gemdota2-native-bc-only-pack-{}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&tier_dir));
    Cache::new(&tier_dir)
        .store_encoded(&encoded)
        .expect("store bc-only pack");

    let astc_only = Compression {
        bc: false,
        astc: true,
        etc2: false,
    };
    assert!(
        NativePackLoader::open_for_compression(&tier_dir, astc_only).is_err(),
        "R3-3/P2-7: BC-only store must refuse ASTC-only GPU adapter instead of silently falling back"
    );
    let rx = spawn_pack_open(tier_dir.display().to_string(), astc_only);
    let spawned_res = rx.recv().expect("receive spawn_pack_open outcome");
    assert!(
        spawned_res.is_err(),
        "R3-3: spawn_pack_open must surface missing-tier error so WindowHost exits non-zero"
    );
    drop(std::fs::remove_dir_all(&tier_dir));
}
