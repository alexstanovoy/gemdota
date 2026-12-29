//! Closed-form camera pan/edge-pan/zoom sampling invariance, terrain heightfield
//! ray-depth picking, and shared `Presenter` live-input routing.
use dotaoss_proto::{Angle, Fixed, HeroId, Role, SlotId, Vec2};
use gemdota2_engine::api::{
    AllyClick, Camera, CameraRig, Clock, Gesture, Input, Instant, TerrainGrid, WorldPoint,
};
use gemdota2_feed::Match;
use gemdota2_present::Presenter;
use gemdota2_testkit::{Expected, Manual, Server, expect};
use gemdota2_ui::Pointer;

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}

#[test]
fn camera_pan_edge_pan_zoom_and_hero_center_are_sampling_invariant() {
    let ns: u64 = 1_000_000_000;
    let mut direct = CameraRig::new(at(0), Vec2::ZERO);
    direct.set_key_pan(at(0), [1, -1]);
    let expected = direct.focus_at(at(2 * ns));
    expect(
        expected,
        Expected::contract(
            "3000 units/s for 2 s moves exactly (+6000, -6000)",
            Vec2::from_ints(6000, -6000),
        ),
    );

    // Sampling at 30, 60, 144, and 240 Hz produces the exact same focus (zero dt drift).
    for hz in [30_u64, 60, 144, 240] {
        let mut rig = CameraRig::new(at(0), Vec2::ZERO);
        rig.set_key_pan(at(0), [1, -1]);
        for frame in 1..=(2 * hz) {
            let _focus = rig.focus_at(at(frame * ns / hz));
        }
        expect(
            rig.focus_at(at(2 * ns)),
            Expected::self_check("sampling invariance across display rates", expected),
        );
    }

    // Edge-pan clamps to map bounds, clears cleanly, and zoom clamps within bounds.
    let mut rig = CameraRig::new(at(0), Vec2::from_ints(7000, 0));
    rig.set_bounds(Vec2::from_ints(-8192, -8192), Vec2::from_ints(8192, 8192));
    rig.set_edge_pan(at(0), [1275, 360], [1280, 720], 24);
    expect(
        rig.focus_at(at(ns)),
        Expected::contract(
            "edge pan right clamps at +8192 map bound",
            Vec2::from_ints(8192, 0),
        ),
    );
    rig.clear_edge_pan(at(ns));
    expect(
        rig.focus_at(at(3 * ns)),
        Expected::contract("cleared edge pan holds position", Vec2::from_ints(8192, 0)),
    );
    rig.zoom(100);
    expect(
        (rig.distance(), rig.pitch()),
        Expected::contract(
            "zoom-in clamps at binary client dota_camera_distance_min (1134) and pitch_min (-38 deg)",
            (Fixed::from_int(1134), Angle { brads: 58618 }),
        ),
    );
    rig.zoom(-100);
    expect(
        (rig.distance(), rig.pitch()),
        Expected::contract(
            "zoom-out clamps at binary client dota_camera_distance_teamspec (2600) and pitch_max (-60 deg)",
            (Fixed::from_int(2600), Angle { brads: 54613 }),
        ),
    );
    // Verify CameraRig::camera matches present::view::projection_matrix to < 0.05 px on 720p & 1080p.
    let flat = TerrainGrid::flat(Fixed::ZERO);
    let default_rig = CameraRig::new(at(0), Vec2::from_ints(512, -823));
    for viewport in [[1280_u32, 720], [1920, 1080]] {
        let cam = default_rig.camera(at(0), viewport, &flat, None).unwrap();
        let pixel = [viewport[0] * 3 / 4, viewport[1] / 3];
        let depth = flat.ray_depth(&cam, pixel).unwrap();
        let pt_raw = cam.world_point_at(pixel, depth).unwrap();
        let vp = gemdota2_present::view::projection_matrix(&cam).to_cols_array_2d();
        let x = pt_raw[0] as f32 / 65536.0;
        let y = pt_raw[1] as f32 / 65536.0;
        let z = pt_raw[2] as f32 / 65536.0;
        let cx = vp[0][0] * x + vp[1][0] * y + vp[2][0] * z + vp[3][0];
        let cy = vp[0][1] * x + vp[1][1] * y + vp[2][1] * z + vp[3][1];
        let cw = vp[0][3] * x + vp[1][3] * y + vp[2][3] * z + vp[3][3];
        let px = (cx / cw * 0.5 + 0.5) * viewport[0] as f32;
        let py = (0.5 - cy / cw * 0.5) * viewport[1] as f32;
        expect(
            (px - pixel[0] as f32).abs() < 0.05 && (py - pixel[1] as f32).abs() < 0.05,
            Expected::contract(
                "CameraRig::camera projection matches view::projection_matrix within 0.05 px",
                true,
            ),
        );
    }
    let hero = Vec2::from_ints(-1200, 900);
    rig.center_on(at(3 * ns), hero);
    expect(
        rig.focus_at(at(3 * ns)),
        Expected::contract("center-on-hero snaps focus immediately", hero),
    );
}

#[test]
fn the_eye_stops_where_the_map_says_at_any_zoom() {
    // What `world_bounds` of the dota map says, which build 7029 stops at from 900 to 1600 units.
    let (min, max) = (Vec2::from_ints(-8448, -9472), Vec2::from_ints(8448, 8448));
    let ground = TerrainGrid::flat(Fixed::ZERO);
    let ns: u64 = 1_000_000_000;
    for zoom in [0, 100, -100] {
        for (pan, corner) in [([1, 1], max), ([-1, -1], min)] {
            let mut rig = CameraRig::new(at(0), Vec2::ZERO);
            rig.set_bounds(min, max);
            rig.zoom(zoom);
            rig.set_key_pan(at(0), pan);
            let camera = rig.camera(at(10 * ns), [1280, 720], &ground, None).unwrap();
            let [x, y, _] = camera.eye().raw();
            expect(
                [x, y],
                Expected::contract(
                    "the eye and not the ground it looks at stops at the bounds",
                    [i64::from(corner.x.raw), i64::from(corner.y.raw)],
                ),
            );
        }
    }
}

