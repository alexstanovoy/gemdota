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

    // Verify opening frames (40-byte W3 BUILD_ID preamble + framed Hello) emerge through Presenter::next_outgoing_frame.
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
            "shared presenter queues 40-byte W3 preamble and framed Hello",
            (true, true, true),
        ),
    );

    // Arrow key pan and pointer zoom work cleanly on the shared presenter.
    let _hero = player.frame().hero(SlotId(0)).unwrap();
    presenter
        .on_key(
            at(0),
            "ArrowRight",
            gemdota2_present::Modifiers::default(),
            true,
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
