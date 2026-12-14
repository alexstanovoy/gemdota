//! Concrete deterministic frame-capture scenarios, same-backend bitwise repeat
//! determinism checks, and Native-Vulkan vs Chromium-WebGPU parity verification.
//!
//! No rendered image or hash is blessed as a golden baseline; every scenario checks
//! structural invariants, repeat determinism, and cross-backend parity while optionally
//! exporting review artifacts when `GEMDOTA_CAPTURE_OUT` is set.
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, Target, Vec2};
use gemdota2_assets::{
    Cache,
    cook::{cook_pack, inspect_replay, options_from_replay},
};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_testkit::{
    Client, Expected, Server,
    capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, FrameSpec,
        NativeHarness, ParityPolicy, WebHarness, assert_repeat_deterministic, cases,
        compare_captures, luma_rgb, mean_rgb_center, save_capture_pair, save_comparison_artifacts,
    },
    expect,
};
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::OnceLock,
};

struct CaptureFixture {
    replay_path: PathBuf,
    pack_dir: PathBuf,
}

static FIXTURE: OnceLock<CaptureFixture> = OnceLock::new();

fn capture_out_dir() -> Option<PathBuf> {
    env::var_os("GEMDOTA_CAPTURE_OUT").map(PathBuf::from)
}

fn fixture(native: &NativeHarness) -> &'static CaptureFixture {
    FIXTURE.get_or_init(|| {
        let workspace_parent = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .map(Path::to_path_buf);

        let replay_path = env::var_os("GEMDOTA_CAPTURE_REPLAY")
            .map(PathBuf::from)
            .or_else(|| {
                workspace_parent
                    .as_ref()
                    .map(|p| p.join("sample.drp"))
                    .filter(|p| p.is_file())
            })
            .unwrap_or_else(|| {
                let dir = env::temp_dir().join(format!(
                    "gemdota2_det_capture_fixture_{}",
                    std::process::id()
                ));
                fs::create_dir_all(&dir).expect("create fixture dir");
                let path = dir.join("sample.drp");
                record_mid_solo_replay(&path);
                path
            });

        let pack_dir = env::var_os("GEMDOTA_CAPTURE_PACK")
            .map(PathBuf::from)
            .or_else(|| {
                workspace_parent
                    .as_ref()
                    .map(|p| p.join("sample-pack"))
                    .filter(|p| has_dual_pack(p))
            })
            .unwrap_or_else(|| {
                let dir = env::temp_dir()
                    .join(format!("gemdota2_det_capture_pack_{}", std::process::id()));
                cook_dual_pack(&replay_path, &dir, native.asset_tier());
                dir
            });

        CaptureFixture {
            replay_path,
            pack_dir,
        }
    })
}

fn has_dual_pack(dir: &Path) -> bool {
    dir.join("pack.desc").is_file()
        && dir.join("pack.manifest").is_file()
        && dir.join("pack.bin").is_file()
        && Cache::new(dir).open_descriptor().is_ok()
}