#[test]
fn terrain_grid_height_and_ray_depth_drive_exact_ground_picking() {
    // 3x3 heightfield covering [0..=2000] x [0..=2000] with 1000-unit cells:
    // y=0 row is river (Z=0), y=1 row is slope (Z=128), y=2 row is high ground (Z=256).
    let heights = vec![
        0,
        0,
        0,
        128 << 16,
        128 << 16,
        128 << 16,
        256 << 16,
        256 << 16,
        256 << 16,
    ];
    let terrain =
        TerrainGrid::from_heights(Vec2::ZERO, Fixed::from_int(1000), [3, 3], heights).unwrap();
    expect(
        (
            terrain.height_at(Vec2::from_ints(500, 0)),
            terrain.height_at(Vec2::from_ints(500, 500)),
            terrain.height_at(Vec2::from_ints(500, 1500)),
            terrain.height_at(Vec2::from_ints(500, 2000)),
        ),
        Expected::contract(
            "exact bilinear fixed-point elevation across river, ramp, and high ground",
            (
                Fixed::from_int(0),
                Fixed::from_int(64),
                Fixed::from_int(192),
                Fixed::from_int(256),
            ),
        ),
    );

    // Straight-down camera at (500, 2000, 1256) looking at Z=256 high ground -> depth must be 1000!
    let cam = Camera::new(
        WorldPoint::at(Vec2::from_ints(500, 2000), Fixed::from_int(1256)),
        Angle { brads: 16384 },
        Angle { brads: 49152 }, // -90 deg straight down
        [1280, 720],
        1000,
    )
    .unwrap();
    let depth = terrain.ray_depth(&cam, [640, 360]).unwrap();
    expect(
        (depth.raw - Fixed::from_int(1000).raw).abs() <= 64,
        Expected::contract(
            "ray depth strikes Z=256 high ground 1000 units below camera eye",
            true,
        ),
    );
}

#[test]
fn shared_presenter_routes_live_camera_keyboard_and_pointer_orders() {
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let _ = &mut other;

    // Feed live demo wire frames through the shared Presenter (same path used by native and web).
    let session = Match::network();
    let mut presenter = Presenter::new(session, at(0), [1280, 720]);
    presenter.mount_keys(super::load_keys("ARROW"));
    presenter
        .input(
            at(0),
            Input::Connect {
                name: "pilot".into(),
                role: Role::Player,
            },
        )
        .unwrap();

    // Verify opening frames (40-byte BUILD_ID preamble + framed Hello) emerge through Presenter::next_outgoing_frame.
    let preamble = presenter.next_outgoing_frame().unwrap();
    let hello = presenter.next_outgoing_frame().unwrap();
    let empty = presenter.next_outgoing_frame().unwrap();
    expect(
        (
            preamble
                .as_deref()
                .is_some_and(|p| p.len() == dotaoss_proto::PREAMBLE_LEN),
            hello.is_some(),
            empty.is_none(),
        ),
        Expected::contract(
            "shared presenter queues 40-byte preamble and framed Hello",
            (true, true, true),
        ),
    );

    // Arrow key pan and pointer zoom work cleanly on the shared presenter.
    let _hero = player.frame().hero(SlotId::of::<0>()).unwrap();
    presenter
        .on_key(
            at(0),
            "ArrowRight",
            gemdota2_present::Modifiers::default(),
            true,
            false,
        )
        .unwrap();
    expect(
        presenter.camera().focus_at(at(1_000_000_000)),
        Expected::contract(
            "arrow key pans presenter camera +3000 X in 1 s",
            Vec2::from_ints(3000, 0),
        ),
    );
    presenter
        .on_key(
            at(1_000_000_000),
            "ArrowRight",
            gemdota2_present::Modifiers::default(),
            false,
            false,
        )
        .unwrap();
    presenter.on_wheel(at(1_000_000_000), 2);
    expect(
        presenter.camera().distance().raw < Fixed::from_int(1200).raw
            && presenter.camera().distance().raw >= Fixed::from_int(1134).raw,
        Expected::contract(
            "scroll wheel zooms in from default 1200 toward dota_camera_distance_min (1134)",
            true,
        ),
    );
    presenter
        .on_pointer(
            at(1_000_000_000),
            Pointer::Mouse,
            Gesture::Context(AllyClick::Follow),
            [640, 360],
            false,
        )
        .unwrap();
}

#[test]
fn interleaved_host_steps_with_fresh_monotonic_timestamps_never_yield_queue_late() {
    let mut nanos = 1_000_000_u64;
    let mut clock = Clock::new(Manual { nanos });
    let mut next_at = || {
        nanos += 1_000;
        clock.port_mut().nanos = nanos;
        clock.now().expect("monotonic test clock")
    };
    let mut presenter = Presenter::new(Match::network(), next_at(), [1280, 720]);

    for frame in 0..8_u32 {
        // Mirror gemdota2_native RedrawRequested ordering:
        // sync_net -> process_host_commands -> pump_needed_shards -> present.
        let t_net = next_at();
        presenter
            .on_event(
                t_net,
                gemdota2_present::HostEvent::Pointer {
                    source: Pointer::Mouse,
                    gesture: Gesture::Move,
                    pixel: [100 + frame, 200],
                    shift: false,
                },
            )
            .expect("fresh timestamp before net/input must succeed");
        let _ = presenter.drain_host_commands();
        let t_resize = next_at();
        presenter
            .on_event(
                t_resize,
                gemdota2_present::HostEvent::Resize { size: [1280, 720] },
            )
            .expect("fresh timestamp after host commands must succeed");
        let t_present = next_at();
        presenter
            .client_mut()
            .step_headless(t_present)
            .expect("fresh timestamp at present must never yield Queue(Late)");
    }

    // Control: threading a stale timestamp captured before an inner advance reproduces Queue(Late).
    let stale_at = next_at();
    let inner_at = next_at();
    presenter
        .client_mut()
        .step_headless(inner_at)
        .expect("inner step advances last_consumed_raw");
    let err = presenter
        .input(stale_at, Input::Leave)
        .expect_err("stale timestamp behind consumed time must fail with Queue(Late)");
    expect(
        err.to_string().contains("Late"),
        Expected::contract("stale timestamp yields Queue(Late)", true),
    );
}

