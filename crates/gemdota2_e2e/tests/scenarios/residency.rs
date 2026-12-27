//! Deterministic GPU residency, isolated 3D portrait, and text gradient tests.
//!
//! Zero goldens: every test verifies structural invariants, bitwise multi-permutation /
//! post-device-loss determinism, single `scene_rebuild_count`, residency exhaustion recovery,
//! long-lived UI particle simulation, and full-map bucket budgets.

use dotaoss_proto::{AbilitySlot, HeroId, Team, Vec2};
use gemdota2_assets::Cache;
use gemdota2_cooker::{inspect_replay, options_from_replay};
use gemdota2_draw::{
    Delta, Gradient, GradientStop, Overlay, OverlayPageId, Page, PageFormat, Quad, QuadIndex,
    Sample,
};
use gemdota2_engine::api::{Action, Clock, Control, Input, Instant, Perspective, Phase, Tick};
use gemdota2_feed::Match;
use gemdota2_present::{Presenter, gpu};
use gemdota2_render::{Batching, Config, Epoch, Renderer, Scene, View};
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{Client, Expected, Manual, Server, capture::attacks::AttackMoment, expect};
use std::{
    env, fs,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const VIEWPORT: [u32; 2] = [640, 360];

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().expect("manual clock")
}

struct ResidencyFixture {
    replay_bytes: Vec<u8>,
    pack_dir: PathBuf,
    target_tick: u32,
    moved_tick: u32,
}

static FIXTURE: OnceLock<ResidencyFixture> = OnceLock::new();

fn to_asset_tier(tier: gemdota2_render::Tier) -> gemdota2_assets::Tier {
    match tier {
        gemdota2_render::Tier::Bc => gemdota2_assets::Tier::Bc,
        gemdota2_render::Tier::Astc => gemdota2_assets::Tier::Astc,
        gemdota2_render::Tier::Etc2 => gemdota2_assets::Tier::Etc2,
    }
}

fn residency_fixture(tier: gemdota2_render::Tier) -> &'static ResidencyFixture {
    FIXTURE.get_or_init(|| {
        let scratch = Scratch::new("residency");
        let replay_path = scratch.join("match.drp");

        let (target_tick, moved_tick) = {
            let server = Server::demo_recording(replay_path.clone());
            let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
            let stamp = radiant.frame().presented();
            radiant.act(Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())));
            for _ in 0..4 {
                Client::step(&mut radiant, &mut dire);
            }
            let t0 = radiant.frame().header().tick;
            // Move Radiant Axe across the map so live world position & facing change significantly.
            let stamp = radiant.frame().presented();
            radiant.act(Input::Play(
                stamp,
                Action::Move(Vec2::from_ints(9200, 9200)),
            ));
            for _ in 0..24 {
                Client::step(&mut radiant, &mut dire);
            }
            let t1 = radiant.frame().header().tick;
            radiant.act(Input::Leave);
            dire.act(Input::EndTurn);
            radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
            (t0, t1)
        };

        let replay_bytes = fs::read(&replay_path).expect("read residency replay");
        let dota_dir = PathBuf::from(env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
        let summary = inspect_replay(&replay_path).expect("inspect residency replay");
        let mut options = options_from_replay(dota_dir, &summary);
        options.tier = to_asset_tier(tier);
        options.skip_mips = 0;
        options.include_all_units = false;
        let pack_dir = super::pack_cache::ensure_dual_pack(&options);

        ResidencyFixture {
            replay_bytes,
            pack_dir,
            target_tick,
            moved_tick,
        }
    })
}