fn cook_dual_pack(replay_path: &Path, out_dir: &Path, tier: gemdota2_assets::Tier) {
    let dota_dir = PathBuf::from(env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let summary = inspect_replay(replay_path).expect("inspect capture replay");
    let mut options = options_from_replay(dota_dir, &summary);
    options.tier = tier;
    options.skip_mips = 0;
    options.include_all_units = false;
    let report = cook_pack(&options).expect("cook dual capture pack");

    let cache = Cache::new(out_dir);
    cache
        .store(report.cooked.identity, &report.cooked.bytes)
        .expect("store native cache");
    cache
        .store_descriptor(&report.descriptor)
        .expect("store pack descriptor");

    let bin_file = File::create(out_dir.join("pack.bin")).expect("create pack.bin");
    let manifest = report
        .cooked
        .bytes
        .write_web(report.cooked.identity, bin_file)
        .expect("write web pack.bin");
    let mut mf = File::create(out_dir.join("pack.manifest")).expect("create pack.manifest");
    mf.write_all(&manifest.encode())
        .expect("write pack.manifest");
}

fn record_mid_solo_replay(path: &Path) {
    super::remove_if_exists(path);
    let server = Server::solo_recording(path.to_path_buf());
    let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);

    let r_stamp = radiant.frame().presented();
    radiant.act(Input::Play(r_stamp, Action::Learn(AbilitySlot(0))));
    let d_stamp = dire.frame().presented();
    dire.act(Input::Play(d_stamp, Action::Learn(AbilitySlot(0))));
    Client::step(&mut radiant, &mut dire);

    let mid = cases::MID_CENTER;
    let r_stamp = radiant.frame().presented();
    radiant.act(Input::Play(
        r_stamp,
        Action::Move(Vec2::from_ints(mid - 600, mid - 600)),
    ));
    let d_stamp = dire.frame().presented();
    dire.act(Input::Play(
        d_stamp,
        Action::Move(Vec2::from_ints(mid + 600, mid + 600)),
    ));

    for step in 0..1350_u32 {
        if step == 900 {
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Attack(Target::Pos(Vec2::from_ints(mid + 200, mid + 200))),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Attack(Target::Pos(Vec2::from_ints(mid - 200, mid - 200))),
            ));
        } else if step == 1040 {
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Cast(
                    AbilitySlot(0),
                    Target::Pos(Vec2::from_ints(mid - 300, mid - 300)),
                ),
            ));
        } else if step == 1080 {
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Cast(AbilitySlot(0), Target::None)));
        }
        Client::step(&mut radiant, &mut dire);
    }

    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
}

#[test]
fn hero_mid_day_spectator() {
    let native = NativeHarness::new().expect("native Vulkan harness");
    let fx = fixture(&native);
    let tc = cases::find_case("hero_mid_day_spectator").expect("registered case");
    let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let capture = assert_repeat_deterministic(&native, &spec)
        .expect("hero_mid_day_spectator must be bitwise repeat-deterministic");
    let errs = tc.verify(&capture);
    expect(
        errs,
        Expected::contract(
            "hero_mid_day_spectator satisfies lighting, world/shadow draws, Aghs aspect, HP/MP gradients, portrait, and minimap contracts",
            Vec::new(),
        ),
    );
    if let Some(out) = capture_out_dir() {
        save_capture_pair(&out.join("single"), tc.id, &capture).expect("save capture pair");
    }
}

fn record_four_quadrant_replay(path: &Path) {
    super::remove_if_exists(path);
    let server = Server::solo_cheats_recording(path.to_path_buf());
    let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);

    // Step 1: place Radiant in NW and Dire in SE.
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(
        rs,
        Action::Setup(Cheat::Teleport {
            at: Vec2::from_ints(3200, 15200),
        }),
    ));
    let ds = dire.frame().presented();
    dire.act(Input::Play(
        ds,
        Action::Setup(Cheat::Teleport {
            at: Vec2::from_ints(15200, 3200),
        }),
    ));
    for _ in 0..12 {
        Client::step(&mut radiant, &mut dire);
    }

    // Step 2: place Radiant in SW and Dire in NE.
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(
        rs,
        Action::Setup(Cheat::Teleport {
            at: Vec2::from_ints(3200, 3200),
        }),
    ));
    let ds = dire.frame().presented();
    dire.act(Input::Play(
        ds,
        Action::Setup(Cheat::Teleport {
            at: Vec2::from_ints(15200, 15200),
        }),
    ));
    for _ in 0..12 {
        Client::step(&mut radiant, &mut dire);
    }

    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
}