#[test]
fn smooth_camera_height_matches_dota_7029_grid_smoothing_and_rate_independence() {
    // Build a 65x65 cliff heightfield over [0..=8192] x [0..=8192] (128-unit cells):
    // x < 4096 is low ground (Z = 128), x >= 4096 is high ground (Z = 384),
    // with an outer chasm strip (x < 512, Z = -2048) that must be excluded (z > -1000).
    let side = 65_usize;
    let mut heights = vec![128 << 16; side * side];
    for y in 0..side {
        for x in 0..side {
            let world_x = (x as i32) * 128;
            heights[y * side + x] = if world_x < 512 {
                -2048 << 16
            } else if world_x >= 4096 {
                384 << 16
            } else {
                128 << 16
            };
        }
    }
    let terrain = TerrainGrid::from_heights(
        Vec2::ZERO,
        Fixed::from_int(128),
        [side as u32, side as u32],
        heights,
    )
    .unwrap();

    // (a) Chasm exclusion (z > -1000): near x = 1024, the 17x17 (step=144) window reaches x < 512
    // (-2048 chasm), yet valid-only averaging stays cleanly at Z = 128.
    expect(
        terrain.smooth_camera_height(Vec2::from_ints(1024, 4096)),
        Expected::contract(
            "chasm samples (z <= -1000) excluded from 17x17 camera average",
            Fixed::from_int(128),
        ),
    );

    // (b) Smooth monotonic Z transition across the x = 4096 cliff when panning right.
    let ns: u64 = 1_000_000_000;
    let mut rig = CameraRig::new(at(0), Vec2::from_ints(2048, 4096));
    rig.update_height(at(0), &terrain, None);
    expect(
        rig.focus_point(at(0), &terrain, None).raw()[2],
        Expected::contract(
            "initial focus snaps instantaneously to low ground 128",
            i64::from(Fixed::from_int(128).raw),
        ),
    );
    rig.set_key_pan(at(0), [1, 0]);
    let mut prev_z = rig.focus_point(at(0), &terrain, None).raw()[2];
    let mut max_step = 0_i64;
    let mut monotonic = true;
    for step_idx in 1..=90_u64 {
        let t = at(step_idx * 16_000_000);
        rig.update_height(t, &terrain, None);
        let z = rig.focus_point(t, &terrain, None).raw()[2];
        if z < prev_z {
            monotonic = false;
        }
        max_step = max_step.max(z - prev_z);
        prev_z = z;
    }
    expect(
        (
            monotonic,
            prev_z > i64::from(Fixed::from_int(350).raw),
            max_step < i64::from(Fixed::from_int(40).raw),
        ),
        Expected::contract(
            "panning across 256-unit cliff rises smoothly and monotonically without abrupt jumps",
            (true, true, true),
        ),
    );

    // (c) Frame-rate independence: 2 x 16ms matches 1 x 32ms to within 2 Q16.16 LSB!
    let mut rig_fine = CameraRig::new(at(0), Vec2::from_ints(2048, 4096));
    let mut rig_coarse = CameraRig::new(at(0), Vec2::from_ints(2048, 4096));
    rig_fine.update_height(at(0), &terrain, None);
    rig_coarse.update_height(at(0), &terrain, None);
    rig_fine.set_key_pan(at(0), [1, 0]);
    rig_coarse.set_key_pan(at(0), [1, 0]);
    // Advance both past the 0.1s terrain sample mark so target_q16 updates to the cliff side,
    // then compare 2 x 16ms vs 1 x 32ms during pure exponential smoothing.
    let base_ns = 700_000_000_u64; // 0.7s -> focus at 2048 + 2100 = 4148
    rig_fine.update_height(at(base_ns), &terrain, None);
    rig_coarse.update_height(at(base_ns), &terrain, None);
    rig_fine.set_key_pan(at(base_ns), [0, 0]);
    rig_coarse.set_key_pan(at(base_ns), [0, 0]);
    rig_fine.update_height(at(base_ns + 16_000_000), &terrain, None);
    rig_fine.update_height(at(base_ns + 32_000_000), &terrain, None);
    rig_coarse.update_height(at(base_ns + 32_000_000), &terrain, None);
    let diff = (rig_fine
        .focus_point(at(base_ns + 32_000_000), &terrain, None)
        .raw()[2]
        - rig_coarse
            .focus_point(at(base_ns + 32_000_000), &terrain, None)
            .raw()[2])
        .abs();
    expect(
        diff <= 2,
        Expected::contract(
            "exponential Z smoothing is frame-rate independent (2x16ms matches 1x32ms within 2 Q16 LSB)",
            true,
        ),
    );

    // (d) Instant convergence on camera snap/center_on.
    rig_fine.center_on(at(ns), Vec2::from_ints(6144, 4096));
    rig_fine.update_height(at(ns), &terrain, None);
    expect(
        rig_fine.focus_point(at(ns), &terrain, None).raw()[2],
        Expected::contract(
            "center_on snaps Z immediately to high ground 384",
            i64::from(Fixed::from_int(384).raw),
        ),
    );

    // (e) Following a hero tracks the hero's direct ground Z (not 17x17 averaged Z).
    let hero_on_edge = Vec2::from_ints(4096, 4096);
    rig_fine.set_follow(at(ns), true, Some(hero_on_edge));
    rig_fine.update_height(at(ns), &terrain, Some(hero_on_edge));
    expect(
        rig_fine
            .focus_point(at(ns), &terrain, Some(hero_on_edge))
            .raw()[2],
        Expected::contract(
            "followed hero tracks direct ground Z at hero position",
            i64::from(Fixed::from_int(384).raw),
        ),
    );
}