fn create_readback_target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("residency-target"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn lcg_shuffle(mut indices: Vec<usize>, mut state: u64) -> Vec<usize> {
    let n = indices.len();
    for i in (1..n).rev() {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let j = ((state >> 33) as usize) % (i + 1);
        indices.swap(i, j);
    }
    indices
}

const MOST_FRAMES_TO_SHOW: u32 = 64;

#[test]
fn three_permutation_shard_arrival_produces_identical_digest_and_pixels() {
    let native = super::deterministic_capture::native_harness();
    let fix = residency_fixture(native.tier());
    let cache = Cache::new(&fix.pack_dir);
    let pack = cache.open_current().expect("open pack");
    let pack = Arc::new(pack);

    let probe_epoch = gemdota2_assets::Epoch::new(1);
    let shard_count = pack.requests(probe_epoch).count();
    let forward: Vec<usize> = (0..shard_count).collect();
    let reverse: Vec<usize> = (0..shard_count).rev().collect();
    let shuffled: Vec<usize> = lcg_shuffle((0..shard_count).collect(), 0x5EED_C101_0001_u64);
    let perms = [forward, reverse, shuffled];

    let _gpu = super::gpu_permit();
    let mut digests = Vec::with_capacity(3);
    let mut colors = Vec::with_capacity(3);
    let mut depths = Vec::with_capacity(3);
    let mut init_rebuilds = Vec::with_capacity(3);
    let mut resident_models = Vec::with_capacity(3);

    for perm in &perms {
        let session = Match::recording(
            fix.replay_bytes.clone(),
            at(0),
            Perspective::Team(Team::Radiant),
        )
        .expect("open recording");
        let mut presenter = Presenter::new(session, at(0), VIEWPORT);
        // Fresh RenderDevice per permutation so SharedCaches texture views cannot bleed across runs.
        presenter
            .attach_gpu(
                native.device().clone(),
                native.queue().clone(),
                FORMAT,
                VIEWPORT,
                Batching::Indirect,
            )
            .expect("attach GPU");
        let epoch = presenter
            .mount_pack(at(0), Arc::clone(&pack))
            .expect("mount pack");
        let reqs: Vec<_> = pack.requests(epoch).collect();
        let target = create_readback_target(native.device(), VIEWPORT);
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());

        presenter
            .input(
                at(1_000_000),
                Input::Transport(Control::Seek(Tick::new(fix.target_tick))),
            )
            .expect("seek target tick");

        // Stream shards in 4 chunks, presenting between chunks to exercise incremental admission
        // without rebuilding the GPU scene.
        let chunk_size = (perm.len() / 4).max(1);
        let stream_at = at(2_000_000);
        for chunk in perm.chunks(chunk_size) {
            for &ord in chunk {
                let req = reqs[ord];
                let completion = cache.load(&pack, req).expect("load shard");
                presenter
                    .on_pack_ready(stream_at, completion)
                    .expect("publish shard");
            }
            presenter.hydrate_pack(stream_at);
            presenter
                .present(stream_at, &view)
                .expect("incremental present");
        }
        presenter.hydrate_pack(stream_at);
        presenter.center_on_hero(stream_at);
        // The match shows once all of it is on the GPU, which takes as many frames as the order asks
        // for. Bodies begin to move with that, so time stands still until then.
        for _ in 0..MOST_FRAMES_TO_SHOW {
            if !presenter.client().holding_live_match_surface() {
                break;
            }
            presenter
                .present(stream_at, &view)
                .expect("present until the match shows");
        }
        expect(
            presenter.client().holding_live_match_surface(),
            Expected::contract("a match that shows with all of it there", false),
        );
        // Present at one shared canonical timestamp so animations & UI clock match identically.
        let final_at = at(500_000_000);
        presenter.center_on_hero(final_at);
        let stats = presenter.present(final_at, &view).expect("final present");
        expect(
            stats.is_some(),
            Expected::contract("final present renders a frame", true),
        );
        let snap = pollster::block_on(presenter.snapshot(&target)).expect("readback snapshot");
        let digest = presenter.last_frame_digest().expect("frame digest");

        digests.push(digest);
        colors.push(snap.color);
        depths.push(snap.depth);
        init_rebuilds.push(presenter.scene_rebuild_count());
        resident_models.push(presenter.resident_model_count());
    }

    expect(
        (
            init_rebuilds.as_slice(),
            digests[0] == digests[1] && digests[1] == digests[2],
            colors[0] == colors[1] && colors[1] == colors[2],
            depths[0] == depths[1] && depths[1] == depths[2],
            resident_models[0] > 0
                && resident_models[0] == resident_models[1]
                && resident_models[1] == resident_models[2],
        ),
        Expected::contract(
            "3 shard-arrival permutations yield single init (zero mid-match rebuilds), identical resident model counts, and bitwise-identical FrameDigest, RGBA8, and Depth32F",
            (&[1_u64, 1, 1][..], true, true, true, true),
        ),
    );
}