#[test]
fn minimap_hero_icons_accurate_in_all_four_quadrants() {
    let native = NativeHarness::new().expect("native Vulkan harness");
    let fx = fixture(&native);

    // 1. Registered FrameSpec capture case (`hud_minimap_hero_positions`, also verified Native vs Web).
    let tc = cases::find_case("hud_minimap_hero_positions").expect("registered minimap case");
    let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let cap = assert_repeat_deterministic(&native, &spec)
        .expect("hud_minimap_hero_positions must be bitwise repeat-deterministic");
    expect(
        tc.verify(&cap),
        Expected::contract(
            "hud_minimap_hero_positions renders accurate SW/NE minimap icons under cooked MapFrame",
            Vec::new(),
        ),
    );
    if let Some(out) = capture_out_dir() {
        save_capture_pair(&out.join("single"), tc.id, &cap).expect("save capture pair");
    }

    // 2. Full 4-quadrant (NW, SE, SW, NE) GPU capture check over cooked Pack v8.
    let replay_path = env::temp_dir().join(format!(
        "gemdota2_minimap_quadrants_{}.drp",
        std::process::id()
    ));
    record_four_quadrant_replay(&replay_path);
    let make_spec = |id: &str, tick: u32| FrameSpec {
        id: id.to_owned(),
        replay_path: Some(replay_path.clone()),
        replay_bytes: None,
        pack_dir: fx.pack_dir.clone(),
        tick,
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport: cases::DEFAULT_VIEWPORT,
        camera: CameraTarget::FocusPoint([cases::MID_CENTER, cases::MID_CENTER]),
        zoom_steps: 0,
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    };

    let nw_se = assert_repeat_deterministic(&native, &make_spec("minimap_nw_se", 8))
        .expect("NW/SE minimap capture repeat-deterministic");
    let sw_ne = assert_repeat_deterministic(&native, &make_spec("minimap_sw_ne", 20))
        .expect("SW/NE minimap capture repeat-deterministic");
    super::remove_if_exists(&replay_path);

    let mut errs = cases::verify_minimap_hero_projection(&nw_se);
    errs.extend(cases::verify_minimap_hero_projection(&sw_ne));

    let markers = |c: &gemdota2_testkit::capture::FrameCapture| -> Vec<[f32; 2]> {
        c.ui.panels
            .iter()
            .find(|p| p.id == "minimap" && p.visible)
            .map(|p| {
                p.minimap_markers_norm_q16
                    .iter()
                    .map(|&[x, y]| [x as f32 / 65536.0, y as f32 / 65536.0])
                    .collect()
            })
            .unwrap_or_default()
    };
    let nw_se_m = markers(&nw_se);
    let sw_ne_m = markers(&sw_ne);
    let has_nw = nw_se_m.iter().any(|&[x, y]| x < 0.35 && y < 0.35);
    let has_se = nw_se_m.iter().any(|&[x, y]| x > 0.65 && y > 0.65);
    let has_sw = sw_ne_m.iter().any(|&[x, y]| x < 0.35 && y > 0.65);
    let has_ne = sw_ne_m.iter().any(|&[x, y]| x > 0.65 && y < 0.35);
    expect(
        (errs, has_nw, has_se, has_sw, has_ne),
        Expected::contract(
            "heroes in NW, SE, SW, and NE project into all four minimap quadrants with zero half-map shift",
            (Vec::new(), true, true, true, true),
        ),
    );
}