#[test]
fn camera_projection_matches_dota_7029_four_point_calibration() {
    // 4-ward calibration from live Dota 2 (1920x1080, pitch 60 deg, yaw 90 deg, distance 1134,
    // eye = (-3900, -4067, 1142.35437), fitted marker height = 116.0).
    let viewport = [1920_u32, 1080_u32];
    let terrain = TerrainGrid::flat(Fixed {
        raw: (160.281_56 * 65536.0) as i32,
    });
    let rig = CameraRig::new(at(0), Vec2::from_ints(-3900, -3500));
    // Verify default focal length projects all 4 calibrated points within 4 px at distance 1134.
    let default_cam = rig
        .camera(at(0), viewport, &terrain, None)
        .expect("default camera");
    let focal_px = (default_cam.focal_q6() >> 6) as u32;
    let cam = gemdota2_engine::api::Camera::new(
        gemdota2_engine::api::WorldPoint::from_raw([
            (-3900.0 * 65536.0) as i64,
            (-4067.0 * 65536.0) as i64,
            (1_142.354_37 * 65536.0) as i64,
        ]),
        rig.yaw(),
        rig.pitch(),
        viewport,
        focal_px,
    )
    .expect("calibrated camera");

    let cases: [(&str, [f64; 3], [f64; 2]); 4] = [
        (
            "left",
            [-4500.0, -3500.0, 160.706 + 116.0],
            [481.628, 494.865],
        ),
        (
            "right",
            [-3300.0, -3500.0, 128.0 + 116.0],
            [1430.941, 506.772],
        ),
        (
            "near",
            [-3900.0, -3850.0, 128.0 + 116.0],
            [962.288, 784.575],
        ),
        ("far", [-3900.0, -3150.0, 128.0 + 116.0], [961.304, 306.358]),
    ];
    let mut max_err = 0.0_f64;
    for (name, world, expected_px) in cases {
        let (px_q6, _) = cam
            .project_screen_q6([
                (world[0] * 65536.0) as i64,
                (world[1] * 65536.0) as i64,
                (world[2] * 65536.0) as i64,
            ])
            .unwrap_or_else(|| panic!("project {name}"));
        let dx = f64::from(px_q6[0]) / 64.0 - expected_px[0];
        let dy = f64::from(px_q6[1]) / 64.0 - expected_px[1];
        let err = (dx * dx + dy * dy).sqrt();
        max_err = max_err.max(err);
    }
    expect(
        (focal_px, max_err <= 4.0),
        Expected::contract(
            "default camera focal ratio (767_593 -> 829 px at 1080p) projects all 4 calibration points within 4 px",
            (829, true),
        ),
    );
}

