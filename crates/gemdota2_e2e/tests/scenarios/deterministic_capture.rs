//! Concrete deterministic frame-capture scenarios, same-backend bitwise repeat
//! determinism checks, and Native-Vulkan vs Chromium-WebGPU parity verification.
//!
//! No rendered image or hash is blessed as a golden baseline; every scenario checks
//! structural invariants, repeat determinism, and cross-backend parity while optionally
//! exporting review artifacts when `GEMDOTA_CAPTURE_OUT` is set.
use dotaoss_proto::{AbilitySlot, Audience, Cheat, HeroId, ItemId, Target, Team, UnitKind, Vec2};
use gemdota2_cooker::{inspect_replay, options_from_replay};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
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
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub(super) struct CaptureFixture {
    pub(super) replay_path: PathBuf,
    pub(super) pack_dir: PathBuf,
}

static FIXTURE: OnceLock<CaptureFixture> = OnceLock::new();
static NATIVE: OnceLock<NativeHarness> = OnceLock::new();

pub(super) fn native_harness() -> &'static NativeHarness {
    NATIVE.get_or_init(|| NativeHarness::new().expect("native Vulkan harness"))
}

pub(super) fn capture_out_dir() -> Option<PathBuf> {
    env::var_os("GEMDOTA_CAPTURE_OUT").map(PathBuf::from)
}

pub(super) fn five_v_five_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK_5V5: OnceLock<PathBuf> = OnceLock::new();
    PACK_5V5.get_or_init(|| {
        let (bytes, _, _) = cases::five_v_five_replay();
        let scratch = Scratch::new("5v5_inspect");
        let tmp = scratch.join("match.drp");
        fs::write(&tmp, bytes).expect("write temp 5v5 replay for inspect");
        let summary = inspect_replay(&tmp).expect("inspect 5v5 replay");
        let dota_dir = gemdota2_testkit::resolve_dota_dir();
        let mut options = options_from_replay(dota_dir, &summary);
        options.tier = native.asset_tier();
        options.skip_mips = 0;
        options.include_all_units = false;
        super::pack_cache::ensure_dual_pack(&options)
    })
}

pub(super) fn playable_showcase_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK_PLAYABLE: OnceLock<PathBuf> = OnceLock::new();
    PACK_PLAYABLE.get_or_init(|| {
        let rec = cases::playable_combat_replay();
        let scratch = Scratch::new("playable_inspect");
        let tmp = scratch.join("match.drp");
        fs::write(&tmp, &rec.bytes).expect("write temp playable replay for inspect");
        let summary = inspect_replay(&tmp).expect("inspect playable replay");
        let dota_dir = gemdota2_testkit::resolve_dota_dir();
        let mut options = options_from_replay(dota_dir, &summary);
        options.tier = native.asset_tier();
        options.skip_mips = 0;
        options.include_all_units = false;
        options.include_demo_map = true;
        super::pack_cache::ensure_dual_pack(&options)
    })
}

pub(super) fn sniper_sight_cone_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK_SNIPER: OnceLock<PathBuf> = OnceLock::new();
    PACK_SNIPER.get_or_init(|| {
        let rec = cases::sniper_sight_cone_replay();
        let scratch = Scratch::new("sniper_cone_inspect");
        let tmp = scratch.join("match.drp");
        fs::write(&tmp, &rec.bytes).expect("write temp sniper cone replay for inspect");
        let summary = inspect_replay(&tmp).expect("inspect sniper cone replay");
        let dota_dir = gemdota2_testkit::resolve_dota_dir();
        let mut options = options_from_replay(dota_dir, &summary);
        options.tier = native.asset_tier();
        options.skip_mips = 0;
        options.include_all_units = false;
        super::pack_cache::ensure_dual_pack(&options)
    })
}

pub(super) fn fixture(native: &NativeHarness) -> &'static CaptureFixture {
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
                    .filter(|p| p.is_file() && inspect_replay(p).is_ok())
            })
            .unwrap_or_else(|| {
                // It is read until the process ends and has to be gone then. A file without a name
                // is, and can be opened by the descriptor that keeps it.
                static RECORDED: OnceLock<File> = OnceLock::new();
                let recorded = RECORDED.get_or_init(|| {
                    let scratch = Scratch::new("capture_fixture");
                    let path = scratch.join("sample.drp");
                    record_mid_solo_replay(&path);
                    File::open(path).expect("open the recording")
                });
                PathBuf::from(format!("/proc/self/fd/{}", recorded.as_raw_fd()))
            });

        let pack_dir = env::var_os("GEMDOTA_CAPTURE_PACK")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let dota_dir =
                    PathBuf::from(env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
                let summary = inspect_replay(&replay_path).expect("inspect capture replay");
                let mut options = options_from_replay(dota_dir, &summary);
                options.tier = native.asset_tier();
                options.skip_mips = 0;
                options.include_all_units = false;
                super::pack_cache::ensure_dual_pack(&options)
            });

        CaptureFixture {
            replay_path,
            pack_dir,
        }
    })
}

fn record_mid_solo_replay(path: &Path) {
    super::remove_if_exists(path);
    let server = Server::solo_cheats_recording(path.to_path_buf());
    let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);

    let r_stamp = radiant.frame().presented();
    radiant.act(Input::Play(r_stamp, Action::Learn(AbilitySlot::of::<0>())));
    let d_stamp = dire.frame().presented();
    dire.act(Input::Play(d_stamp, Action::Learn(AbilitySlot::of::<0>())));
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
                    AbilitySlot::of::<0>(),
                    Target::Pos(Vec2::from_ints(mid - 300, mid - 300)),
                ),
            ));
        } else if step == 1080 {
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Cast(AbilitySlot::of::<0>(), Target::None),
            ));
        } else if step == 1210 {
            // Post-1200 keyframe HUD event window (zero effect on ticks 60/300/1080):
            // real chat + Level 10 Axe + items + genuine combat kill for Kill Feed & Scoreboard captures.
            radiant.act(Input::Chat {
                audience: Audience::All,
                text: "gg mid".into(),
            });
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::Levels { count: 9 })));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::Gold {
                    amount: dotaoss_proto::CheatGold::of::<2500>(),
                }),
            ));
            if let Some(blink) = ItemId::from_key("item_blink") {
                let rs = radiant.frame().presented();
                radiant.act(Input::Play(rs, Action::Setup(Cheat::Item { item: blink })));
            }
            if let Some(rapier) = ItemId::from_key("item_rapier") {
                for _ in 0..2 {
                    let rs = radiant.frame().presented();
                    radiant.act(Input::Play(rs, Action::Setup(Cheat::Item { item: rapier })));
                }
            }
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::Teleport {
                    at: Vec2::from_ints(mid, mid),
                }),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Setup(Cheat::Teleport {
                    at: Vec2::from_ints(mid - 70, mid - 70),
                }),
            ));
        } else if step == 1212
            && let Some(pudge_id) = radiant
                .frame()
                .snapshot()
                .units
                .iter()
                .find(|u| u.team == Team::Dire && u.kind == UnitKind::Hero)
                .map(|u| u.id)
        {
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Attack(Target::Unit(pudge_id))));
        }
        Client::step(&mut radiant, &mut dire);
    }

    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
}

#[test]
fn hero_mid_day_spectator() {
    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();
    let tc = cases::find_case("hero_mid_day_spectator").expect("registered case");
    let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let capture = assert_repeat_deterministic(native, &spec)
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
    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();

    // 1. Registered FrameSpec capture case (`hud_minimap_hero_positions`, also verified Native vs Web).
    let tc = cases::find_case("hud_minimap_hero_positions").expect("registered minimap case");
    let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let cap = assert_repeat_deterministic(native, &spec)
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
    let scratch = Scratch::new("minimap_quadrants");
    let replay_path = scratch.join("match.drp");
    record_four_quadrant_replay(&replay_path);
    let make_spec = |id: &str, tick: u32| FrameSpec {
        id: id.to_owned(),
        scene: gemdota2_testkit::capture::CaptureScene::Match,
        replay_path: Some(replay_path.clone()),
        replay_bytes: None,
        pack_dir: fx.pack_dir.clone(),
        tick,
        play_from_tick: None,
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport: cases::DEFAULT_VIEWPORT,
        camera: CameraTarget::FocusPoint([cases::MID_CENTER, cases::MID_CENTER]),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    };

    let nw_se = assert_repeat_deterministic(native, &make_spec("minimap_nw_se", 8))
        .expect("NW/SE minimap capture repeat-deterministic");
    let sw_ne = assert_repeat_deterministic(native, &make_spec("minimap_sw_ne", 20))
        .expect("SW/NE minimap capture repeat-deterministic");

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
    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();
    let rad_tc = cases::find_case("map_mid_day_radiant_fow").expect("registered case");
    let spec_tc = cases::find_case("hero_mid_day_spectator").expect("registered case");

    let rad_spec = rad_tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let rad_cap = assert_repeat_deterministic(native, &rad_spec)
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

    // Probe an unseen map corner (neither Radiant nor Dire has vision): Spectator (Both Teams)
    // must keep it fogged just like Radiant/Dire, not full all-vision.
    let unseen_spot = [2000, 14500];
    let unseen_as_spec = native
        .capture(&cases::fow_probe_spec(
            "fow_unseen_spot_spectator",
            &fx.replay_path,
            &fx.pack_dir,
            CapturePerspective::Spectator,
            unseen_spot,
        ))
        .expect("Spectator view of unseen corner");
    let unseen_as_rad = native
        .capture(&cases::fow_probe_spec(
            "fow_unseen_spot_radiant",
            &fx.replay_path,
            &fx.pack_dir,
            CapturePerspective::Radiant,
            unseen_spot,
        ))
        .expect("Radiant view of unseen corner");
    let unseen_spec_luma = luma_rgb(mean_rgb_center(&unseen_as_spec));
    let unseen_rad_luma = luma_rgb(mean_rgb_center(&unseen_as_rad));
    expect(
        (
            lit_luma > fogged_luma + 8.0,
            spec_luma > fogged_luma + 8.0,
            (unseen_spec_luma - unseen_rad_luma).abs() < 2.0,
        ),
        Expected::contract(
            "Dire high ground is lit under Dire and Spectator (Radiant U Dire) vs Radiant FoW, and an unseen corner stays equally fogged under Spectator and Radiant",
            (true, true, true),
        ),
    );
    if let Some(out) = capture_out_dir() {
        save_capture_pair(&out.join("single"), rad_tc.id, &rad_cap).expect("save capture pair");
    }
}

