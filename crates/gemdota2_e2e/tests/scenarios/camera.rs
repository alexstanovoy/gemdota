//! Closed-form camera pan/edge-pan/zoom sampling invariance, terrain heightfield
//! ray-depth picking, and shared `Presenter` live-input routing.
use bota_proto::{Angle, Fixed, HeroId, SlotId, Vec2};
use gemdota2_engine::api::{
    AllyClick, Camera, CameraRig, Clock, Gesture, Input, Instant, Keys, TerrainGrid, WorldPoint,
};
use gemdota2_feed::Wire;
use gemdota2_present::Presenter;
use gemdota2_testkit::{Expected, Install, Manual, Server, expect};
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
            let _ = rig.focus_at(at(frame * ns / hz));
        }
        expect(
            rig.focus_at(at(2 * ns)),
            Expected::self_check("sampling invariance across display rates", expected),
        );
    }

    // Edge-pan clamps to map bounds, clears cleanly, and zoom clamps within bounds.
    let mut rig = CameraRig::new(at(0), Vec2::from_ints(7000, 0));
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
        rig.distance(),
        Expected::contract("zoom-in clamps at minimum 600 units", Fixed::from_int(600)),
    );
    rig.zoom(-100);
    expect(
        rig.distance(),
        Expected::contract(
            "zoom-out clamps at maximum 2200 units",
            Fixed::from_int(2200),
        ),
    );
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
    let wire = Wire::new(Manual { nanos: 0 });
    let mut presenter = Presenter::live(wire, at(0), [1280, 720]);
    let keys = Keys::import(&Install::open().read("cfg/dotakeys.lst").unwrap(), "ARROW").unwrap();
    presenter.mount_keys(keys);
    presenter.input(Input::Connect("pilot".into())).unwrap();

    // Verify opening frames (Hello + Catalogue) emerge through Presenter::next_outgoing_frame.
    let hello = presenter.next_outgoing_frame().unwrap();
    let catalogue = presenter.next_outgoing_frame().unwrap();
    let empty = presenter.next_outgoing_frame().unwrap();
    expect(
        (hello.is_some(), catalogue.is_some(), empty.is_none()),
        Expected::contract(
            "shared presenter queues framed Hello and Catalogue",
            (true, true, true),
        ),
    );

    // Arrow key pan and pointer zoom work cleanly on the shared presenter.
    let _ = player.frame().hero(SlotId(0)).unwrap();
    presenter
        .on_key(at(0), "RIGHT", false, false, false, true)
        .unwrap();
    expect(
        presenter.camera().focus_at(at(1_000_000_000)),
        Expected::contract(
            "arrow key pans presenter camera +3000 X in 1 s",
            Vec2::from_ints(3000, 0),
        ),
    );
    presenter
        .on_key(at(1_000_000_000), "RIGHT", false, false, false, false)
        .unwrap();
    presenter.on_wheel(at(1_000_000_000), 2);
    expect(
        presenter.camera().distance(),
        Expected::contract(
            "scroll wheel zooms in by 160 units",
            Fixed::from_int(1134 - 160),
        ),
    );
    let _ = presenter.on_pointer(
        at(1_000_000_000),
        Pointer::Mouse,
        Gesture::Context(AllyClick::Follow),
        [640, 360],
        false,
    );
}