#[test]
fn camera_edge_pan_works_over_hud_borders_suppresses_during_drags_and_tracks_cursor_confine() {
    use gemdota2_client::{Client, HostEvent, Modifiers};
    use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice};

    let dota_dir = gemdota2_testkit::resolve_dota_dir();
    let mut opts = CookOptions::for_map(
        dota_dir,
        MapChoice::Demo,
        HeroSelection::List(vec!["npc_dota_hero_nevermore".to_owned()]),
    );
    opts.include_world = false;
    opts.include_particles = false;
    opts.include_audio = false;
    opts.include_all_units = false;
    opts.skip_mips = 1;
    let (_pack_dir, cache, pack) = super::pack_cache::open_cached_pack(&opts);

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    expect(
        client.wants_cursor_confine(),
        Expected::contract("offline menu must NOT confine native OS cursor", false),
    );
    client
        .mount_pack(t0, std::sync::Arc::clone(&pack))
        .expect("mount pack");
    super::pack_cache::pump_client_needed(&mut client, &cache, &pack, t0);
    client.hydrate_pack(t0);
    client
        .launch_demo(t0, HeroId::SHADOW_FIEND)
        .expect("launch hero demo");
    for _ in 0..4 {
        clock.port_mut().nanos += 33_333_334;
        let t = clock.now().expect("t");
        super::pack_cache::pump_client_needed(&mut client, &cache, &pack, t);
        client.advance_frame(t).expect("advance");
        client.hydrate_pack(t);
        let _ = client.prepare_frame(t).expect("prepare");
    }
    expect(
        client.wants_cursor_confine(),
        Expected::contract("live active match wants native OS cursor confinement", true),
    );

    let focus = |client: &Client, nanos: u64| client.camera().focus_at(at(nanos));

    // 1. Edge-pan over TopBar HUD border [640, 2] must pan north (+Y).
    let t1 = clock.port_mut().nanos + 16_000_000;
    clock.port_mut().nanos = t1;
    let f0 = focus(&client, t1);
    let hover_top = client
        .on_pointer(at(t1), Pointer::Mouse, Gesture::Move, [640, 2], false)
        .expect("move top edge");
    let t2 = t1 + 500_000_000;
    clock.port_mut().nanos = t2;
    let f_top = focus(&client, t2);
    expect(
        (
            matches!(hover_top, Some(gemdota2_engine::api::Hover::Panel(_))),
            f_top.y.to_int() > f0.y.to_int() + 500,
        ),
        Expected::contract(
            "moving cursor onto top HUD border hovers a HUD panel AND pans camera north",
            (true, true),
        ),
    );

    // 2. Edge-pan over bottom-left Minimap HUD border [2, 718] must pan southwest (-X, -Y).
    let hover_minimap = client
        .on_pointer(at(t2), Pointer::Mouse, Gesture::Move, [2, 718], false)
        .expect("move minimap corner");
    let t3 = t2 + 500_000_000;
    clock.port_mut().nanos = t3;
    let f_sw = focus(&client, t3);
    expect(
        (
            matches!(hover_minimap, Some(gemdota2_engine::api::Hover::Panel(_))),
            f_sw.x.to_int() < f_top.x.to_int() - 500 && f_sw.y.to_int() < f_top.y.to_int() - 500,
        ),
        Expected::contract(
            "moving cursor onto bottom-left minimap border hovers a HUD panel AND pans southwest",
            (true, true),
        ),
    );

    // 3. Moving cursor back into interior [640, 360] stops edge-pan immediately.
    let _ = client
        .on_pointer(at(t3), Pointer::Mouse, Gesture::Move, [640, 360], false)
        .expect("move center");
    let f_center0 = focus(&client, t3);
    let t4 = t3 + 500_000_000;
    clock.port_mut().nanos = t4;
    let f_center1 = focus(&client, t4);
    expect(
        f_center1,
        Expected::contract("returning cursor to interior stops edge-pan", f_center0),
    );

    // 4. Active marquee drag suppresses edge-pan even when cursor moves onto screen border.
    let _ = client
        .on_pointer(at(t4), Pointer::Mouse, Gesture::Down, [640, 360], false)
        .expect("marquee down");
    let t5 = t4 + 16_000_000;
    clock.port_mut().nanos = t5;
    let _ = client
        .on_pointer(at(t5), Pointer::Mouse, Gesture::Move, [1278, 360], false)
        .expect("marquee drag to right edge");
    let f_drag0 = focus(&client, t5);
    let t6 = t5 + 500_000_000;
    clock.port_mut().nanos = t6;
    let f_drag1 = focus(&client, t6);
    let _ = client
        .on_pointer(at(t6), Pointer::Mouse, Gesture::Up, [1278, 360], false)
        .expect("marquee up");
    expect(
        f_drag1,
        Expected::contract("active marquee drag suppresses edge-pan", f_drag0),
    );

    // 5. Opening Settings clears active edge-pan and releases cursor confinement.
    let t7 = t6 + 16_000_000;
    clock.port_mut().nanos = t7;
    let _ = client
        .on_pointer(at(t7), Pointer::Mouse, Gesture::Move, [1278, 360], false)
        .expect("start right edge pan");
    let t8 = t7 + 100_000_000;
    clock.port_mut().nanos = t8;
    client
        .on_event(
            at(t8),
            HostEvent::Key {
                code: "Escape",
                modifiers: Modifiers::default(),
                down: true,
                repeat: false,
            },
        )
        .expect("open settings");
    super::pack_cache::pump_client_needed(&mut client, &cache, &pack, at(t8));
    client.hydrate_pack(at(t8));
    let f_set0 = focus(&client, t8);
    let confine_in_settings = client.wants_cursor_confine();
    let t9 = t8 + 500_000_000;
    clock.port_mut().nanos = t9;
    let f_set1 = focus(&client, t9);
    client
        .on_event(
            at(t9),
            HostEvent::Key {
                code: "Escape",
                modifiers: Modifiers::default(),
                down: true,
                repeat: false,
            },
        )
        .expect("close settings");
    let confine_after_settings = client.wants_cursor_confine();
    expect(
        (
            confine_in_settings,
            f_set1 == f_set0,
            confine_after_settings,
        ),
        Expected::contract(
            "opening Settings stops edge-pan and releases cursor confine; closing Settings restores confine",
            (false, true, true),
        ),
    );

    // 6. Losing the pointer, by itself or with the focus of the window, clears active edge-pan.
    let mut t12 = t9;
    let pointer_lost = HostEvent::PointerLost {
        source: Pointer::Mouse,
    };
    for lost in [pointer_lost, HostEvent::FocusLost] {
        let t10 = t12 + 16_000_000;
        clock.port_mut().nanos = t10;
        let _ = client
            .on_pointer(at(t10), Pointer::Mouse, Gesture::Move, [1278, 360], false)
            .expect("pan right");
        let t11 = t10 + 100_000_000;
        clock.port_mut().nanos = t11;
        client.on_event(at(t11), lost).expect("pointer lost");
        let f_lost0 = focus(&client, t11);
        t12 = t11 + 500_000_000;
        clock.port_mut().nanos = t12;
        let f_lost1 = focus(&client, t12);
        expect(
            f_lost1,
            Expected::contract("losing the pointer clears edge-pan immediately", f_lost0),
        );
    }

    // 7. Edge-pan MUST remain functional while the match is paused (matching Dota 2 and arrow-key pan).
    client
        .input(
            at(t12),
            gemdota2_engine::api::Input::Transport(gemdota2_engine::api::Control::Pause),
        )
        .expect("pause match");
    for _ in 0..4 {
        clock.port_mut().nanos += 33_333_334;
        let t = clock.now().expect("t");
        client.advance_frame(t).expect("advance paused");
        let _ = client.prepare_frame(t).expect("prepare paused");
    }
    let is_paused = client.session().app().pause().is_some();
    let t13 = clock.port_mut().nanos + 16_000_000;
    clock.port_mut().nanos = t13;
    let f_pause0 = focus(&client, t13);
    let _ = client
        .on_pointer(at(t13), Pointer::Mouse, Gesture::Move, [1278, 360], false)
        .expect("right edge pan while paused");
    let t14 = t13 + 500_000_000;
    clock.port_mut().nanos = t14;
    let f_pause1 = focus(&client, t14);
    let _ = client
        .on_pointer(at(t14), Pointer::Mouse, Gesture::Move, [640, 360], false)
        .expect("return interior");
    expect(
        (is_paused, f_pause1.x.to_int() > f_pause0.x.to_int() + 500),
        Expected::contract(
            "camera edge-pan stays active while the match is paused",
            (true, true),
        ),
    );
}