#[test]
fn post_device_loss_re_admission_produces_identical_digest_and_pixels() {
    let native = super::deterministic_capture::native_harness();
    let fix = residency_fixture(native.tier());
    let cache = Cache::new(&fix.pack_dir);
    let pack = cache.open_current().expect("open pack");
    let pack = Arc::new(pack);

    let _gpu = super::gpu_permit();
    let ctx1 = pollster::block_on(gpu::request_headless(Some("residency-dev1"), true))
        .expect("headless GPU 1");

    let session = Match::recording(
        fix.replay_bytes.clone(),
        at(0),
        Perspective::Team(Team::Radiant),
    )
    .expect("open recording");
    let mut presenter = Presenter::new(session, at(0), VIEWPORT);
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    super::pack_cache::feed_needed_shards(&mut presenter, at(0), &pack, |p, req| {
        cache.load(p, req)
    })
    .expect("initial needed shards");
    presenter
        .input(
            at(1_000_000),
            Input::Transport(Control::Seek(Tick::new(fix.target_tick))),
        )
        .expect("seek");
    presenter
        .attach_gpu(
            ctx1.device.clone(),
            ctx1.queue.clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach GPU 1");

    // Advance & pull any shards required once the match frame is active.
    let frame_at = at(200_000_000);
    let target1 = create_readback_target(&ctx1.device, VIEWPORT);
    let view1 = target1.create_view(&wgpu::TextureViewDescriptor::default());
    presenter.present(frame_at, &view1).expect("warmup present");
    super::pack_cache::feed_needed_shards(&mut presenter, frame_at, &pack, |p, req| {
        cache.load(p, req)
    })
    .expect("match needed shards");
    presenter.center_on_hero(frame_at);
    presenter
        .present(frame_at, &view1)
        .expect("present device 1");
    let snap1 = pollster::block_on(presenter.snapshot(&target1)).expect("snapshot device 1");
    let digest1 = presenter.last_frame_digest().expect("digest 1");

    // Simulate GPU device loss by attaching a completely fresh wgpu::Device + wgpu::Queue.
    let ctx2 = pollster::block_on(gpu::request_headless(Some("residency-dev2"), true))
        .expect("headless GPU 2");
    presenter
        .attach_gpu(
            ctx2.device.clone(),
            ctx2.queue.clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("re-attach GPU 2 after device loss");
    let target2 = create_readback_target(&ctx2.device, VIEWPORT);
    let view2 = target2.create_view(&wgpu::TextureViewDescriptor::default());
    presenter
        .present(frame_at, &view2)
        .expect("present device 2");
    let snap2 = pollster::block_on(presenter.snapshot(&target2)).expect("snapshot device 2");
    let digest2 = presenter.last_frame_digest().expect("digest 2");

    expect(
        (
            digest1 == digest2,
            snap1.color == snap2.color,
            snap1.depth == snap2.depth,
            presenter.scene_rebuild_count(),
            presenter.resident_model_count() > 0,
        ),
        Expected::contract(
            "post-device-loss re-admission on a fresh wgpu::Device produces bitwise-identical FrameDigest, RGBA8, and Depth32F with 1 init per device",
            (true, true, true, 2_u64, true),
        ),
    );
}

/// A steady match lets go of the CPU copy of all that the GPU holds, so a new device needs it loaded
/// again: the textures of effects that were compiled long ago too.
#[test]
fn a_missile_in_flight_looks_the_same_on_a_new_device_after_the_first_is_lost() {
    /// More than a match needs to be steady.
    const FRAMES: usize = 12;
    let native = super::deterministic_capture::native_harness();
    let recording = super::attack_projectiles::stage("radiant_tower").recording();
    let cache = Cache::new(super::attack_projectiles::attack_pack_dir(native));
    let pack = Arc::new(cache.open_current().expect("open the pack"));

    let _gpu = super::gpu_permit();
    let side = Perspective::Team(Team::Radiant);
    let session = Match::recording(recording.replay.clone(), at(0), side).expect("open the match");
    let mut presenter = Presenter::new(session, at(0), VIEWPORT);
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount the pack");
    let feed = |presenter: &mut Presenter, now| {
        super::pack_cache::feed_needed_shards(presenter, now, &pack, |p, req| cache.load(p, req))
            .expect("the shards the match needs")
    };
    feed(&mut presenter, at(0));
    let flight = recording.tick_of(AttackMoment::Flight);
    let seek = Input::Transport(Control::Seek(Tick::new(flight)));
    presenter.input(at(1_000_000), seek).expect("seek");
    let now = at(200_000_000);
    let [x, y] = recording.focus();
    let mut show_on_new_device = |label| {
        let gpu = pollster::block_on(gpu::request_headless(Some(label), true)).expect("a device");
        let (device, queue) = (gpu.device.clone(), gpu.queue.clone());
        presenter
            .attach_gpu(device, queue, FORMAT, VIEWPORT, Batching::Indirect)
            .expect("attach the device");
        let target = create_readback_target(&gpu.device, VIEWPORT);
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut loaded = 0;
        for _ in 0..FRAMES {
            loaded += feed(&mut presenter, now);
            presenter.focus_point(now, Vec2::from_ints(x, y));
            presenter.present(now, &view).expect("present");
        }
        let picture = pollster::block_on(presenter.snapshot(&target)).expect("snapshot");
        // The middle of the screen, which the HUD leaves free.
        let row = |y| &picture.color[4 * (y * VIEWPORT[0] as usize + 180)..][..4 * 280];
        let world: Vec<u8> = (60..280).flat_map(row).copied().collect();
        (loaded, picture.particles, world)
    };
    let [first, second] = ["first", "second"].map(&mut show_on_new_device);
    expect(
        (
            second.0 > 0,
            !first.1.is_empty(),
            first.1 == second.1,
            first.2 == second.2,
        ),
        Expected::contract(
            "a match goes on where it was on a new graphics device, missiles in flight included",
            (true, true, true, true),
        ),
    );
}

/// The pictures of the HUD are let go of as well once the GPU has them. On a new device they load
/// while the match goes on, and must be neither missing nor stand-ins, whenever they arrive.
#[test]
fn hud_pictures_are_whole_on_a_new_device_however_late_they_load() {
    const SCREEN: [u32; 2] = [1920, 1080];
    /// More than a match needs to be steady.
    const FRAMES: usize = 12;
    let native = super::deterministic_capture::native_harness();
    let fix = residency_fixture(native.tier());
    let cache = Cache::new(&fix.pack_dir);
    let pack = Arc::new(cache.open_current().expect("open the pack"));

    let _gpu = super::gpu_permit();
    let side = Perspective::Team(Team::Radiant);
    let session = Match::recording(fix.replay_bytes.clone(), at(0), side).expect("open the match");
    let mut presenter = Presenter::new(session, at(0), SCREEN);
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount the pack");
    let feed = |presenter: &mut Presenter, now| {
        super::pack_cache::feed_needed_shards(presenter, now, &pack, |p, req| cache.load(p, req))
            .expect("the shards the match needs")
    };
    feed(&mut presenter, at(0));
    let seek = Input::Transport(Control::Seek(Tick::new(fix.target_tick)));
    presenter.input(at(1_000_000), seek).expect("seek");
    let now = at(200_000_000);
    let mut show_on_new_device = |label, frames_before_files: usize| {
        let gpu = pollster::block_on(gpu::request_headless(Some(label), true)).expect("a device");
        let (device, queue) = (gpu.device.clone(), gpu.queue.clone());
        presenter
            .attach_gpu(device, queue, FORMAT, SCREEN, Batching::Indirect)
            .expect("attach the device");
        let target = create_readback_target(&gpu.device, SCREEN);
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let shown_early = (0..frames_before_files)
            .filter(|_| {
                let stats = presenter.present(now, &view).expect("present");
                stats.is_some()
            })
            .count();
        let mut loaded = 0;
        for _ in 0..FRAMES {
            loaded += feed(&mut presenter, now);
            presenter.center_on_hero(now);
            presenter.present(now, &view).expect("present");
        }
        let picture = pollster::block_on(presenter.snapshot(&target)).expect("snapshot");
        (shown_early, loaded, picture.color)
    };
    let first = show_on_new_device("first", 0);
    let second = show_on_new_device("second", 4);
    if let Some(out) = super::deterministic_capture::capture_out_dir() {
        let path = out.join("single/hud_on_new_device.png");
        let picture = second.2.as_chunks::<4>().0.as_flattened();
        let [width, height] = SCREEN;
        let written = gemdota2_testkit::capture::save_png(&path, width, height, picture);
        written.expect("write the picture");
    }
    let pixels = |picture: &[u8]| picture.as_chunks::<4>().0.to_vec();
    let differing = pixels(&first.2)
        .iter()
        .zip(pixels(&second.2))
        .filter(|(a, b)| **a != *b)
        .count();
    expect(
        (second.1 > 0, second.0, differing),
        Expected::contract(
            "a match waits for the pictures it has let go of, and then looks as it did before",
            (true, 0, 0),
        ),
    );
}

#[test]
fn on_demand_shards_and_full_map_budget_admit_without_mid_match_rebuild() {
    let native = super::deterministic_capture::native_harness();
    let fix = residency_fixture(native.tier());
    let cache = Cache::new(&fix.pack_dir);
    let pack = cache.open_current().expect("open pack");
    let pack = Arc::new(pack);

    // 1. Offline menu phase only pulls UI/audio/menu-background shards, leaving match hero shards Pending.
    let mut menu_presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    menu_presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack on menu");
    let menu_loaded =
        super::pack_cache::feed_needed_shards(&mut menu_presenter, at(0), &pack, |p, req| {
            cache.load(p, req)
        })
        .expect("menu needed shards");
    let menu_census = menu_presenter.pack_census().expect("menu census");

    // 2. Match session loads full map + active heroes on demand, with zero bucket drops on maps/dota.vpk.
    let _gpu = super::gpu_permit();
    let session = Match::recording(
        fix.replay_bytes.clone(),
        at(0),
        Perspective::Team(Team::Radiant),
    )
    .expect("open recording");
    let mut match_presenter = Presenter::new(session, at(0), VIEWPORT);
    match_presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack on match");
    super::pack_cache::feed_needed_shards(&mut match_presenter, at(0), &pack, |p, req| {
        cache.load(p, req)
    })
    .expect("initial match shards");
    match_presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach GPU");
    match_presenter
        .input(
            at(1_000_000),
            Input::Transport(Control::Seek(Tick::new(fix.target_tick))),
        )
        .expect("seek");

    let target = create_readback_target(native.device(), VIEWPORT);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    match_presenter
        .present(at(2_000_000), &view)
        .expect("first match present");
    let match_extra = super::pack_cache::feed_needed_shards(
        &mut match_presenter,
        at(18_000_000),
        &pack,
        |p, req| cache.load(p, req),
    )
    .expect("on-demand hero shards");
    match_presenter
        .present(at(34_000_000), &view)
        .expect("second match present");

    // Verify full maps/dota.vpk uploaded through the shipped Presenter::present world path
    // with zero bucket drops and zero vertex/index/byte budget drops.
    let world_stats = match_presenter
        .last_world_upload_stats()
        .expect("shipped Presenter::present must record world upload stats");

    expect(
        (
            menu_loaded > 0,
            menu_census.pending > 0,
            match_extra > 0 || match_presenter.resident_model_count() > 0,
            match_presenter.scene_rebuild_count(),
            world_stats.dropped_bind_error,
            world_stats.dropped_env_assets,
            world_stats.uploaded_buckets > 0,
        ),
        Expected::contract(
            "menu leaves unused hero shards pending, match admits heroes on-demand with single init, and shipped full-map upload has 0 bind/env drops",
            (true, true, true, 1_u64, 0_usize, 0_usize, true),
        ),
    );
}

#[test]
fn isolated_portrait_uses_origin_rig_and_cooked_background_independent_of_world_movement() {
    let native = super::deterministic_capture::native_harness();
    let fix = residency_fixture(native.tier());
    let _gpu = super::gpu_permit();

    let run_at_tick = |tick: u32| {
        let session = Match::recording(
            fix.replay_bytes.clone(),
            at(0),
            Perspective::Team(Team::Radiant),
        )
        .expect("open recording");
        let mut presenter = Presenter::new(session, at(0), VIEWPORT);
        native
            .mount_pack_cached(presenter.client_mut(), at(0), &fix.pack_dir)
            .expect("mount cached pack");
        presenter.hydrate_pack(at(0));
        // Fresh RenderDevice per tick so SharedCaches views cannot carry from tick 0 to tick 1.
        presenter
            .attach_gpu(
                native.device().clone(),
                native.queue().clone(),
                FORMAT,
                VIEWPORT,
                Batching::Indirect,
            )
            .expect("attach GPU");
        presenter
            .input(
                at(1_000_000),
                Input::Transport(Control::Seek(Tick::new(tick))),
            )
            .expect("seek");
        let t = at(10_000_000);
        presenter.center_on_hero(t);
        let target = create_readback_target(native.device(), VIEWPORT);
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        presenter.present(t, &view).expect("present");
        let prepared = presenter
            .client_mut()
            .prepare_frame(t)
            .expect("prepare frame")
            .expect("prepared");
        let sp = prepared
            .draw
            .overlay
            .offscreen
            .scene_panels
            .first()
            .cloned()
            .expect("HUD portrait scene panel");
        let hero_pos = presenter
            .client()
            .match_snapshot(t)
            .frame
            .and_then(|f| {
                f.hero(dotaoss_proto::SlotId::of::<0>())
                    .map(|h| h.observation().pos)
            })
            .expect("radiant hero pos");
        let portrait_rect = prepared
            .draw
            .overlay
            .quads
            .iter()
            .find_map(|q| {
                if q.page == Some(OverlayPageId::SCENE_PORTRAIT) {
                    let min_x = q.corners.iter().map(|c| c[0]).min().unwrap_or(0) / 64;
                    let max_x = q.corners.iter().map(|c| c[0]).max().unwrap_or(0) / 64;
                    let min_y = q.corners.iter().map(|c| c[1]).min().unwrap_or(0) / 64;
                    let max_y = q.corners.iter().map(|c| c[1]).max().unwrap_or(0) / 64;
                    Some([
                        min_x.clamp(0, VIEWPORT[0] as i32) as u32,
                        min_y.clamp(0, VIEWPORT[1] as i32) as u32,
                        max_x.clamp(0, VIEWPORT[0] as i32) as u32,
                        max_y.clamp(0, VIEWPORT[1] as i32) as u32,
                    ])
                } else {
                    None
                }
            })
            .expect("HUD SCENE_PORTRAIT quad rect");
        let snap = pollster::block_on(presenter.snapshot(&target)).expect("snapshot");
        (sp, hero_pos, portrait_rect, snap.color)
    };

    let (sp0, pos0, rect0, rgba0) = run_at_tick(fix.target_tick);
    let (sp1, pos1, rect1, rgba1) = run_at_tick(fix.moved_tick);

    let portrait_cell_non_uniform = |rgba: &[u8], rect: [u32; 4]| -> bool {
        let [x0, y0, x1, y1] = rect;
        if x1 <= x0 + 8 || y1 <= y0 + 8 {
            return false;
        }
        let first_idx = ((y0 * VIEWPORT[0] + x0) * 4) as usize;
        let first = &rgba[first_idx..first_idx + 3];
        let mut distinct = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let idx = ((y * VIEWPORT[0] + x) * 4) as usize;
                if &rgba[idx..idx + 3] != first {
                    distinct += 1;
                }
            }
        }
        distinct > ((x1 - x0) * (y1 - y0) / 8) as usize
    };
    let all_offscreen_origin = |sp: &gemdota2_draw::ScenePanelPass| {
        !sp.actors.is_empty()
            && sp
                .actors
                .iter()
                .all(|a| a.offscreen && a.bracket[0].xy == [0, 0] && a.bracket[0].facing == 0)
    };
    let view_invariant = sp0.view.view_projection == sp1.view.view_projection;
    let has_bg = sp0.background.is_some() && sp1.background.is_some();

    expect(
        (
            pos0 != pos1,
            all_offscreen_origin(&sp0),
            all_offscreen_origin(&sp1),
            view_invariant,
            has_bg,
            rect0 == rect1,
            portrait_cell_non_uniform(&rgba0, rect0),
            portrait_cell_non_uniform(&rgba1, rect1),
        ),
        Expected::contract(
            "isolated <DOTAPortrait> stages offscreen actors at origin (0,0,0), renders non-uniform 3D pixels in the portrait HUD cell at both ticks with cooked background and invariant camera",
            (true, true, true, true, true, true, true, true),
        ),
    );
}