#[test]
fn map_mid_night_spectator() {
    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();
    let night_tc = cases::find_case("map_mid_night_spectator").expect("registered case");
    let night_spec = night_tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let night_cap = assert_repeat_deterministic(native, &night_spec)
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
    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();
    let base_tc = cases::find_case("hero_mid_day_spectator").expect("baseline case");
    let baseline = native
        .capture(&base_tc.build_spec(&fx.replay_path, &fx.pack_dir))
        .expect("baseline hero capture");

    for id in [
        "hud_hover_ability_tooltip",
        "hud_hover_gold_tooltip",
        "hud_hover_glyph_tooltip",
        "hud_hover_item_tooltip",
        "hud_hover_portrait_stats_tooltip",
    ] {
        let tc = cases::find_case(id).expect("tooltip testcase registered");
        let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
        let cap = assert_repeat_deterministic(native, &spec)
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

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn native_vs_web_deterministic_parity() {
        let native = native_harness();
        eprintln!("NATIVE_CAPTURE_ADAPTER: {:?}", native.adapter_info());
        let fx = fixture(native);

        let pack_5v5 = five_v_five_pack_dir(native);
        let pack_playable = playable_showcase_pack_dir(native);
        let pack_sniper = sniper_sight_cone_pack_dir(native);
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let mut all: Vec<cases::TestCase> = cases::all_cases().to_vec();
        all.push(cases::hud_match_4k_case());
        let showcase_5v5 = cases::five_v_five_showcase_case();
        let showcase_5v5_heroes = [
            cases::hero_showcase_cm_case(),
            cases::hero_showcase_pudge_case(),
        ];
        let playable_cases = [
            cases::hero_showcase_sf_case(),
            cases::menu_dashboard_4k_case(),
            cases::demo_hero_sf_spawn_case(),
            cases::demo_hero_cheat_panel_case(),
            cases::selection_rings_and_bars_case(),
            cases::auto_attack_projectiles_live_case(),
            cases::death_animation_corpse_live_case(),
            cases::loading_shader_progress_bar_case(),
        ];
        let sniper_cone_cases = [
            cases::fog_sniper_sight_cone_off_case(),
            cases::fog_sniper_sight_cone_alone_case(),
            cases::fog_sniper_sight_cone_with_ally_behind_case(),
        ];
        let mut specs: Vec<_> = all
            .iter()
            .map(|tc| tc.build_spec(&fx.replay_path, &fx.pack_dir))
            .collect();
        specs.push(showcase_5v5.build_spec(&fx.replay_path, pack_5v5));
        all.push(showcase_5v5);
        for tc in showcase_5v5_heroes {
            specs.push(tc.build_spec(&fx.replay_path, pack_5v5));
            all.push(tc);
        }
        for tc in playable_cases {
            specs.push(tc.build_spec(&fx.replay_path, pack_playable));
            all.push(tc);
        }
        for tc in sniper_cone_cases {
            specs.push(tc.build_spec(&fx.replay_path, pack_sniper));
            all.push(tc);
        }

        // Build web batch with a repeat of specs[0] placed immediately at index 1 while fx.pack_dir
        // is still mounted (avoids a redundant 5th full pack reload in Chromium) and run Native + Web
        // batches concurrently.
        let repeat_ids = [
            "hud_topbar_live_player_ult_diamond",
            "hud_death_allied_buyback",
            "hud_shop_basics_green_use_tooltip",
        ];
        let repeat_indices: Vec<usize> = repeat_ids
            .iter()
            .map(|id| {
                all.iter()
                    .position(|tc| tc.id == *id)
                    .unwrap_or_else(|| panic!("missing repeat-determinism case {id}"))
            })
            .collect();
        let native_repeat_specs: Vec<_> =
            repeat_indices.iter().map(|&i| specs[i].clone()).collect();
        let mut web_specs = Vec::with_capacity(specs.len() + 1);
        web_specs.push(specs[0].clone());
        web_specs.push(specs[0].clone());
        web_specs.extend_from_slice(&specs[1..]);

        let (native_caps, native_repeat_caps, mut web_caps) = std::thread::scope(|scope| {
            let h_web = scope.spawn(|| {
                web.capture_batch(&web_specs)
                    .expect("Chromium WebGPU batch capture")
            });
            let native_caps = native
                .capture_batch(&specs)
                .expect("native Vulkan batch capture");
            let native_repeat_caps = native
                .capture_batch(&native_repeat_specs)
                .expect("native Vulkan repeat batch capture");
            let web_caps = h_web.join().expect("Chromium WebGPU batch thread");
            (native_caps, native_repeat_caps, web_caps)
        });

        // Verify WebGPU same-backend bitwise repeat determinism on the primary showcase frame,
        // and Native Vulkan bitwise repeat determinism on key TopBar, Death, and Shop states.
        let web_repeat = web_caps.remove(1);
        let web_repeat_cmp = compare_captures(
            &web_caps[0],
            &web_repeat,
            &ParityPolicy::bitwise_identical(),
        );
        if !web_repeat_cmp.passed
            || web_caps[0].rgba8 != web_repeat.rgba8
            || web_caps[0] != web_repeat
        {
            panic!(
                "Chromium WebGPU must be bitwise repeat-deterministic for {}: mismatches={} max_diff={}",
                specs[0].id,
                web_repeat_cmp.structural_mismatches.len(),
                web_repeat_cmp.pixels.max_channel_diff
            );
        }
        for ((&id, &idx), second) in repeat_ids
            .iter()
            .zip(&repeat_indices)
            .zip(&native_repeat_caps)
        {
            let first = &native_caps[idx];
            let cmp = compare_captures(first, second, &ParityPolicy::bitwise_identical());
            if !cmp.passed || first.rgba8 != second.rgba8 || first != second {
                panic!(
                    "{id} native repeat determinism failed: mismatches={} max_diff={}",
                    cmp.structural_mismatches.len(),
                    cmp.pixels.max_channel_diff
                );
            }
        }

        let policy = ParityPolicy::native_vs_web();
        let out_dir = capture_out_dir();
        let results = gemdota2_testkit::par_map(&all, 12, |idx, tc| {
            let nat = &native_caps[idx];
            let wb = &web_caps[idx];
            let errs = tc.verify(nat);
            let cmp = compare_captures(nat, wb, &policy);
            if let Some(dir) = &out_dir {
                save_capture_pair(&dir.join("single"), tc.id, nat)
                    .expect("save single capture pair");
                save_comparison_artifacts(dir, tc.id, nat, wb, &cmp)
                    .expect("write parity review artifacts");
            }
            (errs, cmp)
        });

        let mut all_failures = Vec::new();
        for (((tc, nat), wb), (errs, cmp)) in
            all.iter().zip(&native_caps).zip(&web_caps).zip(results)
        {
            for err in errs {
                all_failures.push(format!("{} structural verify failed: {err}", tc.id));
            }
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

        verify_animation_pose_progression("native", &all, &native_caps, &mut all_failures);
        verify_animation_pose_progression("web", &all, &web_caps, &mut all_failures);

        expect(
            all_failures,
            Expected::contract(
                "Native Vulkan and Chromium WebGPU produce exact structural equality and tight pixel parity under deterministic-render",
                Vec::new(),
            ),
        );
    }

    #[test]
    fn warm_cached_capture_matches_cold_single_frame_bit_exact_any_order() {
        let native = native_harness();
        let fx = fixture(native);
        let _gpu = super::super::gpu_permit();

        let ids = [
            "hero_mid_day_spectator",
            "hud_shop_combines_quickbuy_tooltip",
            "map_mid_day_radiant_fow",
            "menu_dashboard_popup_blur",
            "menu_settings_video_and_hotkeys",
            "menu_hero_pick_and_draft",
        ];
        let specs: Vec<_> = ids
            .iter()
            .map(|id| {
                cases::find_case(id)
                    .expect("registered capture case")
                    .build_spec(&fx.replay_path, &fx.pack_dir)
            })
            .collect();

        // Run Native Vulkan and Chromium WebGPU cold-vs-warm suites concurrently.
        let web_indices = [1usize, 3];
        let web_specs: Vec<_> = web_indices.iter().map(|&i| specs[i].clone()).collect();
        let (
            (cold_native, warm_native_fwd, warm_native_rev, warm_native_single),
            (cold_web, warm_web_fwd, warm_web_rev),
        ) = std::thread::scope(|scope| {
            let h_web = scope.spawn(|| {
                let web = WebHarness::discover().expect("Chromium WebGPU harness");
                let cold_web: Vec<_> = web_specs
                    .iter()
                    .map(|spec| web.capture_cold(spec).expect("cold web capture"))
                    .collect();
                let warm_web_fwd = web
                    .capture_batch(&web_specs)
                    .expect("warm web forward batch");
                let mut web_rev_specs = web_specs.clone();
                web_rev_specs.reverse();
                let mut warm_web_rev = web
                    .capture_batch(&web_rev_specs)
                    .expect("warm web reversed batch");
                warm_web_rev.reverse();
                (cold_web, warm_web_fwd, warm_web_rev)
            });

            let cold_native: Vec<_> = std::thread::scope(|inner| {
                let handles: Vec<_> = specs
                    .iter()
                    .map(|spec| {
                        inner.spawn(|| native.capture_cold(spec).expect("cold native capture"))
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("cold native thread"))
                    .collect()
            });
            let warm_native_fwd = native
                .capture_batch(&specs)
                .expect("warm native forward batch");
            let mut rev_specs = specs.clone();
            rev_specs.reverse();
            let mut warm_native_rev = native
                .capture_batch(&rev_specs)
                .expect("warm native reversed batch");
            warm_native_rev.reverse();
            let warm_native_single = native
                .capture(&specs[1])
                .expect("warm native interleaved single capture");
            let web_res = h_web.join().expect("web cold-vs-warm thread");
            (
                (
                    cold_native,
                    warm_native_fwd,
                    warm_native_rev,
                    warm_native_single,
                ),
                web_res,
            )
        });

        let mut mismatches = Vec::new();
        let mut check_exact =
            |label: &str,
             id: &str,
             cold: &gemdota2_testkit::capture::FrameCapture,
             warm: &gemdota2_testkit::capture::FrameCapture| {
                if warm.rgba8 != cold.rgba8 {
                    mismatches.push(format!("{label} {id}: rgba8 mismatch"));
                }
                if warm.frame_digest_blake3 != cold.frame_digest_blake3 {
                    mismatches.push(format!(
                        "{label} {id}: digest {} != {}",
                        warm.frame_digest_blake3, cold.frame_digest_blake3
                    ));
                }
                if warm != cold {
                    mismatches.push(format!("{label} {id}: FrameCapture struct mismatch"));
                }
                let cold_json = cold.to_json().expect("cold json");
                let warm_json = warm.to_json().expect("warm json");
                if warm_json != cold_json {
                    mismatches.push(format!("{label} {id}: JSON snapshot mismatch"));
                }
            };
        for (((id, cold), fwd), rev) in ids
            .iter()
            .zip(&cold_native)
            .zip(&warm_native_fwd)
            .zip(&warm_native_rev)
        {
            check_exact("native-forward", id, cold, fwd);
            check_exact("native-reversed", id, cold, rev);
        }
        check_exact(
            "native-single-after-reversed",
            ids[1],
            &cold_native[1],
            &warm_native_single,
        );

        for (((&idx, cold), fwd), rev) in web_indices
            .iter()
            .zip(&cold_web)
            .zip(&warm_web_fwd)
            .zip(&warm_web_rev)
        {
            check_exact("web-forward", ids[idx], cold, fwd);
            check_exact("web-reversed", ids[idx], cold, rev);
        }

        expect(
            mismatches,
            Expected::contract(
                "cached/reused Native Vulkan and Chromium WebGPU captures produce 100.0000% bitwise identical rgba8, frame_digest_blake3, and JSON snapshots to completely cold single-frame captures in any order (forward, reversed, interleaved)",
                Vec::new(),
            ),
        );
    }
}

fn count_diff_pixels_in_rect(
    a: &gemdota2_testkit::capture::FrameCapture,
    b: &gemdota2_testkit::capture::FrameCapture,
    rect: [u32; 4],
) -> u64 {
    let [x0, y0, w, h] = rect;
    let x1 = x0.saturating_add(w).min(a.image.width).min(b.image.width);
    let y1 = y0.saturating_add(h).min(a.image.height).min(b.image.height);
    let mut diff = 0u64;
    for py in y0..y1 {
        for px in x0..x1 {
            let ia = ((py * a.image.width + px) * 4) as usize;
            let ib = ((py * b.image.width + px) * 4) as usize;
            if a.rgba8[ia..ia + 4] != b.rgba8[ib..ib + 4] {
                diff += 1;
            }
        }
    }
    diff
}

fn verify_animation_pose_progression(
    backend: &str,
    all: &[cases::TestCase],
    caps: &[gemdota2_testkit::capture::FrameCapture],
    failures: &mut Vec<String>,
) {
    let Some(i0) = all
        .iter()
        .position(|c| c.id == "hero_gpu_animation_pose_t0")
    else {
        failures.push(format!("{backend}: missing hero_gpu_animation_pose_t0"));
        return;
    };
    let Some(i1) = all
        .iter()
        .position(|c| c.id == "hero_gpu_animation_pose_t1")
    else {
        failures.push(format!("{backend}: missing hero_gpu_animation_pose_t1"));
        return;
    };
    let t0 = &caps[i0];
    let t1 = &caps[i1];
    if t0.gpu.non_identity_bones == 0 || t1.gpu.non_identity_bones == 0 {
        failures.push(format!(
            "{backend}: expected non-identity GPU bone matrices at t0 and t1 (t0={}, t1={})",
            t0.gpu.non_identity_bones, t1.gpu.non_identity_bones
        ));
    }
    if t0.gpu.palettes_blake3.is_empty() || t0.gpu.palettes_blake3 == t1.gpu.palettes_blake3 {
        failures.push(format!(
            "{backend}: expected GPU bone palette readback to progress between t0 and t1 (t0={}, t1={})",
            t0.gpu.palettes_blake3, t1.gpu.palettes_blake3
        ));
    }
    if t0.frame_digest_blake3 == t1.frame_digest_blake3 {
        failures.push(format!(
            "{backend}: hero_gpu_animation_pose_t0 and t1 share identical frame_digest ({})",
            t0.frame_digest_blake3
        ));
    }
    if t0.image.rgba_blake3 == t1.image.rgba_blake3 {
        failures.push(format!(
            "{backend}: hero_gpu_animation_pose_t0 and t1 share identical RGBA8 image"
        ));
    }
    let hero_rect = [
        t0.image.width * 3 / 8,
        t0.image.height / 4,
        t0.image.width / 4,
        t0.image.height / 2,
    ];
    let hero_diff = count_diff_pixels_in_rect(t0, t1, hero_rect);
    if hero_diff < 32 {
        failures.push(format!(
            "{backend}: expected visible GPU-skinned hero pixel progression between t0 and t1 (diff_px={hero_diff})"
        ));
    }
    if let Some(portrait) =
        t0.ui.panels.iter().find(|p| {
            p.visible && p.id == "PortraitContainer" && p.rect_q6[2] > 0 && p.rect_q6[3] > 0
        })
    {
        let rect = [
            (portrait.rect_q6[0].max(0) / 64) as u32,
            (portrait.rect_q6[1].max(0) / 64) as u32,
            (portrait.rect_q6[2].max(0) / 64) as u32,
            (portrait.rect_q6[3].max(0) / 64) as u32,
        ];
        let portrait_diff = count_diff_pixels_in_rect(t0, t1, rect);
        if portrait_diff < 16 {
            failures.push(format!(
                "{backend}: expected visible 3D portrait animation progression between t0 and t1 (diff_px={portrait_diff})"
            ));
        }
    }
}

#[test]
fn per_tick_present_preserves_cast_particles_bounds_anim_rebuilds_and_matches_gpu_palettes() {
    use dotaoss_proto::SlotId;
    use gemdota2_draw::Bone;
    use gemdota2_engine::api::{Clock, Control, Duration, Perspective, Tick};
    use gemdota2_feed::Match;
    use gemdota2_present::Presenter;
    use gemdota2_render::Batching;
    use gemdota2_testkit::Manual;

    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();
    let spell_spec = cases::find_case("hero_spell_gpu_particles_live")
        .expect("registered hero_spell_gpu_particles_live case")
        .build_spec(&fx.replay_path, &fx.pack_dir);
    let replay_bytes = spell_spec
        .load_replay_bytes()
        .expect("load rich spell replay bytes");
    let seek_start = spell_spec
        .play_from_tick
        .expect("hero_spell_gpu_particles_live defines play_from_tick");
    let viewport = [640, 360];
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let target = native.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("e2e-per-tick-present-target"),
        size: wgpu::Extent3d {
            width: viewport[0],
            height: viewport[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

    // Part 1: step real 60 Hz `Presenter::present()` calls across Axe's
    // Berserker's Call cast under real playout lookahead lag.
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");
    let session =
        Match::recording(replay_bytes, base, Perspective::Spectator).expect("open rich replay");
    let mut presenter = Presenter::new(session, base, viewport);
    native
        .mount_pack_cached(presenter.client_mut(), base, &fx.pack_dir)
        .expect("mount pack");
    presenter.hydrate_pack(base);
    presenter
        .attach_render_device(native.render_device(), format, viewport, Batching::Indirect)
        .expect("attach headless Vulkan GPU");

    let mut t = base.after(Duration::from_nanos(1_000_000_000)).unwrap();
    presenter
        .input(t, Input::Transport(Control::Seek(Tick::new(seek_start))))
        .expect("seek before spell cast");
    presenter
        .input(t, Input::Focus(Some(SlotId::of::<0>())))
        .expect("focus Radiant Axe");
    presenter.center_on_hero(t);

    let frame_step = Duration::from_nanos(16_666_667);
    let mut pre_cast_particles = None;
    let mut max_particles = 0usize;
    let mut non_zero_radius_particles = 0usize;
    let mut gpu_matches_cpu_palette = false;
    let mut cpu_non_identity_bones = 0usize;

    for frame in 0..64u32 {
        presenter.present(t, &target_view).expect("present frame");
        if frame == 0 || (frame >= 16 && frame.is_multiple_of(2)) {
            let snap = pollster::block_on(presenter.snapshot(&target)).expect("GPU snapshot");
            if frame == 0 {
                pre_cast_particles = Some(snap.particles.len());
            }
            if snap.particles.len() > max_particles {
                max_particles = snap.particles.len();
                non_zero_radius_particles = snap
                    .particles
                    .iter()
                    .filter(|(_, center_radius)| center_radius[3] > 0)
                    .count();
                if let Some(view) = presenter.world_view(t)
                    && let Some(hero) = view
                        .units
                        .iter()
                        .find(|u| u.team == Team::Radiant && u.kind == UnitKind::Hero)
                    && let Some(expected_palette) = presenter.actor_pose_palette(hero.id)
                {
                    cpu_non_identity_bones = expected_palette
                        .iter()
                        .filter(|b| **b != Bone::IDENTITY)
                        .count();
                    gpu_matches_cpu_palette = !expected_palette.is_empty()
                        && snap
                            .palettes
                            .windows(expected_palette.len())
                            .any(|window| window == expected_palette.as_slice());
                }
            }
        }
        t = t.after(frame_step).unwrap();
    }

    expect(
        (
            // The map and the units around have effects before the cast as well.
            pre_cast_particles.is_some_and(|before| max_particles > before),
            non_zero_radius_particles > 0,
            presenter.live_particle_spawn_failures(),
            presenter.live_particle_dropped_spans(),
            cpu_non_identity_bones > 0,
            gpu_matches_cpu_palette,
        ),
        Expected::contract(
            "real per-tick Presenter::present preserves cast spell particles across playout lag with zero spawn failures and bit-exact GPU vs CPU bone palette parity",
            (true, true, 0, 0, true, true),
        ),
    );

    // Part 2: steady walking/idle playback must NOT rebuild the GPU animation program
    // when animation footstep markers fire.
    let steady_bytes = fs::read(&fx.replay_path).expect("read steady replay");
    let mut steady_clock = Clock::new(Manual::default());
    let steady_base = steady_clock.now().expect("steady base clock");
    let steady_session = Match::recording(steady_bytes, steady_base, Perspective::Spectator)
        .expect("open steady replay");
    let mut steady = Presenter::new(steady_session, steady_base, viewport);
    native
        .mount_pack_cached(steady.client_mut(), steady_base, &fx.pack_dir)
        .expect("mount pack");
    steady.hydrate_pack(steady_base);
    steady
        .attach_render_device(native.render_device(), format, viewport, Batching::Indirect)
        .expect("attach headless Vulkan GPU");
    let mut st = steady_base
        .after(Duration::from_nanos(1_000_000_000))
        .unwrap();
    steady
        .input(st, Input::Transport(Control::Seek(Tick::new(120))))
        .expect("seek to steady mid walk");
    steady
        .input(st, Input::Focus(Some(SlotId::of::<0>())))
        .expect("focus seat 0");
    steady.center_on_hero(st);
    for _ in 0..8 {
        steady.present(st, &target_view).expect("warmup present");
        st = st.after(frame_step).unwrap();
    }
    let rebuilds_before = steady.anim_program_rebuild_count();
    for _ in 0..120 {
        steady.present(st, &target_view).expect("steady present");
        st = st.after(frame_step).unwrap();
    }
    let steady_rebuilds = steady
        .anim_program_rebuild_count()
        .saturating_sub(rebuilds_before);
    expect(
        (rebuilds_before >= 1, steady_rebuilds <= 4),
        Expected::contract(
            "GPU animation program builds once at warmup and stays <= 4 rebuilds over 120 steady 60 Hz frames (~2s)",
            (true, true),
        ),
    );
}

#[test]
fn live_and_recorded_execute_capture_produce_identical_frames() {
    use dotaoss_proto::{Role, SlotId};
    use gemdota2_engine::api::{Clock, Duration};
    use gemdota2_feed::Match;
    use gemdota2_present::{Presenter, capture::CaptureSpec};
    use gemdota2_testkit::Manual;

    let native = native_harness();
    let fx = fixture(native);
    let scratch = Scratch::new("live_vs_rec_capture");
    let replay_path = scratch.join("match.drp");

    let trace = {
        let server = Server::solo_with_spectators_recording(replay_path.clone());
        let mut radiant = server.connect("left");
        radiant.until("first player seated", |app| {
            app.lobby().slot == Some(SlotId::of::<0>())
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
        radiant.act(Input::Play(r_stamp, Action::Learn(AbilitySlot::of::<0>())));
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(d_stamp, Action::Learn(AbilitySlot::of::<0>())));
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

    let _gpu = super::gpu_permit();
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
    native
        .mount_pack_cached(live_presenter.client_mut(), base, &fx.pack_dir)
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
        super::frame_determinism::find_exact_tick_boundary(live_presenter.client(), last_at)
            .expect("live presenter reaches an exact tick boundary");

    let spec = CaptureSpec {
        id: "live_vs_recorded_unified_capture".to_owned(),
        scene: gemdota2_testkit::capture::CaptureScene::Match,
        tick: target_tick,
        play_from_tick: None,
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport,
        camera: CameraTarget::FocusPoint([cases::MID_CENTER, cases::MID_CENTER]),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    };

    // Collapse the spectator drawer via the shared HUD state so playback-only controls
    // (present strictly when Authority grants local pause/seek) don't mask Live-vs-Recorded
    // bit-exact parity of the entire world + MatchHud pipeline at the exact tick boundary.
    live_presenter.client_mut().hydrate_pack(base);
    live_presenter
        .client_mut()
        .match_hud_mut()
        .expect("live MatchHud mounted")
        .set_transport_collapsed(true);

    let live_cap = native
        .capture_presenter(&mut live_presenter, live_capture_at, &spec)
        .expect("execute_capture on live dotaoss_server Presenter");

    let replay_bytes = fs::read(&replay_path).expect("read recorded drp");
    // Execute the recorded path at the EXACT SAME host capture timestamp `live_capture_at`
    // so Live and Recorded share identical HUD `UiTime` (future-proof for looping animations).
    let rec_session = Match::recording(replay_bytes, base, spec.perspective.to_engine())
        .expect("open recorded Match");
    let mut rec_presenter = Presenter::new(rec_session, base, viewport);
    native
        .mount_pack_cached(rec_presenter.client_mut(), base, &fx.pack_dir)
        .expect("mount pack on recorded presenter");
    rec_presenter.client_mut().hydrate_pack(base);
    rec_presenter
        .client_mut()
        .match_hud_mut()
        .expect("recorded MatchHud mounted")
        .set_transport_collapsed(true);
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

#[test]
fn hud_tooltip_fade_and_hover_delay() {
    use gemdota2_testkit::capture::PointerStep;

    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();
    let base_tc = cases::find_case("hero_mid_day_spectator").expect("baseline case");
    let base_spec = base_tc.build_spec(&fx.replay_path, &fx.pack_dir);

    let mut at_zero = base_spec.clone();
    at_zero.id = "hud_tooltip_delay_t0".to_owned();
    at_zero.pointer_steps.push(PointerStep::hover_panel(
        &["abilities", "Ability0", "AbilityButton"],
        0,
    ));

    let mut mid_in = base_spec.clone();
    mid_in.id = "hud_tooltip_fade_in_mid".to_owned();
    mid_in.pointer_steps.push(PointerStep::hover_panel(
        &["abilities", "Ability0", "AbilityButton"],
        cases::TOOLTIP_MID_FADE_NS,
    ));

    let mut settled = base_spec.clone();
    settled.id = "hud_tooltip_fade_in_settled".to_owned();
    settled.pointer_steps.push(PointerStep::hover_panel(
        &["abilities", "Ability0", "AbilityButton"],
        cases::TOOLTIP_SETTLE_NS,
    ));

    let mut mid_out = base_spec.clone();
    mid_out.id = "hud_tooltip_fade_out_mid".to_owned();
    mid_out.pointer_steps.push(PointerStep::hover_panel(
        &["abilities", "Ability0", "AbilityButton"],
        cases::TOOLTIP_SETTLE_NS,
    ));
    mid_out
        .pointer_steps
        .push(PointerStep::move_pixel([640, 260], 87_500_000));

    let mut done_out = base_spec;
    done_out.id = "hud_tooltip_fade_out_done".to_owned();
    done_out.pointer_steps.push(PointerStep::hover_panel(
        &["abilities", "Ability0", "AbilityButton"],
        cases::TOOLTIP_SETTLE_NS,
    ));
    done_out
        .pointer_steps
        .push(PointerStep::move_pixel([640, 260], 300_000_000));

    let caps = native
        .capture_batch(&[at_zero, mid_in, settled, mid_out, done_out])
        .expect("capture tooltip fade timeline");
    let [c_zero, c_mid_in, c_settled, c_mid_out, c_done_out] = caps.as_slice() else {
        panic!("expected 5 captures");
    };

    let op_zero = c_zero.ui.active_tooltip.as_ref().map(|t| t.opacity_q16);
    let op_mid_in = c_mid_in.ui.active_tooltip.as_ref().map(|t| t.opacity_q16);
    let op_settled = c_settled.ui.active_tooltip.as_ref().map(|t| t.opacity_q16);
    let op_mid_out = c_mid_out.ui.active_tooltip.as_ref().map(|t| t.opacity_q16);
    let op_done_out = c_done_out.ui.active_tooltip.as_ref().map(|t| t.opacity_q16);

    expect(
        (
            op_zero.is_none(),
            op_mid_in.is_some_and(|a| a > 0 && a < 65536),
            op_settled == Some(65536),
            op_mid_out.is_some_and(|a| a > 0 && a < 65536),
            op_done_out.is_none(),
            c_mid_in.frame_digest_blake3 != c_settled.frame_digest_blake3,
            c_mid_in.rgba8 != c_zero.rgba8 && c_mid_in.rgba8 != c_settled.rgba8,
            c_mid_out.rgba8 != c_settled.rgba8 && c_mid_out.rgba8 != c_done_out.rgba8,
        ),
        Expected::contract(
            "tooltip respects hover-delay at t=0, fades smoothly in (0 < alpha < 1 -> 1), and fades smoothly out on pointer leave (1 -> 0 < alpha < 1 -> hidden)",
            (true, true, true, true, true, true, true, true),
        ),
    );
}

#[test]
fn hud_tooltips_have_zero_unexpanded_percent_tokens() {
    use gemdota2_testkit::capture::PointerStep;

    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();
    let base_tc = cases::find_case("hero_mid_day_spectator").expect("baseline case");
    let base_spec = base_tc.build_spec(&fx.replay_path, &fx.pack_dir);

    let targets: &[(&str, CapturePerspective, &[&str], &str)] = &[
        (
            "tp_scroll",
            CapturePerspective::Spectator,
            &["inventory_tpscroll_slot", "AbilityButton"],
            "3",
        ),
        (
            "ability_0",
            CapturePerspective::Spectator,
            &["abilities", "Ability0", "AbilityButton"],
            "",
        ),
        (
            "ability_1",
            CapturePerspective::Spectator,
            &["abilities", "Ability1", "AbilityButton"],
            "",
        ),
        (
            "ability_2",
            CapturePerspective::Spectator,
            &["abilities", "Ability2", "AbilityButton"],
            "",
        ),
        (
            "ability_3",
            CapturePerspective::Spectator,
            &["abilities", "Ability3", "AbilityButton"],
            "",
        ),
        ("glyph", CapturePerspective::Spectator, &["glyph"], "7"),
        (
            "scan",
            CapturePerspective::Radiant,
            &["RadarButton"],
            "3:30",
        ),
    ];
    let specs: Vec<_> = targets
        .iter()
        .map(|(name, persp, path, _)| {
            let mut spec = base_spec.clone();
            spec.id = format!("tooltip_tokens_{name}");
            spec.perspective = *persp;
            spec.pointer_steps
                .push(PointerStep::hover_panel(path, cases::TOOLTIP_SETTLE_NS));
            spec
        })
        .collect();
    let caps = native
        .capture_batch(&specs)
        .expect("capture ability/item/glyph/scan tooltips");

    let mut errors = Vec::new();
    for ((name, _, _, required), cap) in targets.iter().zip(&caps) {
        let Some(tip) = &cap.ui.active_tooltip else {
            errors.push(format!("{name}: expected visible tooltip"));
            continue;
        };
        if tip.body_texts.is_empty() {
            errors.push(format!("{name}: tooltip had no body texts"));
        }
        for line in &tip.body_texts {
            if let Some(tok) = cases::find_unexpanded_percent_token(line) {
                errors.push(format!("{name}: raw unexpanded token {tok:?} in {line:?}"));
            }
        }
        if !required.is_empty() {
            let joined = tip.body_texts.join(" ");
            if !joined.contains(required) {
                errors.push(format!(
                    "{name}: expected cooked value {required:?} in tooltip text, got {:?}",
                    tip.body_texts
                ));
            }
        }
    }
    let buff_tc = cases::find_case("hud_hover_buff_tooltip").expect("buff tooltip case");
    let buff_spec = buff_tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let buff_cap = assert_repeat_deterministic(native, &buff_spec)
        .expect("hud_hover_buff_tooltip repeat-deterministic");
    if let Some(out) = capture_out_dir() {
        save_capture_pair(&out.join("single"), buff_tc.id, &buff_cap).expect("save buff tooltip");
    }
    for err in buff_tc.verify(&buff_cap) {
        errors.push(format!("hud_hover_buff_tooltip: {err}"));
    }

    expect(
        errors,
        Expected::contract(
            "TP Scroll, all hero abilities, Glyph, Scan, and Buff tooltips expand cooked AbilitySpecials and modifier properties cleanly with zero raw %...% tokens and zero blank buff icons",
            Vec::new(),
        ),
    );
}

#[test]
fn panorama_motion_colors_shadows_keyframes() {
    use gemdota2_client::hud::{OffscreenAvailability, UiSurface};
    use gemdota2_draw::{
        DrawFrame, GameTime, OverlayShadow, ParticleFrame, ResidencyKey, Sample, View,
    };
    use gemdota2_ui::{DocumentId, Pointer, PointerEvent, Ui, UiTime, Viewport};
    use heatel::panorama::{Layout, Panel, StyleInclude};
    use std::collections::BTreeMap;

    let css = r#"
        @keyframes pulse {
            0% {
                color: #ff0000;
                background-color: #102030ff;
                wash-color: #ff4040ff;
                border-color: #00ff00ff;
                hue-rotation: 0deg;
                box-shadow: 0px 0px 4px 0px #000000ff;
                blur: gaussian(2px);
            }
            100% {
                color: #0000ff;
                background-color: #306090ff;
                wash-color: #4040ffff;
                border-color: #ff00ffff;
                hue-rotation: 180deg;
                box-shadow: 4px 8px 12px 2px #ffffffff;
                blur: gaussian(10px);
            }
        }
        .Root { width: 1280px; height: 720px; }
        .Box {
            width: 200px;
            height: 100px;
            border: 2px solid #00ff00ff;
            animation: pulse 1.0s linear 0.0s infinite normal forwards;
        }
        .Btn {
            x: 300px;
            width: 120px;
            height: 60px;
            background-color: #202020ff;
            border: 2px solid #404040ff;
            transition-property: background-color, border-color;
            transition-duration: 0.4s;
            transition-timing-function: linear;
        }
        .Btn:hover {
            background-color: #808080ff;
            border-color: #c0c0c0ff;
        }
        .Btn:active {
            background-color: #ffffffff;
        }
        .Btn:selected {
            border-color: #ffff00ff;
        }
    "#;

    let vp = Viewport::new(1280, 720).expect("viewport");
    let layout = Layout {
        styles: vec![StyleInclude {
            path: "test.css".into(),
        }],
        root: Some(Panel {
            kind: "Panel".into(),
            id: Some("root".into()),
            classes: vec!["Root".into()],
            children: vec![
                Panel {
                    kind: "Panel".into(),
                    id: Some("anim".into()),
                    classes: vec!["Box".into()],
                    ..Panel::default()
                },
                Panel {
                    kind: "Panel".into(),
                    id: Some("btn".into()),
                    classes: vec!["Btn".into()],
                    ..Panel::default()
                },
            ],
            ..Panel::default()
        }),
        ..Layout::default()
    };
    let sheet = heatel::panorama::parse_css(css).expect("parse css");
    let mut ui = Ui::from_styles(DocumentId::new(91).unwrap(), vp, layout.clone(), |_| {
        Ok(sheet.clone())
    })
    .expect("mount motion doc");
    ui.flush();
    let anim_id = ui.resolve(ui.root(), "anim").expect("anim");
    let btn_id = ui.resolve(ui.root(), "btn").expect("btn");

    let mut surface = UiSurface::new(&ui, Vec::new(), BTreeMap::new()).expect("surface");
    let page_keys = vec![
        ResidencyKey::from_bytes(b"atlas"),
        ResidencyKey::from_bytes(b"blur"),
    ];
    let make_frame = |surface: &mut UiSurface, ui: &Ui, micros: i64| {
        let detected = surface
            .refresh_with_offscreen(
                ui,
                OffscreenAvailability {
                    blur: true,
                    scene_panel: false,
                    particle_scene: false,
                },
            )
            .expect("refresh surface");
        let mut overlay = surface.overlay_frame(&page_keys);
        overlay.offscreen.blur = detected.blur;
        let frame = DrawFrame {
            viewport: [1280, 720],
            game_time: GameTime::from_micros(micros),
            view: View {
                environment: None,
                sample: Sample::START,
                view_projection: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
                light_projection: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
                eye: [0; 3],
                light_direction: [0.0, 0.0, 1.0],
                sun: [1.0; 3],
                ambient: [0.2; 3],
                fog_bounds: [0.0, 0.0, 1.0, 1.0],
                fog_light: 1.0,
                exposure: 1.0,
            },
            world_key: None,
            sim_offset_q16: [0, 0],
            forest: Default::default(),
            actors: Vec::new(),
            fog_size: [1, 1],
            fog_visibility: vec![255],
            point_lights: Vec::new(),
            particles: ParticleFrame::default(),
            world_overlay: gemdota2_draw::OverlayFrame::default(),
            overlay,
        };
        let digest = frame.digest().expect("digest");
        (frame, digest)
    };

    ui.present(UiTime::from_micros(0)).expect("t=0");
    let (f0, d0) = make_frame(&mut surface, &ui, 0);
    let s0 = ui.panel(anim_id).unwrap().style.clone();

    ui.present(UiTime::from_micros(500_000)).expect("t=500ms");
    let (f1, d1) = make_frame(&mut surface, &ui, 500_000);
    let s1 = ui.panel(anim_id).unwrap().style.clone();

    // Verify all 7 interpolated properties moved smoothly at t = 0.5s.
    let color_mid = s1.text.color[0] > 0 && s1.text.color[0] < 255 && s1.text.color[2] > 0;
    let bg_mid = s1.background.is_some_and(|c| c[0] > 0x10 && c[0] < 0x30);
    let wash_mid = s1
        .wash
        .is_some_and(|c| c[0] > 0x40 && c[0] < 0xff && c[2] > 0x40);
    let border_mid = s1.border_color[0].is_some_and(|c| c[0] > 0 && c[1] < 255);
    let hue_mid = s1.hue_rotation > 0 && s1.hue_rotation < 32768;
    let shadow_mid = s1.box_shadow.is_some_and(|sh| {
        sh.offset[0] > s0.box_shadow.unwrap().offset[0]
            && sh.blur > s0.box_shadow.unwrap().blur
            && sh.color[0] > 0
            && sh.color[0] < 255
    });
    let blur0 = f0.overlay.offscreen.blur.as_ref();
    let blur1 = f1.overlay.offscreen.blur.as_ref();
    let blur_mid = s1.blur.0 > s0.blur.0
        && blur0.zip(blur1).is_some_and(|(b0, b1)| {
            b0.regions.len() == 1
                && b1.regions.len() == 1
                && b1.regions[0].sigma_texels > b0.regions[0].sigma_texels
        });
    let has_shadow_quad =
        blur1.is_some_and(|b| b.quads.iter().any(|q| q.shadow_mode != OverlayShadow::None));

    // Verify :hover, :active, and :selected transitions on interactive button.
    let btn_phys = vp.physical(ui.panel(btn_id).unwrap().geometry.bounds());
    let btn_pt = vp.point(
        (btn_phys[0].raw() + btn_phys[2].raw() / 2) / 64,
        (btn_phys[1].raw() + btn_phys[3].raw() / 2) / 64,
    );
    let _ = ui
        .pointer(
            UiTime::from_micros(500_000),
            Pointer::Mouse,
            PointerEvent::Move(btn_pt),
        )
        .expect("hover btn");
    ui.present(UiTime::from_micros(700_000)).expect("t=700ms");
    let (_, d_hover_mid) = make_frame(&mut surface, &ui, 700_000);
    let btn_hover_bg = ui.panel(btn_id).unwrap().style.background.unwrap()[0];

    let _ = ui
        .pointer(
            UiTime::from_micros(900_000),
            Pointer::Mouse,
            PointerEvent::Down(btn_pt),
        )
        .expect("active btn");
    ui.present(UiTime::from_micros(1_100_000))
        .expect("t=1100ms");
    let btn_active_bg = ui.panel(btn_id).unwrap().style.background.unwrap()[0];

    ui.set_selected(btn_id, true).expect("select btn");
    ui.present(UiTime::from_micros(1_100_000))
        .expect("start selected transition");
    ui.present(UiTime::from_micros(1_500_000))
        .expect("t=1500ms");
    let btn_selected_border = ui.panel(btn_id).unwrap().style.border_color[0].unwrap();

    // Exact determinism: rebuilding an identical document at t=500ms yields identical FrameDigest.
    let mut ui_repeat = Ui::from_styles(DocumentId::new(91).unwrap(), vp, layout, |_| {
        Ok(sheet.clone())
    })
    .expect("mount repeat");
    ui_repeat.flush();
    ui_repeat
        .present(UiTime::from_micros(500_000))
        .expect("repeat t=500ms");
    let mut surface_repeat =
        UiSurface::new(&ui_repeat, Vec::new(), BTreeMap::new()).expect("repeat surface");
    let (_, d1_repeat) = make_frame(&mut surface_repeat, &ui_repeat, 500_000);

    expect(
        [
            color_mid,
            bg_mid,
            wash_mid,
            border_mid,
            hue_mid,
            shadow_mid,
            blur_mid,
            has_shadow_quad,
            d0 != d1,
            d1 == d1_repeat,
            d_hover_mid != d1,
            btn_hover_bg > 0x20 && btn_hover_bg < 0x80,
            btn_active_bg > 0x80,
            btn_selected_border == [0xff, 0xff, 0x00, 0xff],
        ],
        Expected::contract(
            "Panorama motion interpolates color, background-color, wash-color, border-color, hue-rotation, box-shadow, blur, @keyframes, and :hover/:active/:selected deterministically with distinct FrameDigests",
            [true; 14],
        ),
    );
}

#[test]
fn hud_offscreen_blur_and_scene_panel() {
    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();
    let tc = cases::find_case("hud_offscreen_blur_and_scene_panel")
        .expect("registered offscreen blur/scene panel case");
    let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
    let capture = assert_repeat_deterministic(native, &spec)
        .expect("hud_offscreen_blur_and_scene_panel must be bitwise repeat-deterministic");
    let errs = tc.verify(&capture);
    expect(
        errs,
        Expected::contract(
            "offscreen blur: gaussian(...) and 3D <DOTAScenePanel>/<DOTAPortrait> render non-blank shaded pixels inside clipped panel rects deterministically",
            Vec::new(),
        ),
    );
    if let Some(out) = capture_out_dir() {
        save_capture_pair(&out.join("single"), tc.id, &capture).expect("save capture pair");
    }
}

#[test]
fn hud_widgets_and_transport_bar_captures() {
    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();

    for id in [
        "hud_shop_combines_quickbuy_tooltip",
        "hud_chat_and_kill_feed",
        "hud_talent_tree_and_courier",
        "hud_minimap_frustum_and_ping",
        "hud_transport_bar_scrub_and_perspective",
    ] {
        let tc = cases::find_case(id).expect("HUD capture case registered");
        let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
        let cap = assert_repeat_deterministic(native, &spec)
            .expect("HUD capture must be bitwise repeat-deterministic");
        if let Some(out) = capture_out_dir() {
            save_capture_pair(&out.join("single"), tc.id, &cap).expect("save capture pair");
        }
        let errs = tc.verify(&cap);
        expect(errs, Expected::contract(tc.description, Vec::new()));
    }

    let rad_tc = cases::find_case("hud_scoreboard_radiant_fow").expect("radiant scoreboard case");
    let spec_tc = cases::find_case("hud_scoreboard_spectator").expect("spectator scoreboard case");
    let rad_cap =
        assert_repeat_deterministic(native, &rad_tc.build_spec(&fx.replay_path, &fx.pack_dir))
            .expect("radiant scoreboard repeat deterministic");
    let spec_cap =
        assert_repeat_deterministic(native, &spec_tc.build_spec(&fx.replay_path, &fx.pack_dir))
            .expect("spectator scoreboard repeat deterministic");
    let mut errs = rad_tc.verify(&rad_cap);
    errs.extend(spec_tc.verify(&spec_cap));
    errs.extend(cases::verify_scoreboard_fow_privacy(&spec_cap, &rad_cap));
    expect(
        errs,
        Expected::contract(
            "Tab Scoreboard satisfies Radiant FoW privacy vs Spectator disclosure deterministically",
            Vec::new(),
        ),
    );
    if let Some(out) = capture_out_dir() {
        save_capture_pair(&out.join("single"), rad_tc.id, &rad_cap).expect("save rad scoreboard");
        save_capture_pair(&out.join("single"), spec_tc.id, &spec_cap)
            .expect("save spec scoreboard");
    }
}

#[test]
fn offscreen_blur_ab_halo_outside_rect_and_portrait_before_blur() {
    let _gpu = super::gpu_permit();
    use gemdota2_client::hud::{OffscreenAvailability, UiSurface};
    use gemdota2_draw::{GameTime, OwnedPage, PageFormat, Sample};
    use gemdota2_engine::api::FrameHeader;
    use gemdota2_render::{
        Batching, Config, Epoch, OffscreenParticleBatch, OffscreenPlan, OffscreenScenePanel,
        Overlay, Page, Projection, Renderer, Scene, View, from_wgpu_format,
    };
    use gemdota2_ui::{DocumentId, Ui, Viewport};
    use heatel::panorama::{Attribute, Layout, Panel as XmlPanel, StyleInclude, parse_css};
    use std::collections::BTreeMap;

    let native = native_harness();
    let size = [640_u32, 360];
    let vp = Viewport::new(size[0] as i32, size[1] as i32).expect("viewport");
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let page_format = from_wgpu_format(format).expect("page format");

    let render_ui_rgba = |css: &str,
                          root_children: Vec<XmlPanel>,
                          target_ids: &[&str],
                          scene_colors: &[[f32; 4]]|
     -> (Vec<u8>, Vec<[usize; 4]>, Vec<[u32; 4]>) {
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "ab.css".into(),
            }],
            root: Some(XmlPanel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: root_children,
                ..XmlPanel::default()
            }),
            ..Layout::default()
        };
        let sheet = parse_css(css).expect("parse css");
        let mut ui = Ui::from_styles(DocumentId::new(111).unwrap(), vp, layout, |_| {
            Ok(sheet.clone())
        })
        .expect("mount ui");
        ui.flush();
        let rects_px: Vec<[usize; 4]> = target_ids
            .iter()
            .map(|id| {
                let panel = ui.resolve(ui.root(), id).expect("target panel");
                let phys = vp.physical(ui.panel(panel).unwrap().geometry.bounds());
                [
                    (phys[0].raw() / 64).max(0) as usize,
                    (phys[1].raw() / 64).max(0) as usize,
                    ((phys[0].raw() + phys[2].raw()) / 64).max(0) as usize,
                    ((phys[1].raw() + phys[3].raw()) / 64).max(0) as usize,
                ]
            })
            .collect();
        let mut surface = UiSurface::new(&ui, Vec::new(), BTreeMap::new()).expect("surface");
        let detected = surface
            .refresh_with_offscreen(
                &ui,
                OffscreenAvailability {
                    blur: true,
                    scene_panel: !scene_colors.is_empty(),
                    particle_scene: false,
                },
            )
            .expect("refresh surface");
        let atlas_rects: Vec<[u32; 4]> = detected
            .scene_panels
            .iter()
            .map(|sp| sp.atlas_rect)
            .collect();

        let glyph_side = gemdota2_client::hud::GLYPH_ATLAS_SIDE;
        let glyph_bytes = vec![0u8; (glyph_side * glyph_side) as usize];
        let glyph_atlas = Page {
            size: [glyph_side; 2],
            display: [glyph_side; 2],
            layers: 1,
            mips: 1,
            format: PageFormat::R8Unorm,
            data: &glyph_bytes,
        };
        let blank_page = OwnedPage {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: vec![0, 0, 0, 0],
        };
        let mut overlay_pages = vec![glyph_atlas];
        for _ in 1..5 {
            overlay_pages.push(blank_page.as_page());
        }
        let scene = Scene {
            epoch: Epoch::new(0),
            first_sequence: 0,
            pages: &[],
            materials: &[],
            models: &[],
            fog_size: [1, 1],
            overlay: Some(Overlay {
                pages: &overlay_pages,
                capacity: 256,
            }),
        };
        let mut renderer = Renderer::new(
            native.device(),
            native.queue(),
            Config {
                format: page_format,
                size,
                shadow_size: 256,
                batching: Batching::Indirect,
                timestamps: false,
                max_bytes: 64 << 20,
            },
            &scene,
        )
        .expect("renderer");
        let limits = gemdota2_present::gpu::limits();
        let mut projection = Projection::new(&scene, &limits).expect("projection");
        let cut = FrameHeader {
            epoch: 0,
            sequence: 1,
            tick: 1,
            fraction: 0,
        };
        let mut deltas = Vec::new();
        projection
            .publish_with(
                cut,
                &[],
                surface.publication.changes(),
                &mut deltas,
                |batch| renderer.apply(batch),
            )
            .expect("publish overlay");

        let view = View {
            environment: None,
            sample: Sample::START,
            view_projection: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            light_projection: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            eye: [0; 3],
            light_direction: [0.0, 0.0, 1.0],
            sun: [1.0; 3],
            ambient: [0.2; 3],
            fog_bounds: [0.0, 0.0, 1.0, 1.0],
            fog_light: 1.0,
            exposure: 1.0,
        };
        let scene_panels = detected
            .scene_panels
            .iter()
            .enumerate()
            .map(|(i, sp)| OffscreenScenePanel {
                atlas_rect: sp.atlas_rect,
                view,
                instances: Vec::new(),
                static_slot_ranges: Vec::new(),
                clear_color: scene_colors
                    .get(i)
                    .copied()
                    .unwrap_or([0.15, 0.55, 0.95, 1.0]),
                smooth_edges: true,
                effect: OffscreenParticleBatch::default(),
            })
            .collect();
        let plan = OffscreenPlan {
            scene_atlas_size: None,
            blur: detected.blur,
            scene_panels,
            particle_scenes: Vec::new(),
        };
        let target = native.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("blur-ab-target"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
        renderer.set_offscreen(plan);
        renderer
            .draw_at(view, GameTime::from_micros(0), &target_view)
            .expect("render");
        let rgba = pollster::block_on(renderer.snapshot(&target))
            .expect("snapshot")
            .color;
        (rgba, rects_px, atlas_rects)
    };

    // 1. A/B Blur halo check: bright white box WITHOUT vs WITH blur: gaussian(12px).
    let box_child = || {
        vec![XmlPanel {
            kind: "Panel".into(),
            id: Some("Box".into()),
            ..XmlPanel::default()
        }]
    };
    let (rgba_off, box_rects, _) = render_ui_rgba(
        "#Root { width: 1920px; height: 1080px; }
         #Box { x: 600px; y: 300px; width: 300px; height: 300px; background-color: #ffffffff; }",
        box_child(),
        &["Box"],
        &[],
    );
    let box_rect = box_rects[0];
    let (rgba_on, _, _) = render_ui_rgba(
        "#Root { width: 1920px; height: 1080px; }
         #Box { x: 600px; y: 300px; width: 300px; height: 300px; background-color: #ffffffff; blur: gaussian(12px); }",
        box_child(),
        &["Box"],
        &[],
    );

    let ring_non_black = |rgba: &[u8]| -> (usize, f64) {
        let [x0, y0, x1, y1] = box_rect;
        let mut count = 0usize;
        let mut sum = 0.0_f64;
        let mut total = 0usize;
        // Sample halo band strictly OUTSIDE the box rect: 6px left and 6px right.
        for y in (y0 + 10)..(y1 - 10) {
            for x in (x0.saturating_sub(6)..x0.saturating_sub(1)).chain((x1 + 1)..(x1 + 6)) {
                let idx = (y * size[0] as usize + x) * 4;
                let luma = 0.2126 * f64::from(rgba[idx])
                    + 0.7152 * f64::from(rgba[idx + 1])
                    + 0.0722 * f64::from(rgba[idx + 2]);
                if rgba[idx] > 4 || rgba[idx + 1] > 4 || rgba[idx + 2] > 4 {
                    count += 1;
                }
                sum += luma;
                total += 1;
            }
        }
        (count, sum / total.max(1) as f64)
    };
    let (off_halo_px, off_halo_luma) = ring_non_black(&rgba_off);
    let (on_halo_px, on_halo_luma) = ring_non_black(&rgba_on);

    // 2. Portrait-before-blur single-isolated-frame check:
    // A fresh Renderer on Frame 1 blurs a container wrapping a <DOTAScenePanel> whose scene_panel
    // pass clears to bright blue [0.15, 0.55, 0.95, 1.0]. Because execute_scene_panels runs BEFORE
    // execute_blur, the single isolated frame MUST produce visible blue-dominant pixels inside the panel!
    let (rgba_portrait, p_rects, _) = render_ui_rgba(
        "#Root { width: 1920px; height: 1080px; }
         #PortraitWrap { x: 450px; y: 240px; width: 360px; height: 360px; blur: gaussian(6px); }
         #portraitHUD { width: 360px; height: 360px; }",
        vec![XmlPanel {
            kind: "Panel".into(),
            id: Some("PortraitWrap".into()),
            children: vec![XmlPanel {
                kind: "DOTAScenePanel".into(),
                id: Some("portraitHUD".into()),
                attributes: vec![Attribute {
                    name: "unit".into(),
                    value: "hero".into(),
                }],
                ..XmlPanel::default()
            }],
            ..XmlPanel::default()
        }],
        &["PortraitWrap"],
        &[[0.15, 0.55, 0.95, 1.0]],
    );
    let p_rect = p_rects[0];
    let mut blue_dominant_px = 0usize;
    for y in (p_rect[1] + 20)..(p_rect[3] - 20) {
        for x in (p_rect[0] + 20)..(p_rect[2] - 20) {
            let idx = (y * size[0] as usize + x) * 4;
            let (r, g, b) = (
                rgba_portrait[idx],
                rgba_portrait[idx + 1],
                rgba_portrait[idx + 2],
            );
            if b > 120 && b > r + 40 && g > r {
                blue_dominant_px += 1;
            }
        }
    }

    // 3. Multi-panel <DOTAScenePanel> dynamic atlas check:
    // Two distinct <DOTAScenePanel> panels in one frame (one unit preview + one map backdrop)
    // must pack into disjoint atlas rects and composite distinct colors simultaneously!
    let (rgba_multi, multi_rects, multi_atlas) = render_ui_rgba(
        "#Root { width: 1920px; height: 1080px; }
         #SceneA { x: 180px; y: 240px; width: 360px; height: 360px; }
         #SceneB { x: 960px; y: 240px; width: 480px; height: 360px; }",
        vec![
            XmlPanel {
                kind: "DOTAScenePanel".into(),
                id: Some("SceneA".into()),
                attributes: vec![Attribute {
                    name: "unit".into(),
                    value: "hero_preview".into(),
                }],
                ..XmlPanel::default()
            },
            XmlPanel {
                kind: "DOTAScenePanel".into(),
                id: Some("SceneB".into()),
                attributes: vec![Attribute {
                    name: "map".into(),
                    value: "backgrounds/pregame_phase".into(),
                }],
                ..XmlPanel::default()
            },
        ],
        &["SceneA", "SceneB"],
        &[[0.9, 0.15, 0.15, 1.0], [0.15, 0.55, 0.95, 1.0]],
    );
    let rects_disjoint = multi_atlas.len() == 2 && {
        let a = multi_atlas[0];
        let b = multi_atlas[1];
        a[0] + a[2] <= b[0] || b[0] + b[2] <= a[0] || a[1] + a[3] <= b[1] || b[1] + b[3] <= a[1]
    };
    let count_dominant = |rgba: &[u8], rect: [usize; 4], want_red: bool| -> usize {
        let mut n = 0usize;
        for y in (rect[1] + 20)..(rect[3] - 20) {
            for x in (rect[0] + 20)..(rect[2] - 20) {
                let idx = (y * size[0] as usize + x) * 4;
                let (r, g, b) = (rgba[idx], rgba[idx + 1], rgba[idx + 2]);
                if want_red {
                    if r > 140 && r > b + 60 && r > g + 60 {
                        n += 1;
                    }
                } else if b > 140 && b > r + 60 && g > r {
                    n += 1;
                }
            }
        }
        n
    };
    let red_panel_px = count_dominant(&rgba_multi, multi_rects[0], true);
    let blue_panel_px = count_dominant(&rgba_multi, multi_rects[1], false);

    expect(
        (
            off_halo_px == 0,
            off_halo_luma < 0.5,
            on_halo_px > 200,
            on_halo_luma > 10.0,
            blue_dominant_px > 1000,
            rects_disjoint,
            red_panel_px > 1000,
            blue_panel_px > 1000,
        ),
        Expected::contract(
            "A/B blur emits zero pixels outside panel rect when off, bright Gaussian halo outside rect when on, executes scene_panels before blur on frame 1, and packs/renders two distinct DOTAScenePanels into disjoint atlas regions in one frame",
            (true, true, true, true, true, true, true, true),
        ),
    );
}

#[test]
fn menu_dashboard_settings_and_hero_pick_captures() {
    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();
    for id in [
        "menu_dashboard_home_play_replays",
        "menu_dashboard_popup_blur",
        "menu_settings_video_and_hotkeys",
        "menu_settings_options",
        "menu_settings_audio",
        "menu_settings_over_hud",
        "menu_hero_pick_and_draft",
    ] {
        let tc = cases::find_case(id).expect("menu capture case registered");
        let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
        let cap = assert_repeat_deterministic(native, &spec)
            .expect("menu/settings/pick capture must be bitwise repeat-deterministic");
        eprintln!(
            "MENU_CAPTURE {id}: quads={} texts={} complex_clips={} clip_fallbacks={} blur_regions={} scene_panels={} clamped={}",
            cap.ui.quad_count,
            cap.ui.text_count,
            cap.ui.complex_clips,
            cap.ui.complex_clip_fallbacks,
            cap.ui.blur_regions.len(),
            cap.ui.scene_panel_regions.len(),
            cap.ui.clamped_frames
        );
        let errs = tc.verify(&cap);
        expect(
            errs,
            Expected::contract(
                "Dashboard/Settings/HeroPick capture satisfies all structural invariants and clamped_frames == 0",
                Vec::new(),
            ),
        );
        if let Some(out) = capture_out_dir() {
            save_capture_pair(&out.join("single"), tc.id, &cap).expect("save capture pair");
        }
    }

    // Regression check: late pack shard arrival propagates newly resident texture dimensions into
    // already-mounted Menu/Settings UI surfaces without remounting.
    let cache = gemdota2_assets::Cache::new(&fx.pack_dir);
    let pack = cache.open_current().expect("open capture pack store");
    let pack = std::sync::Arc::new(pack);
    let mut clock = gemdota2_engine::api::Clock::new(gemdota2_testkit::Manual::default());
    let t0 = clock.now().expect("t0");
    let mut cpu_client =
        gemdota2_client::Client::new(gemdota2_feed::Match::network(), t0, cases::DEFAULT_VIEWPORT);
    let epoch = cpu_client
        .mount_pack(t0, std::sync::Arc::clone(&pack))
        .expect("mount pack");
    let probe_path = "panorama/images/textures/playtabbg_bots_psd.vtex_c";
    let probe_link =
        gemdota2_assets::Link::<gemdota2_assets::Texture>::interface_texture(probe_path)
            .expect("probe texture link");
    let probe_key = pack.key(probe_link).expect("probe texture in pack");
    let probe_req = pack
        .request(probe_key, epoch)
        .expect("probe texture shard request");
    let mut held_back = None;
    for req in pack.requests(epoch) {
        if req == probe_req {
            held_back = Some(req);
            continue;
        }
        let completion = cache.load(&pack, req).expect("load shard");
        cpu_client
            .on_pack_ready(t0, completion)
            .expect("deliver shard");
    }
    cpu_client.open_settings(true);
    cpu_client.hydrate_pack(t0);
    // Once the held-back texture shard arrives, hydrate_pack must populate image_dimensions on
    // Dashboard & Settings and produce cover-cropped non-full UVs on all 4 .QueuePortrait panels.
    let late_req = held_back.expect("held back texture shard");
    let late_completion = cache.load(&pack, late_req).expect("load late shard");
    clock.port_mut().nanos += 16_000_000;
    let t1 = clock.now().expect("t1");
    cpu_client
        .on_pack_ready(t1, late_completion)
        .expect("deliver late shard");
    cpu_client.hydrate_pack(t1);
    let dash_ui = cpu_client
        .base_ui()
        .expect("Dashboard mounted after late shard");
    expect(
        dash_ui.image_dimensions(probe_path),
        Expected::contract(
            "Dashboard UI received playtabbg_bots_psd.vtex display dimensions after late shard",
            Some([595, 992]),
        ),
    );
    let list = dash_ui.draw_list();
    let cropped_portraits = dash_ui
        .panels()
        .iter()
        .filter(|p| p.geometry.visible && p.classes.iter().any(|c| c == "QueuePortrait"))
        .filter(|p| {
            list.quads().iter().any(|q| {
                q.panel == p.id
                    && matches!(q.source, gemdota2_ui::draw::Source::Image(_))
                    && q.uv_q16 != [0, 0, 65_536, 65_536]
            })
        })
        .count();
    expect(
        cropped_portraits,
        Expected::contract(
            "all 4 Dashboard .QueuePortrait panels compute non-stretched cover UVs after hydration",
            4,
        ),
    );
    let settings_ui = cpu_client
        .active_ui()
        .expect("Settings modal mounted after late shard");
    expect(
        settings_ui
            .image_dimensions("panorama/images/control_icons/24px/settings.vsvg")
            .is_some()
            || settings_ui
                .image_dimensions("panorama/images/control_icons/x_close_grey_psd.vtex")
                .is_some()
            || !settings_ui.stock_image_paths().is_empty(),
        Expected::contract("Settings UI hydrated stock image paths & dimensions", true),
    );
}

#[test]
fn playable_demo_selection_rings_bars_and_auto_attack_projectiles() {
    let native = native_harness();
    let fx = fixture(native);
    let pack_playable = playable_showcase_pack_dir(native);
    let _gpu = super::gpu_permit();
    let review_cases = [
        cases::demo_hero_sf_spawn_case(),
        cases::demo_hero_cheat_panel_case(),
        cases::selection_rings_and_bars_case(),
        cases::auto_attack_projectiles_live_case(),
        cases::death_animation_corpse_live_case(),
        cases::loading_shader_progress_bar_case(),
    ];
    let mut failures = Vec::new();
    let mut proj_frac0_hashes: Option<(String, String)> = None;
    for tc in review_cases {
        let spec = tc.build_spec(&fx.replay_path, pack_playable);
        let cap = assert_repeat_deterministic(native, &spec)
            .unwrap_or_else(|e| panic!("{} repeat determinism failed: {e}", tc.id));
        eprintln!(
            "PLAYABLE_CAPTURE {}: units={} drawn={} particles={} sel_fx={} proj_fx={} proj_src={:?} hud_quads={} overlay_quads={} clamped={}",
            tc.id,
            cap.world.units.len(),
            cap.world.units.iter().filter(|u| u.drawn).count(),
            cap.gpu.particle_count,
            cap.gpu.active_selection_effects,
            cap.gpu.active_projectile_effects,
            cap.world.auto_attack_projectile_sources,
            cap.ui.quad_count,
            cap.ui.world_overlay_quad_count,
            cap.ui.clamped_frames
        );
        if tc.id == "auto_attack_projectiles_live" {
            proj_frac0_hashes = Some((
                cap.gpu.particles_blake3.clone(),
                cap.image.rgba_blake3.clone(),
            ));
        }
        if let Some(out) = capture_out_dir() {
            save_capture_pair(&out.join("single"), tc.id, &cap).expect("save capture pair");
        }
        for err in tc.verify(&cap) {
            failures.push(format!("{}: {err}", tc.id));
        }
    }
    // Verify non-zero sub-tick interpolation (`fraction_q16 = 32768` = 0.5) advances GPU
    // projectile, unit, ring, and overhead bar positions smoothly and repeat-deterministically.
    let proj_tc = cases::auto_attack_projectiles_live_case();
    let mut mid_spec = proj_tc.build_spec(&fx.replay_path, pack_playable);
    mid_spec.id = "auto_attack_projectiles_live_half_tick".to_owned();
    mid_spec.fraction_q16 = 32768;
    let cap_half = assert_repeat_deterministic(native, &mid_spec)
        .unwrap_or_else(|e| panic!("auto_attack_projectiles_live_half_tick failed: {e}"));
    for err in proj_tc.verify(&cap_half) {
        failures.push(format!("auto_attack_projectiles_live_half_tick: {err}"));
    }
    if let Some((p0, r0)) = proj_frac0_hashes {
        if cap_half.gpu.particles_blake3 == p0 {
            failures.push(
                "fraction_q16=32768 must interpolate auto-attack projectile particle positions on GPU"
                    .into(),
            );
        }
        if cap_half.image.rgba_blake3 == r0 {
            failures.push(
                "fraction_q16=32768 must produce distinct interpolated frame pixels vs fraction_q16=0"
                    .into(),
            );
        }
    }
    // Mandatory temporal ring persistence test: verify steady `selected_ring.vpcf` keeps >= 144
    // live rope vertices AND visible pale ground ring pixels at t = 0.1 s, 1.0 s, AND 5.0 s!
    let demo_tc = cases::demo_hero_sf_spawn_case();
    for (label, steps) in [("0p1s", 3_u32), ("1p0s", 30_u32), ("5p0s", 150_u32)] {
        let mut spec = demo_tc.build_spec(&fx.replay_path, pack_playable);
        spec.id = format!("demo_hero_sf_ring_{label}");
        spec.scene = gemdota2_present::capture::CaptureScene::HeroDemo {
            hero_id: dotaoss_proto::HeroId::SHADOW_FIEND.0,
            steps,
        };
        let cap = native
            .capture(&spec)
            .unwrap_or_else(|e| panic!("{} failed: {e}", spec.id));
        if let Some(out) = capture_out_dir()
            && steps == 150
        {
            save_capture_pair(&out.join("single"), "demo_hero_sf_ring_5p0s", &cap)
                .expect("save 5s ring capture");
        }
        // Sample background ground median to the left of SF and count bright pale ring pixels in
        // the ground annulus around SF's feet (center of 1280x720 viewport).
        let [w, _h] = cap.meta.viewport;
        let px_luma = |x: u32, y: u32| -> f32 {
            let idx = ((y * w + x) * 4) as usize;
            let [r, g, b] = [cap.rgba8[idx], cap.rgba8[idx + 1], cap.rgba8[idx + 2]];
            0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)
        };
        let mut bg_lumas = Vec::new();
        for y in 360..410 {
            for x in 490..540 {
                bg_lumas.push(px_luma(x, y));
            }
        }
        bg_lumas.sort_by(f32::total_cmp);
        let bg_median = bg_lumas[bg_lumas.len() / 2];
        let mut bright_ring_px = 0usize;
        for y in 340..420 {
            for x in 590..690 {
                let idx = ((y * w + x) * 4) as usize;
                let [r, g, b] = [cap.rgba8[idx], cap.rgba8[idx + 1], cap.rgba8[idx + 2]];
                let luma = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
                // Selected steady ring is pale white/neutral (all RGB channels lifted above ground).
                let neutral = r.abs_diff(g) <= 45 && g.abs_diff(b) <= 45;
                if luma > bg_median + 25.0 && neutral {
                    bright_ring_px += 1;
                }
            }
        }
        eprintln!(
            "RING_PERSIST {}: steps={} particles={} sel_fx={} bg_median={:.1} bright_ring_px={}",
            label,
            steps,
            cap.gpu.particle_count,
            cap.gpu.active_selection_effects,
            bg_median,
            bright_ring_px
        );
        if cap.gpu.active_selection_effects == 0 || cap.gpu.particle_count < 144 {
            failures.push(format!(
                "ring persistence {label}: expected >= 144 steady rope particles, got sel_fx={} particles={}",
                cap.gpu.active_selection_effects, cap.gpu.particle_count
            ));
        }
        if bright_ring_px < 20 {
            failures.push(format!(
                "ring persistence {label}: expected >= 20 visible pale ground ring pixels around SF's feet (bg_median={bg_median:.1}), got {bright_ring_px}"
            ));
        }
    }

    // Also verify hovering a Dire tower (even under Radiant FoW) draws visible red ring pixels!
    {
        let mut clock = gemdota2_engine::api::Clock::new(gemdota2_testkit::Manual::default());
        clock.port_mut().nanos = 1_000_000_000;
        let t0 = clock.now().expect("t0");
        let size = cases::DEFAULT_VIEWPORT;
        let mut p = gemdota2_present::Presenter::new(gemdota2_feed::Match::network(), t0, size);
        native
            .mount_pack_cached(p.client_mut(), t0, pack_playable)
            .expect("mount pack");
        p.attach_render_device(
            native.render_device(),
            wgpu::TextureFormat::Rgba8UnormSrgb,
            size,
            gemdota2_render::Batching::Indirect,
        )
        .expect("attach gpu");
        p.launch_demo(t0, HeroId::SHADOW_FIEND)
            .expect("launch demo");
        p.hydrate_pack(t0);
        let step_render = |p: &mut gemdota2_present::Presenter,
                           clock: &mut gemdota2_engine::api::Clock<gemdota2_testkit::Manual>,
                           n: usize|
         -> Vec<u8> {
            let mut last = Vec::new();
            for _ in 0..n {
                clock.port_mut().nanos += 33_333_334;
                let t = clock.now().expect("t");
                last = gemdota2_testkit::capture::render_and_readback(
                    native.device(),
                    native.queue(),
                    p,
                    t,
                    size,
                    wgpu::TextureFormat::Rgba8UnormSrgb,
                )
                .expect("render");
            }
            last
        };
        for _ in 0..64 {
            let _ = step_render(&mut p, &mut clock, 1);
            if p.phase() == Phase::Playing && p.last_world_upload_stats().is_some() {
                break;
            }
        }
        let _ = step_render(&mut p, &mut clock, 10);
        let t_find = clock.now().expect("t_find");
        let dire_tower = p
            .match_snapshot(t_find)
            .frame
            .as_ref()
            .expect("frame")
            .units()
            .find(|u| {
                let o = u.observation();
                o.kind == UnitKind::Tower && o.team == Team::Dire
            })
            .expect("Dire tower in demo")
            .observation()
            .pos;
        p.focus_point(t_find, dire_tower);
        p.on_event(
            t_find,
            gemdota2_client::HostEvent::Pointer {
                source: gemdota2_ui::Pointer::Mouse,
                gesture: gemdota2_engine::api::Gesture::Move,
                pixel: [40, 360],
                shift: false,
            },
        )
        .expect("park pointer");
        let base_px = step_render(&mut p, &mut clock, 10);
        let fx_before = p.active_selection_effect_count();
        let t_proj = clock.now().expect("t_proj");
        let hover_px = {
            let c = p.client();
            let hero = c
                .session()
                .snapshot(t_proj)
                .frame
                .as_ref()
                .and_then(|f| f.hero(dotaoss_proto::SlotId::of::<0>()))
                .map(|h| h.observation().pos);
            let cam = c
                .camera()
                .camera(t_proj, size, c.terrain(), hero)
                .expect("cam");
            let z = c.terrain().height_at(dire_tower);
            let ([sx, sy], _) = cam
                .project_screen_q6([
                    i64::from(dire_tower.x.raw),
                    i64::from(dire_tower.y.raw),
                    i64::from(z.raw) + (120_i64 << 16),
                ])
                .expect("project dire tower");
            [(sx / 64) as u32, (sy / 64) as u32]
        };
        p.on_event(
            t_proj,
            gemdota2_client::HostEvent::Pointer {
                source: gemdota2_ui::Pointer::Mouse,
                gesture: gemdota2_engine::api::Gesture::Move,
                pixel: hover_px,
                shift: false,
            },
        )
        .expect("hover dire tower");
        let hov_px = step_render(&mut p, &mut clock, 12);
        let fx_after = p.active_selection_effect_count();
        let mut red_ring_px = 0usize;
        for i in (0..hov_px.len()).step_by(4) {
            let diff: i32 = (0..3)
                .map(|k| (i32::from(hov_px[i + k]) - i32::from(base_px[i + k])).abs())
                .sum();
            let r = i32::from(hov_px[i]);
            let g = i32::from(hov_px[i + 1]);
            let b = i32::from(hov_px[i + 2]);
            if diff > 80 && r - g.max(b) > 70 {
                red_ring_px += 1;
            }
        }
        eprintln!("DIRE_TOWER_HOVER: sel_fx={fx_before}->{fx_after} red_ring_px={red_ring_px}");
        if fx_after <= fx_before || red_ring_px < 40 {
            failures.push(format!(
                "dire tower hover ring under FoW: expected sel_fx increase and >= 40 red ring pixels, got sel_fx={fx_before}->{fx_after} red_ring_px={red_ring_px}"
            ));
        }
    }

    expect(
        failures,
        Expected::contract(
            "demo_hero_sf_spawn, selection_rings_and_bars, auto_attack_projectiles_live, half-tick interpolation, 0.1s/1.0s/5.0s steady ring persistence, and Dire tower hover ring pass all checks",
            Vec::new(),
        ),
    );
}

/// Counting palettes and instances cannot tell a drawn corpse from a sunken, transparent or
/// off-screen one, so compare the ground where the hero fell with and without the body.
#[test]
fn hero_corpse_shows_on_screen_while_falling_and_at_rest() {
    let native = native_harness();
    let pack = playable_showcase_pack_dir(native);
    let _gpu = super::gpu_permit();
    let mut failures = Vec::new();
    for (stage, post_death_steps) in [("falling", 20), ("at rest", 75)] {
        let captures = native
            .capture_batch(&cases::corpse_and_reference_specs(pack, post_death_steps))
            .expect("capture a corpse and the same instant without it");
        let [corpse, reference] = &captures[..] else {
            panic!("expected two captures, got {}", captures.len());
        };
        if let Some(out) = capture_out_dir() {
            for (capture, suffix) in [(corpse, "body"), (reference, "reference")] {
                let name = format!("corpse_on_screen_{post_death_steps}_{suffix}");
                save_capture_pair(&out.join("single"), &name, capture).expect("save capture pair");
            }
        }
        failures.extend(
            cases::verify_corpse_on_screen(corpse, reference)
                .into_iter()
                .map(|err| format!("{stage}: {err}")),
        );
    }
    expect(
        failures,
        Expected::contract(
            "a fallen hero's body covers the ground where it fell, during and after the fall",
            Vec::new(),
        ),
    );
}

#[test]
fn menu_heroes_grid_and_showcase_captures() {
    let native = native_harness();
    let fx = fixture(native);
    let pack_playable = playable_showcase_pack_dir(native);
    let pack_5v5 = five_v_five_pack_dir(native);
    let _gpu = super::gpu_permit();

    let grid_tc = cases::find_case("menu_heroes_grid_and_filters").expect("grid case");
    let sf_tc = cases::hero_showcase_sf_case();
    let cm_tc = cases::hero_showcase_cm_case();
    let pudge_tc = cases::hero_showcase_pudge_case();

    for (tc, pack) in [
        (*grid_tc, fx.pack_dir.as_path()),
        (sf_tc, pack_playable.as_path()),
        (cm_tc, pack_5v5.as_path()),
        (pudge_tc, pack_5v5.as_path()),
    ] {
        let spec = tc.build_spec(&fx.replay_path, pack);
        let cap = assert_repeat_deterministic(native, &spec)
            .unwrap_or_else(|e| panic!("{} repeat determinism failed: {e}", tc.id));
        eprintln!(
            "SHOWCASE_CAPTURE {}: quads={} texts={} scene_panels={:?} tooltip={:?}",
            tc.id,
            cap.ui.quad_count,
            cap.ui.text_count,
            cap.ui.scene_panel_regions,
            cap.ui.active_tooltip.as_ref().and_then(|t| t.title.clone()),
        );
        if let Some(out) = capture_out_dir() {
            save_capture_pair(&out.join("single"), tc.id, &cap).expect("save showcase capture");
        }
        let errs = tc.verify(&cap);
        expect(
            errs,
            Expected::contract(
                "stock DOTAHeroesPage & DOTAHeroPageNewV2 hero showcase satisfy all visual/layout/3D/tooltip contracts",
                Vec::new(),
            ),
        );
    }

    // End-to-end interactive flow: open Heroes grid -> filter -> open Shadow Fiend showcase ->
    // toggle About tab -> click DemoHeroStartButton -> verify Demo Hero launches cleanly!
    let mut clock = gemdota2_engine::api::Clock::new(gemdota2_testkit::Manual::default());
    let mut at = clock.now().expect("t0");
    let mut client =
        gemdota2_client::Client::new(gemdota2_feed::Match::network(), at, cases::DEFAULT_VIEWPORT);
    native
        .mount_pack_cached(&mut client, at, pack_playable)
        .expect("mount playable pack");
    let _ = client.prepare_frame(at).expect("initial dashboard frame");

    let click_panel = |client: &mut gemdota2_client::Client,
                       at: &mut gemdota2_engine::api::Instant,
                       path: &[&str]| {
        let ui = client.active_ui().expect("active dashboard UI");
        let mut cursor = ui.root();
        for seg in path {
            cursor = ui
                .resolve(cursor, seg)
                .unwrap_or_else(|e| panic!("resolve {path:?} at {seg}: {e:?}"));
        }
        let bounds = ui.panel(cursor).expect("panel").geometry.bounds();
        let phys = ui.viewport().physical(bounds);
        let cx = (phys[0].raw() + phys[2].raw() / 2) / 64;
        let cy = (phys[1].raw() + phys[3].raw() / 2) / 64;
        let px = [cx.max(0) as u32, cy.max(0) as u32];
        client
            .on_pointer(
                *at,
                gemdota2_ui::Pointer::Mouse,
                gemdota2_engine::api::Gesture::Down,
                px,
                false,
            )
            .expect("pointer down");
        client
            .on_pointer(
                *at,
                gemdota2_ui::Pointer::Mouse,
                gemdota2_engine::api::Gesture::Up,
                px,
                false,
            )
            .expect("pointer up");
        let _ = client.prepare_frame(*at).expect("frame at click");
        // Half a second of frames: one page goes, the next one comes, and its tabs come after it.
        for _ in 0..30 {
            *at = at
                .after(gemdota2_engine::api::Duration::from_nanos(16_666_667))
                .expect("advance clock");
            let _ = client.prepare_frame(*at).expect("frame after click");
        }
    };

    // 1. Open Heroes grid, verify every attribute column is sorted alphabetically by localized
    //    hero display name (Strength starts Alchemist, Axe, Bristleback), and check Carry filter.
    click_panel(&mut client, &mut at, &["TopBarHeroes"]);
    {
        let ui = client.active_ui().expect("active dashboard UI");
        let grid = ui.resolve(ui.root(), "HeroGrid").expect("HeroGrid");
        let locale = ui.locale();
        let hero_kits = gemdota2_testkit::all_hero_kits();
        for (cat_id, expected_prefix) in [
            (
                "CategoryStrength",
                &[HeroId::ALCHEMIST, HeroId::AXE, HeroId::BRISTLEBACK][..],
            ),
            ("CategoryAgility", &[][..]),
            ("CategoryIntelligence", &[][..]),
            ("CategoryAll", &[][..]),
        ] {
            let cat = ui.resolve(grid, cat_id).expect(cat_id);
            let list = ui.resolve(cat, "HeroList").expect("HeroList");
            let mut cards: Vec<(u32, HeroId, String)> = ui
                .panels()
                .iter()
                .filter(|p| p.parent == Some(list))
                .filter_map(|p| {
                    let raw = p
                        .name
                        .as_deref()?
                        .strip_prefix("Card")?
                        .parse::<u32>()
                        .ok()?;
                    let hero = hero_kits.iter().find(|h| u32::from(h.id.0) + 1 == raw)?;
                    let label = locale
                        .token(hero.key)
                        .ok()
                        .and_then(|tok| locale.get(&tok))
                        .unwrap_or(hero.key)
                        .to_lowercase();
                    Some((p.ordinal, hero.id, label))
                })
                .collect();
            cards.sort_by_key(|(ord, _, _)| *ord);
            if cards.is_empty() {
                panic!("{cat_id} HeroList rendered zero hero cards");
            }
            for win in cards.windows(2) {
                if win[0].2 > win[1].2 {
                    panic!(
                        "{cat_id} HeroList is not sorted alphabetically: {:?} precedes {:?}",
                        win[0], win[1]
                    );
                }
            }
            if !expected_prefix.is_empty() {
                let actual: Vec<HeroId> = cards
                    .iter()
                    .take(expected_prefix.len())
                    .map(|c| c.1)
                    .collect();
                if actual.as_slice() != expected_prefix {
                    panic!(
                        "{cat_id} HeroList prefix mismatch: expected {expected_prefix:?}, got {actual:?}"
                    );
                }
            }
        }
    }
    click_panel(&mut client, &mut at, &["HeroGrid", "CarryButton"]);
    if !client
        .menu_active_hero_filters()
        .contains(&gemdota2_ui::menu::HeroFilter::Carry)
    {
        panic!("Carry filter must toggle on when clicking CarryButton");
    }
    click_panel(&mut client, &mut at, &["HeroGrid", "CarryButton"]);
    if !client.menu_active_hero_filters().is_empty() {
        panic!("Carry filter must toggle off on second click");
    }

    // 2. Open Shadow Fiend showcase, verify Prev/Next follows stock global alphabetical hero
    //    order (`SHADOW DEMON` <- `SHADOW FIEND` -> `SHADOW SHAMAN`, matching real Dota 7029),
    //    check About tab, return to Loadout, and launch Demo Hero as Shadow Fiend!
    let sf_card = gemdota2_testkit::hero_card(HeroId::SHADOW_FIEND);
    click_panel(&mut client, &mut at, &["HeroGrid", &sf_card]);
    if client.selected_dashboard_hero_id() != Some(HeroId::SHADOW_FIEND) {
        panic!(
            "expected selected dashboard hero SHADOW_FIEND, got {:?}",
            client.selected_dashboard_hero_id()
        );
    }
    click_panel(&mut client, &mut at, &["HeroesSecondaryNav", "NextHero"]);
    let next_hero = client
        .selected_dashboard_hero_id()
        .expect("NextHero keeps showcase open");
    if next_hero != HeroId::SHADOW_SHAMAN {
        panic!(
            "NextHero after SHADOW_FIEND must follow stock global alphabetical order (expected SHADOW_SHAMAN, got {next_hero:?})"
        );
    }
    click_panel(
        &mut client,
        &mut at,
        &["HeroesSecondaryNav", "PreviousHero"],
    );
    if client.selected_dashboard_hero_id() != Some(HeroId::SHADOW_FIEND) {
        panic!(
            "PreviousHero must return to SHADOW_FIEND, got {:?}",
            client.selected_dashboard_hero_id()
        );
    }
    click_panel(
        &mut client,
        &mut at,
        &["HeroesSecondaryNav", "PreviousHero"],
    );
    if client.selected_dashboard_hero_id() != Some(HeroId::SHADOW_DEMON) {
        panic!(
            "PreviousHero before SHADOW_FIEND must be SHADOW_DEMON, got {:?}",
            client.selected_dashboard_hero_id()
        );
    }
    click_panel(&mut client, &mut at, &["HeroesSecondaryNav", "NextHero"]);
    if client.selected_dashboard_hero_id() != Some(HeroId::SHADOW_FIEND) {
        panic!(
            "NextHero must return to SHADOW_FIEND, got {:?}",
            client.selected_dashboard_hero_id()
        );
    }
    click_panel(&mut client, &mut at, &["HeroesSecondaryNav", "HeroesAbout"]);
    {
        let ui = client.active_ui().expect("active UI on About tab");
        let about = ui
            .resolve(ui.root(), "AboutTabContents")
            .expect("AboutTabContents");
        if !ui.panel(about).expect("about panel").geometry.visible {
            panic!("AboutTabContents must become visible on HeroesAbout click");
        }
    }
    click_panel(
        &mut client,
        &mut at,
        &["HeroesSecondaryNav", "HeroesLoadout"],
    );
    click_panel(
        &mut client,
        &mut at,
        &["HeroShowcasePage", "DemoHeroStartButton"],
    );
    let mut spawned_sf = false;
    for _ in 0..90 {
        let _ = client.prepare_frame(at).expect("advance demo launch");
        if client.phase() == Phase::Playing
            && client.world_view(at).is_some_and(|view| {
                view.units.iter().any(|u| {
                    u.kind == dotaoss_proto::UnitKind::Hero && u.hero == Some(HeroId::SHADOW_FIEND)
                })
            })
        {
            spawned_sf = true;
            break;
        }
        at = at
            .after(gemdota2_engine::api::Duration::from_nanos(33_333_334))
            .expect("advance demo clock");
    }
    if !spawned_sf {
        let heroes: Vec<_> = client
            .world_view(at)
            .map(|v| {
                v.units
                    .iter()
                    .filter(|u| u.kind == dotaoss_proto::UnitKind::Hero)
                    .map(|u| u.hero)
                    .collect()
            })
            .unwrap_or_default();
        panic!(
            "clicking DemoHeroStartButton on DOTAHeroPageNewV2 must launch Hero Demo as SHADOW_FIEND, got phase={:?} heroes={heroes:?}",
            client.phase()
        );
    }
}

#[test]
fn hidpi_4k_menu_and_match_hud_captures() {
    let native = native_harness();
    let fx = fixture(native);
    let _gpu = super::gpu_permit();

    let mut canonical_dashboard_4k: Option<Vec<u8>> = None;
    for tc in [
        cases::menu_dashboard_1080p_case(),
        cases::menu_dashboard_4k_case(),
        cases::hud_match_1080p_case(),
        cases::hud_match_4k_case(),
    ] {
        let spec = tc.build_spec(&fx.replay_path, &fx.pack_dir);
        let cap = assert_repeat_deterministic(native, &spec)
            .unwrap_or_else(|e| panic!("{} repeat determinism failed: {e}", tc.id));
        if tc.id == "menu_dashboard_4k" {
            canonical_dashboard_4k = Some(cap.rgba8.clone());
        }
        if let Some(out) = capture_out_dir() {
            save_capture_pair(&out.join("single"), tc.id, &cap).expect("save hidpi capture");
        }
        eprintln!(
            "HIDPI_CAPTURE {}: viewport={:?} glyph_atlas={}x{} used_rows={} glyphs={} overflows={} ui_fx_rows={} clamped={}",
            tc.id,
            cap.meta.viewport,
            cap.ui.glyph_atlas_side,
            cap.ui.glyph_atlas_side,
            cap.ui.glyph_atlas_used_rows,
            cap.ui.glyph_atlas_glyph_count,
            cap.ui.glyph_atlas_overflows,
            cap.ui.offscreen_particle_scene_rows,
            cap.ui.clamped_frames,
        );
        let errs = tc.verify(&cap);
        expect(
            errs,
            Expected::contract(
                "1080p and 4K HiDPI menu/HUD renders satisfy glyph atlas, text bounds, and zero-clipping contracts",
                Vec::new(),
            ),
        );
    }

    // Live GPU Presenter resize E2E: 1280x720 (1024px) -> 3840x2160 (2048px) -> 1280x720 (1024px),
    // exercising `Renderer::resize_overlay_glyph_atlas` / `Paint::replace_glyph_atlas` and reading
    // back rendered glyph pixels inside `TopBarHeroes` at every viewport!
    let make_target = |vp: [u32; 2], label: &str| {
        native.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: vp[0],
                height: vp[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    };
    let count_bright_glyph_px = |rgba: &[u8], vp: [u32; 2], rect: [u32; 4]| -> (usize, u8) {
        let mut bright = 0usize;
        let mut max_luma = 0u8;
        let x0 = rect[0].min(vp[0]);
        let y0 = rect[1].min(vp[1]);
        let x1 = rect[0].saturating_add(rect[2]).min(vp[0]);
        let y1 = rect[1].saturating_add(rect[3]).min(vp[1]);
        for y in y0..y1 {
            for x in x0..x1 {
                let off = ((y * vp[0] + x) * 4) as usize;
                let luma = ((u16::from(rgba[off]) * 54
                    + u16::from(rgba[off + 1]) * 183
                    + u16::from(rgba[off + 2]) * 19)
                    >> 8) as u8;
                max_luma = max_luma.max(luma);
                if luma >= 140 {
                    bright += 1;
                }
            }
        }
        (bright, max_luma)
    };
    let panel_rect = |presenter: &gemdota2_present::Presenter, name: &str| -> [u32; 4] {
        let ui = presenter.client().active_ui().expect("active dashboard UI");
        let id = ui.resolve(ui.root(), name).expect(name);
        let phys = ui
            .viewport()
            .physical(ui.panel(id).expect(name).geometry.bounds());
        phys.map(|v| (v.raw() / 64).max(0) as u32)
    };

    let mut clock = gemdota2_engine::api::Clock::new(gemdota2_testkit::Manual::default());
    let mut at = clock.now().expect("t0");
    let start = at;
    let started_with = |size: [u32; 2]| {
        let mut presenter =
            gemdota2_present::Presenter::new(gemdota2_feed::Match::network(), start, size);
        native
            .mount_pack_cached(presenter.client_mut(), start, &fx.pack_dir)
            .expect("mount pack on live-resize Presenter");
        presenter.hydrate_pack(start);
        presenter
            .attach_render_device(
                native.render_device(),
                wgpu::TextureFormat::Rgba8UnormSrgb,
                size,
                gemdota2_render::Batching::Indirect,
            )
            .expect("attach Vulkan GPU for live-resize capture");
        presenter
    };
    let mut presenter = started_with([1280, 720]);

    // Stage 1: 720p (1024px glyph atlas).
    let target_720 = make_target([1280, 720], "live-resize-720p");
    let view_720 = target_720.create_view(&wgpu::TextureViewDescriptor::default());
    presenter
        .present(at, &view_720)
        .expect("present 720p baseline");
    let snap_720 = pollster::block_on(presenter.snapshot(&target_720)).expect("readback 720p");
    let (stats_720, ovf_720) = presenter
        .active_glyph_atlas_stats()
        .expect("glyph stats 720p");
    let (px_720, luma_720) = count_bright_glyph_px(
        &snap_720.color,
        [1280, 720],
        panel_rect(&presenter, "QueueActionLabel0"),
    );
    if stats_720.side != 1024 || ovf_720 != 0 || px_720 < 40 || luma_720 < 150 {
        panic!(
            "live-resize 720p baseline invalid: stats={stats_720:?} ovf={ovf_720} px={px_720} max_luma={luma_720}"
        );
    }

    // Stage 2: live GPU resize -> 4K (2048px glyph atlas via Renderer::resize_overlay_glyph_atlas).
    at = at
        .after(gemdota2_engine::api::Duration::from_nanos(100_000_000))
        .expect("advance clock");
    presenter.resize([3840, 2160]).expect("live resize to 4K");
    let target_4k = make_target([3840, 2160], "live-resize-4k");
    let view_4k = target_4k.create_view(&wgpu::TextureViewDescriptor::default());
    presenter
        .present(at, &view_4k)
        .expect("present 4K after live GPU resize");
    let snap_4k = pollster::block_on(presenter.snapshot(&target_4k)).expect("readback 4K");
    let (stats_4k, ovf_4k) = presenter
        .active_glyph_atlas_stats()
        .expect("glyph stats 4K");
    let (px_4k, luma_4k) = count_bright_glyph_px(
        &snap_4k.color,
        [3840, 2160],
        panel_rect(&presenter, "QueueActionLabel0"),
    );
    if let Some(out) = capture_out_dir() {
        gemdota2_testkit::capture::save_png(
            &out.join("single").join("menu_live_resize_4k.png"),
            3840,
            2160,
            &snap_4k.color,
        )
        .expect("save live-resize 4K PNG");
    }
    if stats_4k.side != 2048
        || ovf_4k != 0
        || stats_4k.glyph_count == 0
        || px_4k < px_720 * 4
        || luma_4k < 150
    {
        panic!(
            "live-resize 4K GPU glyph readback invalid: stats={stats_4k:?} ovf={ovf_4k} px_4k={px_4k} (720p={px_720}) max_luma={luma_4k}"
        );
    }

    // A client that has had 4K from the start, at the same moments.
    let same_moment_4k = {
        let mut fresh = started_with([3840, 2160]);
        let target = make_target([3840, 2160], "fresh-4k");
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        for moment in [start, at] {
            fresh
                .present(moment, &view)
                .expect("present 4K from the start");
        }
        let picture = pollster::block_on(fresh.snapshot(&target)).expect("readback fresh 4K");
        picture.color
    };
    let resized = snap_4k.color.as_chunks::<4>().0.iter();
    let both = resized.zip(same_moment_4k.as_chunks::<4>().0);
    expect(
        both.filter(|(resized, fresh)| resized != fresh).count(),
        Expected::contract(
            "a resized client shows what one does that has had the size from the start",
            0,
        ),
    );

    // Masked pixel equality against canonical `menu_dashboard_4k`, which is of another moment, across the
    // TopBar nav tabs and all 4 queue cards (proving live GPU atlas resize renders identical 4K text/UI,
    // excluding only the animated logo particles, the state-dependent `◀ ▶` nav arrows at 100 ms after
    // boot, and the replay-count dock subtitle). The particles fly as far as the first tab, `TopBarHeroes`.
    let canon_4k = canonical_dashboard_4k.expect("canonical menu_dashboard_4k captured");
    // One in a while falls onto the upper edge of the first card, which is this close to the logo.
    let is_among_embers = |x: u32, y: u32| {
        const LOGO: [u32; 2] = [580, 72];
        const REACH: u32 = 300;
        x.abs_diff(LOGO[0]).pow(2) + y.abs_diff(LOGO[1]).pow(2) < REACH.pow(2)
    };
    for panel_name in [
        "TopBarCollection",
        "TopBarLearn",
        "QueueCard0",
        "QueueCard1",
        "QueueCard2",
        "QueueCard3",
    ] {
        let rect = panel_rect(&presenter, panel_name);
        let x0 = rect[0].min(3840);
        let y0 = rect[1].min(2160);
        let x1 = rect[0].saturating_add(rect[2]).min(3840);
        let y1 = rect[1].saturating_add(rect[3]).min(2160);
        let mut diff_px = 0usize;
        let mut max_diff = 0u8;
        for y in y0..y1 {
            for x in x0..x1 {
                if panel_name == "QueueCard0" && is_among_embers(x, y) {
                    continue;
                }
                let off = ((y * 3840 + x) * 4) as usize;
                let d = snap_4k.color[off]
                    .abs_diff(canon_4k[off])
                    .max(snap_4k.color[off + 1].abs_diff(canon_4k[off + 1]))
                    .max(snap_4k.color[off + 2].abs_diff(canon_4k[off + 2]));
                if d > 0 {
                    diff_px += 1;
                    max_diff = max_diff.max(d);
                }
            }
        }
        if max_diff > 1 || diff_px > 4 {
            panic!(
                "live-resize 4K {panel_name} diverged from canonical menu_dashboard_4k: diff_px={diff_px} max_diff={max_diff} rect={rect:?}"
            );
        }
    }

    // Stage 3: live GPU resize back -> 720p (shrinks GPU glyph atlas 2048 -> 1024 cleanly).
    at = at
        .after(gemdota2_engine::api::Duration::from_nanos(100_000_000))
        .expect("advance clock");
    presenter
        .resize([1280, 720])
        .expect("live resize back to 720p");
    presenter
        .present(at, &view_720)
        .expect("present 720p after shrink resize");
    let snap_back = pollster::block_on(presenter.snapshot(&target_720)).expect("readback 720p");
    let (stats_back, ovf_back) = presenter
        .active_glyph_atlas_stats()
        .expect("glyph stats back 720p");
    let (px_back, luma_back) = count_bright_glyph_px(
        &snap_back.color,
        [1280, 720],
        panel_rect(&presenter, "QueueActionLabel0"),
    );
    if let Some(out) = capture_out_dir() {
        gemdota2_testkit::capture::save_png(
            &out.join("single").join("menu_live_resize_back_720p.png"),
            1280,
            720,
            &snap_back.color,
        )
        .expect("save live-resize-back 720p PNG");
    }
    if stats_back.side != 1024 || ovf_back != 0 || px_back < 40 || luma_back < 150 {
        panic!(
            "live-resize back to 720p GPU glyph readback invalid: stats={stats_back:?} ovf={ovf_back} px_back={px_back} max_luma={luma_back}"
        );
    }
}

#[test]
fn sniper_sight_cone_fow_captures() {
    let native = native_harness();
    let fx = fixture(native);
    let pack_sniper = sniper_sight_cone_pack_dir(native);
    let _gpu = super::gpu_permit();

    let off_tc = cases::fog_sniper_sight_cone_off_case();
    let alone_tc = cases::fog_sniper_sight_cone_alone_case();
    let ally_tc = cases::fog_sniper_sight_cone_with_ally_behind_case();
    let off_spec = off_tc.build_spec(&fx.replay_path, pack_sniper);
    let alone_spec = alone_tc.build_spec(&fx.replay_path, pack_sniper);
    let ally_spec = ally_tc.build_spec(&fx.replay_path, pack_sniper);

    let off_cap = assert_repeat_deterministic(native, &off_spec)
        .unwrap_or_else(|e| panic!("{} repeat determinism failed: {e}", off_tc.id));
    let alone_cap = assert_repeat_deterministic(native, &alone_spec)
        .unwrap_or_else(|e| panic!("{} repeat determinism failed: {e}", alone_tc.id));
    let ally_cap = assert_repeat_deterministic(native, &ally_spec)
        .unwrap_or_else(|e| panic!("{} repeat determinism failed: {e}", ally_tc.id));

    if let Some(out) = capture_out_dir() {
        save_capture_pair(&out.join("single"), off_tc.id, &off_cap)
            .expect("save sniper sight cone off control capture");
        save_capture_pair(&out.join("single"), alone_tc.id, &alone_cap)
            .expect("save sniper sight cone alone capture");
        save_capture_pair(&out.join("single"), ally_tc.id, &ally_cap)
            .expect("save sniper sight cone with ally capture");
    }

    expect(
        off_tc.verify(&off_cap),
        Expected::contract(
            "Sniper Take Aim OFF illuminates NW pocket behind him with full 360-deg vision",
            Vec::new(),
        ),
    );
    expect(
        alone_tc.verify(&alone_cap),
        Expected::contract(
            "Sniper Take Aim alone illuminates forward 140-deg cone and darkens FoW behind him",
            Vec::new(),
        ),
    );
    expect(
        ally_tc.verify(&ally_cap),
        Expected::contract(
            "Sniper Take Aim with ally behind illuminates behind Sniper via shared team vision",
            Vec::new(),
        ),
    );

    // Direct same-camera pixel-level A/B/C proof:
    // 1. Forward riverbank inside Sniper's cone stays identically illuminated across off/alone/ally.
    // 2. Enabling Take Aim (`off -> alone`) sharply darkens NW strictly due to Sniper's SightCone.
    // 3. Spawning an ally behind Sniper (`alone -> with_ally`) sharply lifts NW via shared team vision.
    let [fx0, fy0, fx1, fy1] = cases::SNIPER_FRONT_BANK_RECT;
    let off_front = cases::mean_luma_rect(&off_cap, fx0, fy0, fx1, fy1);
    let alone_front = cases::mean_luma_rect(&alone_cap, fx0, fy0, fx1, fy1);
    let ally_front = cases::mean_luma_rect(&ally_cap, fx0, fy0, fx1, fy1);
    if !off_front.is_finite()
        || !alone_front.is_finite()
        || !ally_front.is_finite()
        || off_front < 110.0
        || (off_front - alone_front).abs() > 1.0
        || (off_front - ally_front).abs() > 1.0
    {
        panic!(
            "forward bank control inside Sniper's cone must remain identically lit across off/alone/ally: off={off_front:.1} alone={alone_front:.1} ally={ally_front:.1}"
        );
    }
    let [x0, y0, x1, y1] = cases::SNIPER_BEHIND_NW_RECT;
    let off_nw = cases::mean_luma_rect(&off_cap, x0, y0, x1, y1);
    let alone_nw = cases::mean_luma_rect(&alone_cap, x0, y0, x1, y1);
    let ally_nw = cases::mean_luma_rect(&ally_cap, x0, y0, x1, y1);
    eprintln!(
        "SNIPER_SIGHT_CONE_LUMA: front=({off_front:.1},{alone_front:.1},{ally_front:.1}) off_nw={off_nw:.1} alone_nw={alone_nw:.1} ally_nw={ally_nw:.1} cone_drop={:+.1} ally_lift={:+.1}",
        alone_nw - off_nw,
        ally_nw - alone_nw
    );
    if !off_nw.is_finite() || !alone_nw.is_finite() || off_nw <= alone_nw + 20.0 {
        panic!(
            "enabling Take Aim SightCone must sharply darken NW behind Sniper: off_nw={off_nw:.1}, alone_nw={alone_nw:.1}"
        );
    }
    if !ally_nw.is_finite() || !alone_nw.is_finite() || ally_nw <= alone_nw + 20.0 {
        panic!(
            "adding an ally behind Sniper must lift NW FoW darkness sharply: alone_nw={alone_nw:.1}, ally_nw={ally_nw:.1}"
        );
    }
}
