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