#[test]
fn spectator_arrows_pan_shift_arrows_seek_marquee_drags_and_haze_only_is_disabled() {
    use dotaoss_proto::{Team, UnitKind};
    use gemdota2_client::Client;
    use gemdota2_engine::api::Perspective;
    use gemdota2_present::Modifiers;

    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);
    let duel = super::sounds::duel::duel();

    let mut spectator = Client::new(Match::network(), at(0), [1280, 720]);
    spectator
        .open_recording(at(0), duel.recording.clone(), Perspective::Spectator)
        .expect("open recording");
    gemdota2_testkit::capture::native::mount_pack_any(&mut spectator, at(0), pack_dir)
        .expect("mount pack");
    spectator.hydrate_pack(at(0));

    let mut now_ns = 16_000_000_u64;
    let step_spec = |c: &mut Client, t: &mut u64| {
        *t += 33_333_333;
        c.prepare_frame(at(*t)).expect("prepare spectator")
    };
    let mut spec_frame = None;
    for _ in 0..10 {
        spec_frame = step_spec(&mut spectator, &mut now_ns);
    }
    let spec_draw = spec_frame.expect("spectator frame").draw;
    let spec_env = spec_draw.view.environment.expect("spectator environment");
    let spec_fow_has_dark = spec_draw.fog_visibility.iter().any(|&v| v < 255);
    let spec_fow_has_lit = spec_draw.fog_visibility.iter().any(|&v| v > 0);

    // Switching spectator FoW to Radiant or Dire must keep atmospheric haze disabled while
    // keeping Fog of War darkening active in every spectator FoW mode.
    let mut team_fow_haze_disabled = Vec::new();
    for team in [Team::Radiant, Team::Dire] {
        spectator
            .input(at(now_ns), Input::Perspective(Perspective::Team(team)))
            .expect("switch spectator FoW perspective");
        let mut team_frame = None;
        for _ in 0..4 {
            team_frame = step_spec(&mut spectator, &mut now_ns);
        }
        let team_draw = team_frame.expect("spectator team-FoW frame").draw;
        let team_env = team_draw
            .view
            .environment
            .expect("spectator team-FoW environment");
        let has_dark = team_draw.fog_visibility.iter().any(|&v| v < 255);
        let has_lit = team_draw.fog_visibility.iter().any(|&v| v > 0);
        team_fow_haze_disabled.push((
            team,
            team_env.fog_max_density == 0.0
                && team_env.height_fog_density == 0.0
                && team_env.suppress_fow_clouds
                && team_env.veil_darkness > 0.0
                && has_dark
                && has_lit,
        ));
    }
    spectator
        .input(at(now_ns), Input::Perspective(Perspective::Spectator))
        .expect("restore spectator Both Teams perspective");
    for _ in 0..4 {
        let _ = step_spec(&mut spectator, &mut now_ns);
    }

    // Compare against a live seated player frame using the same pack: player keeps full haze.
    let mut player = Client::new(Match::network(), at(0), [1280, 720]);
    gemdota2_testkit::capture::native::mount_pack_any(&mut player, at(0), pack_dir)
        .expect("mount player pack");
    player.hydrate_pack(at(0));
    player
        .launch_demo(at(16_000_000), HeroId::AXE)
        .expect("launch player demo");
    let mut p_ns = 32_000_000_u64;
    let mut player_frame = None;
    for _ in 0..8 {
        p_ns += 33_333_333;
        player_frame = player.prepare_frame(at(p_ns)).expect("prepare player");
    }
    let player_env = player_frame
        .expect("player frame")
        .draw
        .view
        .environment
        .expect("player environment");

    // 1. Bare ArrowRight pans the spectator/replay camera without seeking!
    let focus_before = spectator.camera().focus_at(at(now_ns));
    let tick_before_pan = spectator.transport_status(at(now_ns)).expect("status").tick;
    spectator
        .on_key(at(now_ns), "ArrowRight", Modifiers::default(), true, false)
        .expect("bare ArrowRight down");
    now_ns += 500_000_000;
    let focus_after = spectator.camera().focus_at(at(now_ns));
    spectator
        .on_key(at(now_ns), "ArrowRight", Modifiers::default(), false, false)
        .expect("bare ArrowRight up");
    let tick_after_pan = spectator.transport_status(at(now_ns)).expect("status").tick;
    let panned_right = focus_after.x.to_int() > focus_before.x.to_int() + 500;

    // 2. Shift+ArrowRight seeks the replay forward without panning the camera!
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    let focus_before_seek = spectator.camera().focus_at(at(now_ns));
    spectator
        .on_key(at(now_ns), "ArrowRight", shift, true, false)
        .expect("Shift+ArrowRight down");
    spectator
        .on_key(at(now_ns), "ArrowRight", shift, false, false)
        .expect("Shift+ArrowRight up");
    let _ = step_spec(&mut spectator, &mut now_ns);
    let tick_after_seek = spectator.transport_status(at(now_ns)).expect("status").tick;
    let focus_after_seek = spectator.camera().focus_at(at(now_ns));

    // 3. LMB drag in spectator mode draws a marquee box AND actually selects + focuses the boxed hero!
    let (target_hero_id, target_hero_slot, target_hero_pos) = {
        let snap = spectator.match_snapshot(at(now_ns));
        let frame = snap.frame.expect("spectator frame");
        frame
            .players()
            .iter()
            .find_map(|p| {
                let h = frame.hero(p.slot)?;
                let obs = h.observation();
                (obs.kind == UnitKind::Hero && obs.hp > 0).then_some((obs.id, p.slot, h.position()))
            })
            .expect("visible hero in replay")
    };
    spectator.focus_point(at(now_ns), target_hero_pos);
    let _ = step_spec(&mut spectator, &mut now_ns);
    let hero_px = {
        let cam = spectator
            .camera()
            .camera(at(now_ns), [1280, 720], spectator.terrain(), None)
            .expect("spectator camera");
        let z = spectator.terrain().height_at(target_hero_pos);
        let ([sx, sy], _) = cam
            .project_screen_q6([
                i64::from(target_hero_pos.x.raw),
                i64::from(target_hero_pos.y.raw),
                i64::from(z.raw),
            ])
            .expect("project hero to screen");
        [(sx / 64) as u32, (sy / 64) as u32]
    };
    // Start well off the hero (empty ground) and drag a marquee box enclosing the hero.
    let drag_start = [
        hero_px[0].saturating_sub(140),
        hero_px[1].saturating_sub(110),
    ];
    let drag_end = [(hero_px[0] + 140).min(1260), (hero_px[1] + 110).min(700)];
    let base_quads = spectator
        .world_overlay_publication()
        .map_or(0, |p| p.length);
    for (gesture, pixel) in [
        (Gesture::Move, drag_start),
        (Gesture::Down, drag_start),
        (Gesture::Move, drag_end),
    ] {
        now_ns += 16_000_000;
        let _ = spectator
            .on_pointer(at(now_ns), Pointer::Mouse, gesture, pixel, false)
            .expect("spectator marquee drag");
    }
    let _ = step_spec(&mut spectator, &mut now_ns);
    let marquee_quads = spectator
        .world_overlay_publication()
        .map_or(0, |p| p.length);
    now_ns += 16_000_000;
    let _ = spectator
        .on_pointer(at(now_ns), Pointer::Mouse, Gesture::Up, drag_end, false)
        .expect("spectator marquee release");
    let _ = step_spec(&mut spectator, &mut now_ns);
    let after_release_quads = spectator
        .world_overlay_publication()
        .map_or(0, |p| p.length);
    let (selected_after_marquee, focus_after_marquee) = {
        let snap = spectator.match_snapshot(at(now_ns));
        (snap.selected_unit, snap.viewpoint.focus)
    };

    expect(
        (
            spec_env.fog_max_density == 0.0
                && spec_env.height_fog_density == 0.0
                && spec_env.suppress_fow_clouds,
            spec_env.veil_darkness > 0.0 && spec_fow_has_dark && spec_fow_has_lit,
            team_fow_haze_disabled,
            player_env.fog_max_density > 0.0 && !player_env.suppress_fow_clouds,
            panned_right,
            tick_after_pan <= tick_before_pan + 20,
            tick_after_seek >= tick_after_pan + 100,
            focus_after_seek == focus_before_seek,
            marquee_quads > base_quads && after_release_quads <= base_quads,
            selected_after_marquee == Some(target_hero_id),
            focus_after_marquee == Some(target_hero_slot),
        ),
        Expected::contract(
            "spectator suppresses haze across Both Teams, Radiant, and Dire FoW while keeping FoW darkening (player keeps haze), bare ArrowRight pans, Shift+ArrowRight seeks replay, and LMB marquee drag draws a box and selects + focuses the enclosed hero",
            (
                true,
                true,
                vec![(Team::Radiant, true), (Team::Dire, true)],
                true,
                true,
                true,
                true,
                true,
                true,
                true,
                true,
            ),
        ),
    );
}

