#![cfg(target_os = "linux")]
use gemdota2_audio::*;
use gemdota2_native::NativeDevice;
use gemdota2_scratch::Scratch;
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

    let scratch = Scratch::new("native_boot");
    let store_dir = scratch.join("pack");
    let cache = Cache::new(&store_dir);
    cache.store_encoded(&encoded).expect("store encoded pack");

    let menu_blob = cache.blob_path(encoded.bundles[1].bundle_b3);
    let saved_menu_bytes = std::fs::read(&menu_blob).expect("read menu blob");

    let make_at = |ns: u64| -> EngineInstant {
        Clock::new(HostTime::measured(Duration::from_nanos(ns)))
            .now()
            .expect("clock")
    };

    // Case A: Missing menu `.gd2b` blob on disk exhausts transient worker retries,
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
            loader.wait_timeout(gemdota2_scratch::hang_guard());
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
            loader.wait_timeout(gemdota2_scratch::hang_guard());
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

    // Case B: Corrupt/tampered menu `.gd2b` blob on disk fails BLAKE3 digest check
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
            loader.wait_timeout(gemdota2_scratch::hang_guard());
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
}

/// Start the host as a player does, where there is no display: a window could not open unnoticed.
fn start_host(arguments: &[&str]) -> (Option<i32>, String) {
    let output = Process::new(env!("CARGO_BIN_EXE_gemdota2_native"))
        .args(arguments)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("start gemdota2_native");
    let stderr = String::from_utf8(output.stderr).expect("messages are UTF-8");
    (output.status.code(), stderr)
}

const HOW_TO_COOK: &str = "Cook one from an installed Dota 2:
    gemdota2_cooker --dota-dir DOTA_DIR --map dota --heroes all --out PACK_DIR
and start with `gemdota2_native --pack PACK_DIR`. Only --probe runs without one.
";

/// Every way to open a window.
const OPENINGS: [&[&str]; 5] = [
    &[],
    &["127.0.0.1:1", "Player"],
    &["--demo"],
    &["--demo", "--hero", "axe"],
    &["--replay", "match.drp"],
];

#[test]
fn native_host_refuses_to_open_a_window_without_a_pack() {
    for opening in OPENINGS {
        let expected = format!(
            "gemdota2_native: --pack DIR is missing: the game cannot draw anything without its assets.\n{HOW_TO_COOK}"
        );
        assert_eq!(start_host(opening), (Some(2), expected), "{opening:?}");
    }
}

#[test]
fn native_host_refuses_a_pack_that_cannot_be_opened_and_tells_what_is_wrong() {
    let scratch = Scratch::new("refused_packs");
    let missing = scratch.join("missing");
    let empty = scratch.join("empty");
    let corrupt = scratch.join("corrupt");
    let no_manifest = scratch.join("no_manifest");
    for dir in [&empty, &corrupt, &no_manifest] {
        std::fs::create_dir_all(dir).expect("create a pack directory");
    }
    std::fs::write(corrupt.join("current.json"), "{not-valid-json").expect("write a bad index");
    let index = gemdota2_assets::CurrentIndex {
        abi: gemdota2_assets::CLIENT_ABI,
        roots: [(gemdota2_assets::Tier::Bc, [7; 32])].into(),
    };
    std::fs::write(no_manifest.join("current.json"), index.to_json()).expect("write an index");
    let manifest_of = |dir: &std::path::Path| {
        let name = format!("{}.gd2m", "07".repeat(32));
        dir.join("roots").join(name)
    };
    let manifest = manifest_of(&no_manifest);
    let damaged = [
        ("blank", Vec::new(), "invalid manifest header"),
        ("cut", b"GD2M".repeat(20), "invalid manifest header"),
        ("foreign", vec![7; 400], "invalid manifest magic"),
    ];
    let damaged = damaged.map(|(name, bytes, reason)| {
        let dir = scratch.join(name);
        std::fs::create_dir_all(dir.join("roots")).expect("create a pack directory");
        std::fs::write(dir.join("current.json"), index.to_json()).expect("write an index");
        std::fs::write(manifest_of(&dir), bytes).expect("write a damaged manifest");
        let path = manifest_of(&dir).display().to_string();
        (dir, format!("its manifest {path} is damaged: {reason}"))
    });
    let absent = [
        (
            &missing,
            "there is no such directory, so it has no current.json".to_owned(),
        ),
        (
            &empty,
            format!(
                "cannot read pack index {}: No such file or directory (os error 2)",
                empty.join("current.json").display()
            ),
        ),
        (
            &corrupt,
            format!(
                "invalid pack index {}: invalid current.json syntax",
                corrupt.join("current.json").display()
            ),
        ),
        (
            &no_manifest,
            format!("its manifest {} is missing", manifest.display()),
        ),
    ];
    let damaged = damaged.iter().map(|(dir, problem)| (dir, problem.clone()));
    for (dir, problem) in absent.into_iter().chain(damaged) {
        let pack = dir.display().to_string();
        let expected =
            format!("gemdota2_native: --pack {pack} cannot be used: {problem}.\n{HOW_TO_COOK}");
        for opening in OPENINGS {
            let arguments = [&["--pack", pack.as_str()], opening].concat();
            assert_eq!(
                start_host(&arguments),
                (Some(2), expected.clone()),
                "{opening:?}"
            );
        }
    }
}