#[test]
fn map_mid_day_radiant_fow() {
    let native = NativeHarness::new().expect("native Vulkan harness");
    let fx = fixture(&native);
    let rad_tc = cases::find_case("map_mid_day_radiant_fow").expect("registered case");
    let spec_tc = cases::find_case("hero_mid_day_spectator").expect("registered case");

    let rad_spec = rad_tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let rad_cap = assert_repeat_deterministic(&native, &rad_spec)
        .expect("map_mid_day_radiant_fow must be bitwise repeat-deterministic");
    let spec_cap = native
        .capture(&spec_tc.build_spec(&fx.replay_path, &fx.pack_dir))
        .expect("spectator baseline");

    let mut errs = rad_tc.verify(&rad_cap);
    errs.extend(cases::verify_radiant_fow_isolation(&spec_cap, &rad_cap));
    expect(
        errs,
        Expected::contract(
            "map_mid_day_radiant_fow isolates hidden enemy units and renders zoomed-out terrain/trees/water",
            Vec::new(),
        ),
    );

    // Probe Dire high ground under Radiant vs Spectator and Dire perspectives.
    let dire_spot = [13200, 12800];
    let dire_as_rad = native
        .capture(&cases::fow_probe_spec(
            "fow_dire_spot_radiant",
            &fx.replay_path,
            &fx.pack_dir,
            CapturePerspective::Radiant,
            dire_spot,
        ))
        .expect("Radiant view of Dire base");
    let dire_as_spec = native
        .capture(&cases::fow_probe_spec(
            "fow_dire_spot_spectator",
            &fx.replay_path,
            &fx.pack_dir,
            CapturePerspective::Spectator,
            dire_spot,
        ))
        .expect("Spectator view of Dire base");
    let dire_as_dire = native
        .capture(&cases::fow_probe_spec(
            "fow_dire_spot_dire",
            &fx.replay_path,
            &fx.pack_dir,
            CapturePerspective::Dire,
            dire_spot,
        ))
        .expect("Dire view of Dire base");

    let fogged_luma = luma_rgb(mean_rgb_center(&dire_as_rad));
    let spec_luma = luma_rgb(mean_rgb_center(&dire_as_spec));
    let lit_luma = luma_rgb(mean_rgb_center(&dire_as_dire));
    expect(
        (lit_luma > fogged_luma + 8.0, spec_luma > fogged_luma + 8.0),
        Expected::contract(
            "Dire high ground is strictly darkened under Radiant FoW compared to Dire and Spectator views",
            (true, true),
        ),
    );
    if let Some(out) = capture_out_dir() {
        save_capture_pair(&out.join("single"), rad_tc.id, &rad_cap).expect("save capture pair");
    }
}

#[test]
fn map_mid_night_spectator() {
    let native = NativeHarness::new().expect("native Vulkan harness");
    let fx = fixture(&native);
    let night_tc = cases::find_case("map_mid_night_spectator").expect("registered case");
    let night_spec = night_tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let night_cap = assert_repeat_deterministic(&native, &night_spec)
        .expect("map_mid_night_spectator must be bitwise repeat-deterministic");

    let mut day_spec = night_spec.clone();
    day_spec.id = "map_mid_day_spectator_ref".to_owned();
    day_spec.tick = 1080;
    let day_cap = native.capture(&day_spec).expect("day mid river baseline");

    let mut errs = night_tc.verify(&night_cap);
    errs.extend(cases::verify_day_vs_night(&day_cap, &night_cap));
    expect(
        errs,
        Expected::contract(
            "Night Environment and rendered luminance differ distinctly from Day at identical camera pose",
            Vec::new(),
        ),
    );
    if let Some(out) = capture_out_dir() {
        save_capture_pair(&out.join("single"), night_tc.id, &night_cap).expect("save capture pair");
    }
}

#[test]
fn hud_hover_tooltips_and_camera_stability() {
    let native = NativeHarness::new().expect("native Vulkan harness");
    let fx = fixture(&native);
    let base_tc = cases::find_case("hero_mid_day_spectator").expect("baseline case");
    let baseline = native
        .capture(&base_tc.build_spec(&fx.replay_path, &fx.pack_dir))
        .expect("baseline hero capture");

    for id in [
        "hud_hover_ability_tooltip",
        "hud_hover_gold_tooltip",
        "hud_hover_glyph_tooltip",
        "hud_hover_item_tooltip",
    ] {
        let tc = cases::find_case(id).expect("tooltip testcase registered");
        let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
        let cap = assert_repeat_deterministic(&native, &spec)
            .expect("HUD hover tooltip capture must be bitwise repeat-deterministic");
        let mut errs = tc.verify(&cap);
        errs.extend(cases::verify_camera_no_drift(&baseline, &cap));
        expect(
            errs,
            Expected::contract(
                "HUD hover renders stock Panorama tooltip with localized text inside viewport and zero camera drift",
                Vec::new(),
            ),
        );
        if let Some(out) = capture_out_dir() {
            save_capture_pair(&out.join("single"), tc.id, &cap).expect("save capture pair");
        }
    }
}