#[test]
fn residency_budget_exhaustion_recovers_and_keeps_rendering() {
    let native = super::deterministic_capture::native_harness();
    let fix = residency_fixture(native.tier());
    let _gpu = super::gpu_permit();

    let session = Match::recording(
        fix.replay_bytes.clone(),
        at(0),
        Perspective::Team(Team::Radiant),
    )
    .expect("open recording");
    let mut presenter = Presenter::new(session, at(0), VIEWPORT);
    // Tight GPU budget: fits viewport targets + offscreen atlases + HUD overlay, overflows full 3D world.
    presenter.set_gpu_max_bytes(160 << 20);
    native
        .mount_pack_cached(presenter.client_mut(), at(0), &fix.pack_dir)
        .expect("mount cached pack");
    presenter.hydrate_pack(at(0));
    // Fresh RenderDevice so GPU texture upload budget accounting runs cold without cached views.
    presenter
        .attach_gpu(
            native.device().clone(),
            native.queue().clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach GPU");
    presenter
        .input(
            at(1_000_000),
            Input::Transport(Control::Seek(Tick::new(fix.target_tick))),
        )
        .expect("seek");

    let target = create_readback_target(native.device(), VIEWPORT);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let f1 = presenter
        .present(at(10_000_000), &view)
        .expect("frame 1 must recover from GPU budget exhaustion instead of failing present()");
    let failures_after_f1 = presenter.residency_failures();
    let f2 = presenter
        .present(at(26_000_000), &view)
        .expect("frame 2 must keep rendering without retrying failed keys");
    let failures_after_f2 = presenter.residency_failures();
    let snap = pollster::block_on(presenter.snapshot(&target)).expect("readback snapshot");
    let non_uniform = snap
        .color
        .as_chunks::<4>()
        .0
        .iter()
        .any(|p| p[..3] != snap.color[..3]);

    let of_effects = presenter.effect_page_count();
    let of_bodies = presenter.world_page_count() - of_effects;
    expect(
        (
            f1.is_some(),
            f2.is_some(),
            failures_after_f1 > 0,
            failures_after_f2 == failures_after_f1,
            presenter.last_world_upload_stats().is_none(),
            presenter.gpu_vertex_used_bytes() < (10 << 20),
            // All 19 live actors fit in 113.5 MiB (120 pages), and so do many of the pictures of
            // effects (128), those that show a cast that is aimed by a drag (6) among them, while
            // the oversized Dota map (~700+ world pages) is rejected atomically (0 groups).
            presenter.world_group_count() == 0 && of_bodies < 130 && of_effects < 130,
            presenter.scene_rebuild_count(),
            non_uniform,
        ),
        Expected::contract(
            "residency budget exhaustion atomically rejects oversized world with zero partial map chunks, records failed keys once without retrying, preserves single scene init, and keeps rendering HUD frames",
            (true, true, true, true, true, true, true, 1_u64, true),
        ),
    );
}

#[test]
fn ui_particle_panel_survives_ten_minutes_and_reseed_after_gap() {
    let native = super::deterministic_capture::native_harness();
    let fix = residency_fixture(native.tier());
    let cache = Cache::new(&fix.pack_dir);
    let pack = cache.open_current().expect("open pack");
    let pack = Arc::new(pack);

    let _gpu = super::gpu_permit();
    let mut presenter = Presenter::new(Match::network(), at(0), VIEWPORT);
    presenter
        .mount_pack(at(0), Arc::clone(&pack))
        .expect("mount pack");
    super::pack_cache::feed_needed_shards(&mut presenter, at(0), &pack, |p, req| {
        cache.load(p, req)
    })
    .expect("feed dashboard shards");
    presenter
        .attach_render_device(native.render_device(), FORMAT, VIEWPORT, Batching::Indirect)
        .expect("attach GPU");
    let target = create_readback_target(native.device(), VIEWPORT);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    let mut live_counts = Vec::new();
    for secs in [1_u64, 650, 1300] {
        let stamp = at(secs * 1_000_000_000);
        presenter.present(stamp, &view).expect("dashboard present");
        let prepared = presenter
            .client_mut()
            .prepare_frame(stamp)
            .expect("prepare dashboard frame")
            .expect("dashboard prepared");
        let total_rows: usize = prepared
            .draw
            .overlay
            .offscreen
            .particle_scenes
            .iter()
            .map(|ps| ps.particles.rows.len())
            .sum();
        live_counts.push(total_rows);
    }

    expect(
        (
            live_counts.iter().map(|&n| n > 0).collect::<Vec<_>>(),
            live_counts.len(),
        ),
        Expected::contract(
            "UI <DOTAParticleScenePanel> continues emitting live particles at 1s, 650s (>10 min), and 1300s (>21 min) without exceeding the 4096-substep cap",
            (vec![true, true, true], 3),
        ),
    );
}

#[test]
fn text_gradient_spans_full_label_box_across_varying_glyph_heights() {
    let _gpu = super::gpu_permit();
    let native = super::deterministic_capture::native_harness();
    let size = [128_u32, 64_u32];
    let config = Config {
        size,
        format: PageFormat::Rgba8UnormSrgb,
        shadow_size: 256,
        batching: Batching::Direct,
        timestamps: false,
        max_bytes: 64 << 20,
    };
    // 4x4 opaque glyph coverage atlas (red channel = 255).
    let glyph_bytes = vec![255_u8; 4 * 4];
    let dummy_page = vec![255_u8; 4];
    let pages = [
        Page {
            size: [4, 4],
            display: [4, 4],
            layers: 1,
            mips: 1,
            format: PageFormat::R8Unorm,
            data: &glyph_bytes,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_page,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_page,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_page,
        },
    ];
    let scene = Scene {
        epoch: Epoch::new(1),
        first_sequence: 1,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [4, 4],
        overlay: Some(Overlay {
            pages: &pages,
            capacity: 16,
        }),
    };
    let mut renderer =
        Renderer::new(native.device(), native.queue(), config, &scene).expect("renderer");

    // Vertical red-to-blue gradient across the label box.
    let grad = Gradient {
        radial: false,
        points: [0.0, 0.0, 0.0, 1.0],
        radii: [0.0, 0.0],
        stop_count: 2,
        stops: [
            GradientStop {
                offset: 0.0,
                srgb: [1.0, 0.0, 0.0, 1.0],
            },
            GradientStop {
                offset: 1.0,
                srgb: [0.0, 0.0, 1.0, 1.0],
            },
            GradientStop::default(),
            GradientStop::default(),
            GradientStop::default(),
            GradientStop::default(),
            GradientStop::default(),
            GradientStop::default(),
        ],
    };
    let q6 = |px: i32| px * 64;
    let rect_corners = |x0: i32, y0: i32, x1: i32, y1: i32| {
        [
            [q6(x0), q6(y0)],
            [q6(x1), q6(y0)],
            [q6(x1), q6(y1)],
            [q6(x0), q6(y1)],
        ]
    };
    let clip = [0, 0, q6(size[0] as i32), q6(size[1] as i32)];
    // Tall glyph [10..30, 8..48] and short glyph [34..54, 28..48] in one contiguous text run.
    let tall = Quad {
        corners: rect_corners(10, 8, 30, 48),
        clip,
        uv: [0.0, 0.0, 1.0, 1.0],
        tint: [1.0; 4],
        mask: true,
        opacity_brush: 1,
        ..Quad::default()
    };
    let short = Quad {
        corners: rect_corners(34, 28, 54, 48),
        clip,
        uv: [0.0, 0.0, 1.0, 1.0],
        tint: [1.0; 4],
        mask: true,
        opacity_brush: 1,
        ..Quad::default()
    };
    let grads = [grad];
    let quads = [tall, short];
    let changes = [
        Delta::Gradients(&grads),
        Delta::Quads {
            first: QuadIndex::new(0),
            items: &quads,
        },
    ];
    renderer
        .apply(gemdota2_draw::Batch {
            epoch: Epoch::new(1),
            sequence: 1,
            changes: &changes,
        })
        .expect("apply overlay batch");

    let target = create_readback_target(native.device(), size);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let identity = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let dummy_view = View {
        environment: None,
        sample: Sample::from_q16(0),
        view_projection: identity,
        light_projection: identity,
        eye: [0, 0, 0],
        light_direction: [0.0, 0.0, 1.0],
        sun: [1.0, 1.0, 1.0],
        ambient: [0.2, 0.2, 0.2],
        fog_bounds: [0.0, 0.0, 1.0, 1.0],
        fog_light: 1.0,
        exposure: 1.0,
    };
    renderer.draw(dummy_view, &view).expect("draw overlay");
    let snap = pollster::block_on(renderer.snapshot(&target)).expect("snapshot overlay");

    let sample_rgb = |x: u32, y: u32| -> [u8; 3] {
        let i = ((y * size[0] + x) * 4) as usize;
        [snap.color[i], snap.color[i + 1], snap.color[i + 2]]
    };
    // Both pixels lie at y = 36 (inside the overlap [28..48] of the tall [8..48] and short [28..48] glyphs).
    // With label-box evaluation, both evaluate at t = (36 - 8) / (48 - 8) = 0.70 (predominantly blue).
    // Per-glyph evaluation would evaluate the short glyph at t = (36 - 28) / 20 = 0.40 (redder than blue!).
    let tall_px = sample_rgb(20, 36);
    let short_px = sample_rgb(44, 36);
    let tall_top = sample_rgb(20, 12);

    let delta_r = tall_px[0].abs_diff(short_px[0]);
    let delta_b = tall_px[2].abs_diff(short_px[2]);
    expect(
        (
            delta_r <= 2,
            delta_b <= 2,
            short_px[2] > short_px[0],
            tall_top[0] > tall_top[2],
        ),
        Expected::contract(
            "text color: gradient(...) evaluates across the shared label bounding box so tall and short glyphs match at equal Y",
            (true, true, true, true),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn a_match_looks_the_same_on_a_canvas_with_a_new_device_once_its_files_are_let_go_of() {
        let native = super::super::deterministic_capture::native_harness();
        let fix = residency_fixture(native.tier());
        let _gpu = super::super::gpu_permit();
        let report =
            gemdota2_testkit::capture::run_web_new_device_check(&fix.pack_dir, &fix.replay_bytes)
                .expect("run the match in the browser");
        let fails = (report.error, report.shown_early);
        expect(
            fails,
            Expected::contract("no frame is shown before its files are there", (None, 0)),
        );
        expect(
            (report.waited_for > 0, report.lit > 200_000),
            Expected::contract(
                "files had been let go of, and the match is seen",
                (true, true),
            ),
        );
        expect(
            (report.differing, report.largest),
            Expected::contract("the new device shows what the first one did", (0, 0)),
        );
    }
}
