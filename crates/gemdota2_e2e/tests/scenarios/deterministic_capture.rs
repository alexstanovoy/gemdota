//! Concrete deterministic frame-capture scenarios, same-backend bitwise repeat
//! determinism checks, and Native-Vulkan vs Chromium-WebGPU parity verification.
//!
//! No rendered image or hash is blessed as a golden baseline; every scenario checks
//! structural invariants, repeat determinism, and cross-backend parity while optionally
//! exporting review artifacts when `GEMDOTA_CAPTURE_OUT` is set.
use bota_proto::{AbilitySlot, HeroId, Target, Vec2};
use gemdota2_assets::{
    Cache,
    cook::{cook_pack, inspect_replay, options_from_replay},
};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_testkit::{
    Client, Expected, Server,
    capture::{
        CaptureBackend, CapturePerspective, NativeHarness, ParityPolicy, WebHarness,
        assert_repeat_deterministic, cases, compare_captures, luma_rgb, mean_rgb_center,
        save_capture_pair, save_comparison_artifacts,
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
                    .map(|p| p.join("sample.brp"))
                    .filter(|p| p.is_file())
            })
            .unwrap_or_else(|| {
                let dir = env::temp_dir().join(format!(
                    "gemdota2_det_capture_fixture_{}",
                    std::process::id()
                ));
                fs::create_dir_all(&dir).expect("create fixture dir");
                let path = dir.join("sample.brp");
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
            "PARITY {}: pass={} struct_mismatches={} equal={:.4}% max_diff={} mean_abs={:.6} ssim={:.6} dE_mean={:.5} dE_p95={:.5}",
            tc.id,
            cmp.passed,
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