#[test]
fn native_vs_web_deterministic_parity() {
    let native = NativeHarness::new().expect("native Vulkan harness");
    let web = WebHarness::discover().expect("Chromium WebGPU harness");
    let fx = fixture(&native);

    let all = cases::all_cases();
    let specs: Vec<_> = all
        .iter()
        .map(|tc| tc.build_spec(&fx.replay_path, &fx.pack_dir))
        .collect();

    let native_caps = native
        .capture_batch(&specs)
        .expect("native Vulkan batch capture");
    let web_caps = web
        .capture_batch(&specs)
        .expect("Chromium WebGPU batch capture");

    // Verify WebGPU same-backend bitwise repeat determinism on the primary showcase frame.
    let _web_repeat = assert_repeat_deterministic(&web, &specs[0])
        .expect("Chromium WebGPU must be bitwise repeat-deterministic");

    let policy = ParityPolicy::native_vs_web();
    let out_dir = capture_out_dir();
    let mut all_failures = Vec::new();

    for ((tc, nat), wb) in all.iter().zip(&native_caps).zip(&web_caps) {
        let cmp = compare_captures(nat, wb, &policy);
        eprintln!(
            "PARITY {}: pass={} digest_eq={} digest={} struct_mismatches={} equal={:.4}% max_diff={} mean_abs={:.6} ssim={:.6} dE_mean={:.5} dE_p95={:.5}",
            tc.id,
            cmp.passed,
            nat.frame_digest_blake3 == wb.frame_digest_blake3,
            &nat.frame_digest_blake3[..12.min(nat.frame_digest_blake3.len())],
            cmp.structural_mismatches.len(),
            cmp.pixels.equal_ratio * 100.0,
            cmp.pixels.max_channel_diff,
            cmp.pixels.mean_abs_diff,
            cmp.pixels.ssim,
            cmp.pixels.delta_e2000_mean,
            cmp.pixels.delta_e2000_p95,
        );
        if let Some(dir) = &out_dir {
            save_comparison_artifacts(dir, tc.id, nat, wb, &cmp)
                .expect("write parity review artifacts");
        }
        if !cmp.passed {
            for m in &cmp.structural_mismatches {
                all_failures.push(format!(
                    "{} structural mismatch {}: native={} web={}",
                    tc.id, m.path, m.left, m.right
                ));
            }
            for f in &cmp.failures {
                all_failures.push(format!("{} failed: {f}", tc.id));
            }
        }
    }

    expect(
        all_failures,
        Expected::contract(
            "Native Vulkan and Chromium WebGPU produce exact structural equality and tight pixel parity under deterministic-render",
            Vec::new(),
        ),
    );
}