#[test]
fn native_host_probes_a_server_without_a_pack() {
    // Nobody listens there, so it gets as far as the connection.
    let (code, stderr) = start_host(&["--probe", "127.0.0.1:1", "Player"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(!stderr.contains("--pack"), "{stderr}");
    let (code, stderr) = start_host(&["--probe", "127.0.0.1:1", "Player", "--pack", "."]);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.starts_with("gemdota2_native: usage: "), "{stderr}");
}

#[test]
fn native_host_exits_nonzero_on_bad_pack_and_missing_tier() {
    use gemdota2_assets::{
        BootDescriptor, BucketId, BucketRole, BucketSpec, Cache, Compression, Identity, Link,
        MatchDescriptor, PartitionLayout, Screen, ScreenPlan, Tier, Writer,
        pack::bundle::compress_frame_lz4,
    };
    use gemdota2_native::loader::{NativePackLoader, spawn_pack_open};

    let bin = env!("CARGO_BIN_EXE_gemdota2_native");

    // 1. Missing --pack directory MUST exit non-zero with explicit error on stderr.
    let scratch = Scratch::new("bad_packs");
    let missing_dir = scratch.join("missing");
    let out_missing = Process::new(bin)
        .args(["--pack", &missing_dir.display().to_string()])
        .output()
        .expect("spawn gemdota2_native with missing pack");
    assert!(
        !out_missing.status.success(),
        "missing --pack must exit non-zero, got {:?}",
        out_missing.status
    );
    let stderr_missing = String::from_utf8_lossy(&out_missing.stderr);
    assert!(
        stderr_missing.contains("current.json"),
        "missing --pack stderr must identify missing current.json (got {stderr_missing:?})"
    );

    // 2. Corrupt current.json with `--demo --hero axe --pack BAD` MUST exit non-zero (never silently drop --demo!).
    let corrupt_dir = scratch.join("corrupt");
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
        "`--demo --hero axe --pack BAD` must exit non-zero instead of silently dropping demo"
    );
    let stderr_demo = String::from_utf8_lossy(&out_demo.stderr);
    assert!(
        stderr_demo.contains("invalid pack index"),
        "corrupt --pack stderr must report invalid pack index (got {stderr_demo:?})"
    );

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
    let tier_dir = scratch.join("bc_only");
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
        "BC-only store must refuse ASTC-only GPU adapter instead of silently falling back"
    );
    let rx = spawn_pack_open(tier_dir.display().to_string(), astc_only);
    let spawned_res = rx.recv().expect("receive spawn_pack_open outcome");
    assert!(
        spawned_res.is_err(),
        "spawn_pack_open must surface missing-tier error so WindowHost exits non-zero"
    );
}