#[test]
fn seated_player_shaky_click_on_non_own_unit_keeps_pressed_unit_over_boxed_enemy() {
    use dotaoss_proto::{Cheat, Pick, RulePreset, Team, UnitKind};
    use gemdota2_client::Client;
    use gemdota2_engine::api::Action;
    use gemdota2_feed::LocalConfig;

    let native = super::deterministic_capture::native_harness();
    let pack_dir = super::deterministic_capture::playable_showcase_pack_dir(native);

    let cfg = LocalConfig {
        map: dotaoss_core::DOTA_ID,
        preset: RulePreset::Default,
        picks: vec![
            Pick {
                slot: SlotId::of::<0>(),
                team: Team::Radiant,
                hero: HeroId::AXE,
            },
            Pick {
                slot: SlotId::of::<1>(),
                team: Team::Dire,
                hero: HeroId::LION,
            },
        ],
        seat: SlotId::of::<0>(),
        has_cheats: true,
        gold_lost: Vec::new(),
        player_name: "pilot".into(),
    };
    let mut player = Client::new(
        Match::local(cfg, at(16_000_000)).expect("start local default match"),
        at(16_000_000),
        [1280, 720],
    );
    gemdota2_testkit::capture::native::mount_pack_any(&mut player, at(16_000_000), pack_dir)
        .expect("mount player pack");
    player.hydrate_pack(at(16_000_000));

    let mut now_ns = 32_000_000_u64;
    let step = |c: &mut Client, t: &mut u64| {
        *t += 33_333_333;
        let _ = c.prepare_frame(at(*t)).expect("prepare player");
    };
    for _ in 0..8 {
        step(&mut player, &mut now_ns);
    }
    let send_cheat = |c: &mut Client, t: u64, cheat: Cheat| {
        let stamp = c.match_snapshot(at(t)).frame.expect("frame").presented();
        c.input(at(t), Input::Play(stamp, Action::Setup(cheat)))
            .expect("submit cheat");
    };
    send_cheat(&mut player, now_ns, Cheat::AllVision { on: true });
    send_cheat(&mut player, now_ns, Cheat::StartGame);
    send_cheat(&mut player, now_ns, Cheat::CreepSpawning { on: false });
    for _ in 0..6 {
        step(&mut player, &mut now_ns);
    }

    // Use seat 1's real Dire Lion hero (strictly owned by seat 1, never controllable by seat 0)
    // and spawn a Dire melee creep right beside him while keeping Axe safely in Radiant base.
    let enemy_spot = {
        let snap = player.match_snapshot(at(now_ns));
        let frame = snap.frame.expect("frame");
        frame.hero(SlotId::of::<1>()).expect("dire lion").position()
    };
    let creep_spot = Vec2::from_ints(enemy_spot.x.to_int() - 120, enemy_spot.y.to_int());
    send_cheat(
        &mut player,
        now_ns,
        Cheat::CreateCreeps {
            enemy: true,
            at: creep_spot,
        },
    );
    let mid = Vec2::from_ints(enemy_spot.x.to_int() - 60, enemy_spot.y.to_int());
    player.focus_point(at(now_ns), mid);
    for _ in 0..8 {
        step(&mut player, &mut now_ns);
    }

    let (axe_pos, creep_id, creep_pos, enemy_id, enemy_pos) = {
        let snap = player.match_snapshot(at(now_ns));
        let frame = snap.frame.expect("frame");
        let axe_pos = frame.hero(SlotId::of::<0>()).expect("axe").position();
        let enemy = frame.hero(SlotId::of::<1>()).expect("dire lion");
        let enemy_not_controllable =
            !frame.unit_controllable_by(enemy.observation(), SlotId::of::<0>());
        expect(
            enemy_not_controllable,
            Expected::contract(
                "enemy hero must not be controllable by seat 0 in a default match",
                true,
            ),
        );
        let enemy_pos = enemy.position();
        let creep = frame
            .units()
            .filter(|u| {
                let obs = u.observation();
                obs.team == Team::Dire && obs.kind == UnitKind::CreepMelee && obs.hp > 0
            })
            .min_by_key(|u| {
                let dx = i64::from(u.position().x.to_int() - enemy_pos.x.to_int());
                let dy = i64::from(u.position().y.to_int() - enemy_pos.y.to_int());
                dx * dx + dy * dy
            })
            .expect("enemy melee creep");
        (
            axe_pos,
            creep.observation().id,
            creep.position(),
            enemy.observation().id,
            enemy_pos,
        )
    };
    let project = |c: &Client, pos: Vec2, z_lift: i32| -> [u32; 2] {
        let cam = c
            .camera()
            .camera(at(now_ns), [1280, 720], c.terrain(), Some(axe_pos))
            .expect("camera");
        let z = c.terrain().height_at(pos);
        let ([sx, sy], _) = cam
            .project_screen_q6([
                i64::from(pos.x.raw),
                i64::from(pos.y.raw),
                i64::from(z.raw).saturating_add(i64::from(z_lift << 16)),
            ])
            .expect("project");
        [(sx / 64) as u32, (sy / 64) as u32]
    };
    let creep_px = project(&player, creep_pos, 32);
    let enemy_px = project(&player, enemy_pos, 32);
    let drag_end = [
        if enemy_px[0] >= creep_px[0] {
            (enemy_px[0] + 24).min(1260)
        } else {
            enemy_px[0].saturating_sub(24)
        },
        if enemy_px[1] >= creep_px[1] {
            (enemy_px[1] + 24).min(700)
        } else {
            enemy_px[1].saturating_sub(24)
        },
    ];

    // Confirm a clean click at `creep_px` hits the creep (proving `drag.pressed == Some(creep_id)`),
    // then clear selection back to Axe before testing the shaky drag across the enemy hero.
    for (gesture, pixel) in [
        (Gesture::Move, creep_px),
        (Gesture::Down, creep_px),
        (Gesture::Up, creep_px),
    ] {
        now_ns += 1_000_000;
        let _ = player
            .on_pointer(at(now_ns), Pointer::Mouse, gesture, pixel, false)
            .expect("clean click on creep");
    }
    let clean_selected = player.match_snapshot(at(now_ns)).selected_unit;
    expect(
        clean_selected,
        Expected::contract(
            "baseline click at creep_px must hit the enemy melee creep",
            Some(creep_id),
        ),
    );

    // Press LMB directly on the creep and shake the pointer past the enemy hero on the same tick.
    for (gesture, pixel) in [
        (Gesture::Move, creep_px),
        (Gesture::Down, creep_px),
        (Gesture::Move, drag_end),
        (Gesture::Up, drag_end),
    ] {
        now_ns += 1_000_000;
        let _ = player
            .on_pointer(at(now_ns), Pointer::Mouse, gesture, pixel, false)
            .expect("player shaky click");
    }
    let selected = player.match_snapshot(at(now_ns)).selected_unit;
    expect(
        (selected == Some(creep_id), selected == Some(enemy_id)),
        Expected::contract(
            "when a seated player's slight LMB drag holds no own units, the pressed creep retains priority over a boxed enemy hero",
            (true, false),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
mod chromium {
    use super::*;

    #[test]
    fn web_end_user_index_html_edge_pan_handles_fast_exit_hud_border_and_blur() {
        let native = super::super::deterministic_capture::native_harness();
        let pack_dir = super::super::deterministic_capture::playable_showcase_pack_dir(native);
        let report = gemdota2_testkit::capture::run_end_user_web_edge_pan_check(pack_dir)
            .expect("real Chromium index.html edge-pan E2E");
        eprintln!("EDGE_PAN {report:?}");
        expect(
            (
                report.console_errors.is_empty(),
                report.page_errors.is_empty(),
                report.right_exit_diff > 4.0,
                report.interior_hold_diff < 1.5,
                report.hud_border_exit_diff > 4.0,
                report.minimap_drag_hold_diff < 1.5,
                report.paused_edge_pan_diff > 4.0,
                report.blur_hold_diff < 1.5,
                report.focus_losses,
            ),
            Expected::contract(
                "real Chromium index.html pans on right edge, top HUD border, and during pause; stops on interior return, minimap drag, and window blur, which alone is a lost focus, with zero errors",
                (true, true, true, true, true, true, true, true, [0, 1]),
            ),
        );
    }
}