#[test]
fn live_and_recorded_execute_capture_produce_identical_frames() {
    use dotaoss_proto::{Role, SlotId};
    use gemdota2_engine::api::{Clock, Duration};
    use gemdota2_feed::Match;
    use gemdota2_present::{Presenter, capture::CaptureSpec};
    use gemdota2_testkit::{Manual, capture::native::mount_pack_any};

    let native = NativeHarness::new().expect("native Vulkan harness");
    let fx = fixture(&native);
    let replay_path = env::temp_dir().join(format!(
        "gemdota2_live_vs_rec_capture_{}.drp",
        std::process::id()
    ));
    super::remove_if_exists(&replay_path);

    let trace = {
        let server = Server::solo_with_spectators_recording(replay_path.clone());
        let mut radiant = server.connect("left");
        radiant.until("first player seated", |app| {
            app.lobby().slot == Some(SlotId(0))
        });
        let mut spectator = server.connect_spectator("observer");
        spectator.record_network();
        spectator.until("spectator enters lobby", |app| app.phase() == Phase::Lobby);
        let mut dire = server.connect("right");
        for (client, pick) in [(&mut radiant, HeroId::AXE), (&mut dire, HeroId::PUDGE)] {
            client.until("selection", |app| app.phase() == Phase::Selecting);
            client.act(Input::LockIn(pick));
        }
        for client in [&mut radiant, &mut dire, &mut spectator] {
            client.until("opening record", |app| app.phase() == Phase::Playing);
        }

        let r_stamp = radiant.frame().presented();
        radiant.act(Input::Play(r_stamp, Action::Learn(AbilitySlot(0))));
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(d_stamp, Action::Learn(AbilitySlot(0))));
        for _ in 0..16 {
            Client::step(&mut radiant, &mut dire);
            let target = radiant.app().latest_tick().expect("radiant tick");
            spectator.until("spectator caught up", |app| {
                app.latest_tick().is_some_and(|t| t >= target)
            });
        }
        let trace = spectator.take_network();
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        trace
    };

    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");
    let viewport = [640, 360];
    let mut live_presenter = Presenter::new(Match::network(), base, viewport);
    live_presenter
        .input(
            base,
            Input::Connect {
                name: "observer".into(),
                role: Role::Spectator,
            },
        )
        .expect("connect live presenter spectator");
    mount_pack_any(live_presenter.client_mut(), base, &fx.pack_dir)
        .expect("mount pack on live presenter");
    let mut last_at = base;
    for (at, bytes) in trace.deliveries(|_| Duration::from_nanos(0)) {
        live_presenter
            .on_server_frame(at, bytes)
            .expect("feed live wire frame");
        last_at = at;
    }
    // Find an exact mid-match tick boundary (fraction == 0, with next = Some(T + 1)
    // present in BOTH live and recorded timelines).
    let (live_capture_at, target_tick) =
        super::wave_a4::find_exact_tick_boundary(live_presenter.client(), last_at)
            .expect("live presenter reaches an exact tick boundary");

    let spec = CaptureSpec {
        id: "live_vs_recorded_unified_capture".to_owned(),
        tick: target_tick,
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport,
        camera: CameraTarget::FocusPoint([cases::MID_CENTER, cases::MID_CENTER]),
        zoom_steps: 0,
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    };

    let live_cap = native
        .capture_presenter(&mut live_presenter, live_capture_at, &spec)
        .expect("execute_capture on live dotaoss_server Presenter");

    let replay_bytes = fs::read(&replay_path).expect("read recorded drp");
    super::remove_if_exists(&replay_path);
    // Execute the recorded path at the EXACT SAME host capture timestamp `live_capture_at`
    // so Live and Recorded share identical HUD `UiTime` (future-proof for B1 looping animations).
    let rec_session = Match::recording(replay_bytes, base, spec.perspective.to_engine())
        .expect("open recorded Match");
    let mut rec_presenter = Presenter::new(rec_session, base, viewport);
    mount_pack_any(rec_presenter.client_mut(), base, &fx.pack_dir)
        .expect("mount pack on recorded presenter");
    let rec_cap = native
        .capture_presenter(&mut rec_presenter, live_capture_at, &spec)
        .expect("execute_capture on recorded .drp Presenter");

    let cmp = compare_captures(&live_cap, &rec_cap, &ParityPolicy::bitwise_identical());
    expect(
        (
            live_cap.frame_digest_blake3.len(),
            live_cap.meta.capture_at_ns == rec_cap.meta.capture_at_ns,
            live_cap.frame_digest_blake3 == rec_cap.frame_digest_blake3,
            cmp.passed,
            cmp.failures,
        ),
        Expected::contract(
            "execute_capture on live dotaoss_server and its .drp recording produce bit-exact FrameDigest, host capture timestamp, structure, and pixels through one unified pipeline",
            (64, true, true, true, Vec::new()),
        ),
    );
}
