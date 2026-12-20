//! Committed reproducible headless Native Vulkan transition benchmark.
//!
//! Measures 3 isolated fresh-start user scenarios (warm local Pack v13 CAS store, zero network):
//!   1. `boot_to_menu`     — Cold Boot -> Main Menu (1st GPU-fenced Menu frame)
//!   2. `menu_to_demo`     — 1st cold transition from fresh Menu -> Hero Demo (Shadow Fiend)
//!   3. `menu_to_all_pick` — 1st cold transition from fresh Menu -> Full 5v5 10-Hero All Pick on the full `dota` 1,027-chunk map
//!
//! Usage:
//!   cargo run --release -p gemdota2_native --example transition_frame_time -- [PACK_DIR] [--json] [--assert-budgets]

use gemdota2_native::loader::NativePackLoader;
use gemdota2_present::api::{
    Batching, Clock, HeroId, HostTime, Instant as EngineInstant, Match, Phase, Presenter,
    TransitionState, gpu, resolve_hero_name,
};
use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const VIEWPORT: [u32; 2] = [1280, 720];

const ALL_PICK_ROSTER: [&str; 10] = [
    "axe",
    "lina",
    "nevermore",
    "juggernaut",
    "crystal_maiden",
    "pudge",
    "invoker",
    "sven",
    "phantom_assassin",
    "lion",
];

// Pinned Wave P3 Native Vulkan regression ceilings (~25-35% above measured P3 baseline;
// Wave P4 tightens all 3 transitions strictly to < 1,000 ms).
const P3_BUDGET_BOOT_TO_MENU_MS: f64 = 500.0;
const P3_BUDGET_MENU_TO_DEMO_MS: f64 = 2_500.0;
const P3_BUDGET_MENU_TO_ALL_PICK_MS: f64 = 4_000.0;
const P3_BUDGET_RETURN_TO_MENU_MS: f64 = 300.0;
const P3_BUDGET_SETTINGS_OPEN_MS: f64 = 150.0;

struct SimClock {
    clock: Clock<HostTime>,
    sim_ms: u64,
}

impl SimClock {
    fn new() -> Self {
        Self {
            clock: Clock::new(HostTime::measured(Duration::ZERO)),
            sim_ms: 0,
        }
    }

    fn next(&mut self) -> EngineInstant {
        self.sim_ms += 16;
        *self.clock.port_mut() = HostTime::measured(Duration::from_millis(self.sim_ms));
        self.clock.now().expect("monotonic clock")
    }
}

struct BootMetrics {
    open_manifest_ms: f64,
    menu_ready_ms: f64,
    menu_frame1_ms: f64,
    total_ms: f64,
    rebuilds: u64,
    pop_in: u32,
    residency_failures: u64,
    settings_open_ms: f64,
    settings_close_ms: f64,
}

struct TransitionMetrics {
    launch_ms: f64,
    wait_frames: usize,
    wait_p50_ms: f64,
    wait_p95_ms: f64,
    wait_max_ms: f64,
    commit_ms: f64,
    transition_ms: f64,
    steady_max_ms: f64,
    return_to_menu_ms: f64,
    pop_in: u32,
    rebuilds: u64,
    world_groups: usize,
    world_chunks: usize,
    residency_failures: u64,
    hero_count: usize,
}

fn gpu_wait(device: &wgpu::Device) {
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(30)),
        })
        .expect("gpu wait");
}

fn pump_one(presenter: &mut Presenter, loader: &mut NativePackLoader, sim: &mut SimClock) -> usize {
    let done = loader.drain();
    let count = done.len();
    for (request, result) in done {
        let at = sim.next();
        match result {
            Ok(c) => {
                presenter.on_pack_ready(at, c).expect("publish pack shard");
            }
            Err(rejected) => {
                presenter
                    .on_pack_failed(at, request, rejected)
                    .expect("record failed pack shard");
            }
        }
    }
    if count > 0 {
        presenter.hydrate_pack(sim.next());
    }
    let (blocking, prefetch) = presenter.desired_shard_requests_prioritized();
    loader.sync_wants(&blocking, &prefetch);
    count
}

#[expect(
    clippy::disallowed_methods,
    reason = "headless transition frame-time timing harness"
)]
fn boot_fresh_menu(
    pack_dir: &Path,
    ctx: &gpu::GpuContext,
    view: &wgpu::TextureView,
) -> (Presenter, NativePackLoader, SimClock, BootMetrics) {
    let origin = Instant::now();
    let mut sim = SimClock::new();

    let open_start = Instant::now();
    let (mut loader, pack) = NativePackLoader::open(pack_dir).expect("open pack");
    let open_manifest_ms = open_start.elapsed().as_secs_f64() * 1000.0;

    let mut presenter = Presenter::new(Match::network(), sim.next(), VIEWPORT);
    presenter
        .attach_gpu(
            ctx.device.clone(),
            ctx.queue.clone(),
            FORMAT,
            VIEWPORT,
            Batching::Indirect,
        )
        .expect("attach GPU");
    let epoch = presenter
        .mount_pack(sim.next(), std::sync::Arc::clone(&pack))
        .expect("mount pack");
    loader.bind_epoch(epoch);
    let init_reqs = presenter.desired_shard_requests();
    loader.sync_wants(&init_reqs, &[]);

    let boot_start = Instant::now();
    let mut pop_in = 0_u32;
    while !presenter.is_screen_ready() {
        pump_one(&mut presenter, &mut loader, &mut sim);
        if !presenter.is_screen_ready() {
            loader.wait_timeout(Duration::from_millis(2));
        }
    }
    let menu_ready_ms = boot_start.elapsed().as_secs_f64() * 1000.0;

    let t0 = Instant::now();
    let presented = presenter.present(sim.next(), view).expect("menu frame 1");
    gpu_wait(&ctx.device);
    let menu_frame1_ms = t0.elapsed().as_secs_f64() * 1000.0;
    if presented.is_none() || !presenter.is_screen_ready() {
        pop_in += 1;
    }
    let total_ms = origin.elapsed().as_secs_f64() * 1000.0;

    // Settle 3 idle Menu frames so background Settings pre-mount finishes cleanly.
    for _ in 0..3 {
        pump_one(&mut presenter, &mut loader, &mut sim);
        let _ = presenter.present(sim.next(), view).expect("settle menu");
        gpu_wait(&ctx.device);
    }

    let set_open = Instant::now();
    presenter.open_settings(true);
    let _ = presenter.present(sim.next(), view).expect("settings open");
    gpu_wait(&ctx.device);
    let settings_open_ms = set_open.elapsed().as_secs_f64() * 1000.0;

    let set_close = Instant::now();
    presenter.open_settings(false);
    let _ = presenter.present(sim.next(), view).expect("settings close");
    gpu_wait(&ctx.device);
    let settings_close_ms = set_close.elapsed().as_secs_f64() * 1000.0;

    let metrics = BootMetrics {
        open_manifest_ms,
        menu_ready_ms,
        menu_frame1_ms,
        total_ms,
        rebuilds: presenter.scene_rebuild_count(),
        pop_in,
        residency_failures: presenter.residency_failures(),
        settings_open_ms,
        settings_close_ms,
    };
    (presenter, loader, sim, metrics)
}

#[expect(
    clippy::disallowed_methods,
    reason = "headless transition frame-time timing harness"
)]
fn measure_transition(
    device: &wgpu::Device,
    view: &wgpu::TextureView,
    presenter: &mut Presenter,
    loader: &mut NativePackLoader,
    sim: &mut SimClock,
    hero_count: usize,
    launch: impl FnOnce(&mut Presenter, EngineInstant),
) -> TransitionMetrics {
    let t_launch = Instant::now();
    launch(presenter, sim.next());
    let launch_ms = t_launch.elapsed().as_secs_f64() * 1000.0;
    let mut waiting_ms = Vec::<f64>::new();
    let mut commit_ms = 0.0_f64;
    let mut transition_ms = 0.0_f64;
    let mut steady_ms = Vec::<f64>::new();
    let mut pop_in = 0_u32;
    let total_start = Instant::now();
    let mut committed = false;

    for _ in 0..1200 {
        let f_start = Instant::now();
        let _ = pump_one(presenter, loader, sim);
        let was_playing = presenter.phase() == Phase::Playing;
        let _ = presenter
            .present(sim.next(), view)
            .expect("present transition");
        gpu_wait(device);
        let dt = f_start.elapsed().as_secs_f64() * 1000.0;
        let now_playing = presenter.phase() == Phase::Playing;
        if now_playing && !presenter.is_screen_ready() {
            pop_in += 1;
        }
        if !was_playing && now_playing {
            commit_ms = dt;
            transition_ms = total_start.elapsed().as_secs_f64() * 1000.0;
            committed = true;
        } else if !committed {
            waiting_ms.push(dt);
            if matches!(
                presenter.transition_state(),
                TransitionState::Waiting { .. }
            ) && !presenter.desired_shard_requests().is_empty()
            {
                loader.wait_timeout(Duration::from_millis(1));
            }
        } else {
            steady_ms.push(dt);
            if steady_ms.len() >= 8 {
                break;
            }
        }
    }
    assert!(committed, "transition never committed to Phase::Playing");

    let leave_start = Instant::now();
    presenter.client_mut().leave_to_dashboard(sim.next());
    let _ = presenter.present(sim.next(), view).expect("return to menu");
    gpu_wait(device);
    let return_to_menu_ms = leave_start.elapsed().as_secs_f64() * 1000.0;

    waiting_ms.sort_by(f64::total_cmp);
    steady_ms.sort_by(f64::total_cmp);
    let pct = |xs: &[f64], p: usize| -> f64 {
        if xs.is_empty() {
            0.0
        } else {
            xs[(xs.len() * p).div_ceil(100).saturating_sub(1)]
        }
    };
    TransitionMetrics {
        launch_ms,
        wait_frames: waiting_ms.len(),
        wait_p50_ms: pct(&waiting_ms, 50),
        wait_p95_ms: pct(&waiting_ms, 95),
        wait_max_ms: pct(&waiting_ms, 100),
        commit_ms,
        transition_ms,
        steady_max_ms: pct(&steady_ms, 100),
        return_to_menu_ms,
        pop_in,
        rebuilds: presenter.scene_rebuild_count(),
        world_groups: presenter.world_group_count(),
        world_chunks: presenter
            .last_world_upload_stats()
            .map_or(0, |s| s.uploaded_chunks + s.instanced_models),
        residency_failures: presenter.residency_failures(),
        hero_count,
    }
}

fn discover_pack_dir() -> PathBuf {
    if let Ok(p) = env::var("GEMDOTA_PROBE_PACK")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    let cache =
        env::var("GEMDOTA_PACK_CACHE").expect("pass PACK_DIR arg or set GEMDOTA_PACK_CACHE");
    let mut best: Option<(u64, std::time::SystemTime, PathBuf)> = None;
    let mut scan_root = |dir: PathBuf| {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let current_path = p.join("current.json");
                let Ok(text) = std::fs::read_to_string(&current_path) else {
                    continue;
                };
                if gemdota2_assets::CurrentIndex::from_json(&text).is_err() {
                    continue;
                }
                let Ok(mtime) = std::fs::metadata(&current_path).and_then(|m| m.modified()) else {
                    continue;
                };
                if let Ok(blobs) = std::fs::read_dir(p.join("blobs")) {
                    let len: u64 = blobs
                        .flatten()
                        .filter_map(|e| e.metadata().ok().map(|m| m.len()))
                        .sum();
                    if best.as_ref().is_none_or(|(b_len, b_mt, _)| {
                        (len >= 1_000_000_000, mtime, len)
                            > (*b_len >= 1_000_000_000, *b_mt, *b_len)
                    }) {
                        best = Some((len, mtime, p));
                    }
                }
            }
        }
    };
    let cache_path = PathBuf::from(&cache);
    scan_root(cache_path.join("v13-g45"));
    scan_root(cache_path);
    best.expect("no ABI-compatible Pack v13 store directory found in GEMDOTA_PACK_CACHE")
        .2
}

fn transition_to_json(m: &TransitionMetrics) -> String {
    format!(
        "{{\"launch_ms\":{:.2},\"wait_frames\":{},\"wait_p50_ms\":{:.2},\"wait_p95_ms\":{:.2},\"wait_max_ms\":{:.2},\"commit_ms\":{:.2},\"transition_ms\":{:.2},\"steady_max_ms\":{:.2},\"return_to_menu_ms\":{:.2},\"pop_in\":{},\"rebuilds\":{},\"world_groups\":{},\"world_chunks\":{},\"residency_failures\":{},\"hero_count\":{}}}",
        m.launch_ms,
        m.wait_frames,
        m.wait_p50_ms,
        m.wait_p95_ms,
        m.wait_max_ms,
        m.commit_ms,
        m.transition_ms,
        m.steady_max_ms,
        m.return_to_menu_ms,
        m.pop_in,
        m.rebuilds,
        m.world_groups,
        m.world_chunks,
        m.residency_failures,
        m.hero_count,
    )
}

fn main() -> ExitCode {
    let mut json_mode = false;
    let mut assert_budgets = false;
    let mut positional_pack: Option<PathBuf> = None;
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--json" => json_mode = true,
            "--assert-budgets" => assert_budgets = true,
            other if !other.starts_with('-') && positional_pack.is_none() => {
                positional_pack = Some(PathBuf::from(other));
            }
            other => {
                eprintln!("unknown argument: {other}");
                return ExitCode::FAILURE;
            }
        }
    }
    let pack_dir = positional_pack.unwrap_or_else(discover_pack_dir);

    let all_pick_heroes: [HeroId; 10] = ALL_PICK_ROSTER
        .map(|name| resolve_hero_name(name).unwrap_or_else(|| panic!("unknown hero {name}")));

    let ctx = pollster::block_on(gpu::request_headless(
        Some("gemdota2-transition-bench"),
        false,
    ))
    .expect("headless GPU");
    let target = ctx.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("transition-bench-target"),
        size: wgpu::Extent3d {
            width: VIEWPORT[0],
            height: VIEWPORT[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());

    // Scenario 1: Isolated Cold Boot -> Main Menu.
    let (mut p_demo, mut l_demo, mut s_demo, boot) = boot_fresh_menu(&pack_dir, &ctx, &view);

    // Scenario 2: 1st cold transition from fresh Menu -> Hero Demo (Shadow Fiend).
    let demo = measure_transition(
        &ctx.device,
        &view,
        &mut p_demo,
        &mut l_demo,
        &mut s_demo,
        1,
        |p, at| {
            p.launch_demo(at, HeroId::SHADOW_FIEND)
                .expect("launch demo")
        },
    );
    drop(p_demo);
    drop(l_demo);

    // Scenario 3: Completely fresh Menu -> Full 5v5 10-Hero All Pick on full `dota` map.
    let (mut p_ap, mut l_ap, mut s_ap, _) = boot_fresh_menu(&pack_dir, &ctx, &view);
    let all_pick = measure_transition(
        &ctx.device,
        &view,
        &mut p_ap,
        &mut l_ap,
        &mut s_ap,
        10,
        |p, at| {
            p.launch_all_pick_5v5(at, all_pick_heroes)
                .expect("launch 5v5 all pick")
        },
    );

    if json_mode {
        let pack_escaped = pack_dir
            .display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let adapter_escaped = format!("{} ({:?})", ctx.info.name, ctx.info.backend)
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        println!(
            "{{\"backend\":\"native-vulkan\",\"adapter\":\"{adapter_escaped}\",\"pack_dir\":\"{pack_escaped}\",\"boot_to_menu\":{{\"open_manifest_ms\":{:.2},\"menu_ready_ms\":{:.2},\"menu_frame1_ms\":{:.2},\"total_ms\":{:.2},\"rebuilds\":{},\"pop_in\":{},\"residency_failures\":{},\"settings_open_ms\":{:.2},\"settings_close_ms\":{:.2}}},\"menu_to_demo\":{},\"menu_to_all_pick\":{}}}",
            boot.open_manifest_ms,
            boot.menu_ready_ms,
            boot.menu_frame1_ms,
            boot.total_ms,
            boot.rebuilds,
            boot.pop_in,
            boot.residency_failures,
            boot.settings_open_ms,
            boot.settings_close_ms,
            transition_to_json(&demo),
            transition_to_json(&all_pick),
        );
    } else {
        println!("probe_pack={}", pack_dir.display());
        println!(
            "BOOT_TO_MENU open_manifest_ms={:.2} menu_ready_ms={:.2} menu_frame1_ms={:.2} total_ms={:.2} settings_open_ms={:.2} pop_in={} rebuilds={} res_fail={}",
            boot.open_manifest_ms,
            boot.menu_ready_ms,
            boot.menu_frame1_ms,
            boot.total_ms,
            boot.settings_open_ms,
            boot.pop_in,
            boot.rebuilds,
            boot.residency_failures,
        );
        println!(
            "MENU_TO_DEMO transition_ms={:.2} wait_frames={} wait_p95={:.2} commit_ms={:.2} return_ms={:.2} pop_in={} rebuilds={} world_chunks={} res_fail={}",
            demo.transition_ms,
            demo.wait_frames,
            demo.wait_p95_ms,
            demo.commit_ms,
            demo.return_to_menu_ms,
            demo.pop_in,
            demo.rebuilds,
            demo.world_chunks,
            demo.residency_failures,
        );
        println!(
            "MENU_TO_ALL_PICK_5V5 heroes={} transition_ms={:.2} wait_frames={} wait_p95={:.2} commit_ms={:.2} return_ms={:.2} pop_in={} rebuilds={} world_chunks={} res_fail={}",
            all_pick.hero_count,
            all_pick.transition_ms,
            all_pick.wait_frames,
            all_pick.wait_p95_ms,
            all_pick.commit_ms,
            all_pick.return_to_menu_ms,
            all_pick.pop_in,
            all_pick.rebuilds,
            all_pick.world_chunks,
            all_pick.residency_failures,
        );
    }

    if assert_budgets {
        let mut violations = Vec::new();
        if boot.pop_in != 0 || demo.pop_in != 0 || all_pick.pop_in != 0 {
            violations.push(format!(
                "pop_in must be 0 (boot={}, demo={}, all_pick={})",
                boot.pop_in, demo.pop_in, all_pick.pop_in
            ));
        }
        if boot.rebuilds != 1 || demo.rebuilds != 1 || all_pick.rebuilds != 1 {
            violations.push(format!(
                "rebuilds must be 1 (boot={}, demo={}, all_pick={})",
                boot.rebuilds, demo.rebuilds, all_pick.rebuilds
            ));
        }
        if boot.residency_failures != 0
            || demo.residency_failures != 0
            || all_pick.residency_failures != 0
        {
            violations.push(format!(
                "residency_failures must be 0 (boot={}, demo={}, all_pick={})",
                boot.residency_failures, demo.residency_failures, all_pick.residency_failures
            ));
        }
        if all_pick.world_chunks < 500 {
            violations.push(format!(
                "menu_to_all_pick must load full dota map chunks (got {})",
                all_pick.world_chunks
            ));
        }
        if boot.total_ms > P3_BUDGET_BOOT_TO_MENU_MS {
            violations.push(format!(
                "boot_to_menu total_ms {:.2} > P3 budget {:.2}",
                boot.total_ms, P3_BUDGET_BOOT_TO_MENU_MS
            ));
        }
        if demo.transition_ms > P3_BUDGET_MENU_TO_DEMO_MS {
            violations.push(format!(
                "menu_to_demo transition_ms {:.2} > P3 budget {:.2}",
                demo.transition_ms, P3_BUDGET_MENU_TO_DEMO_MS
            ));
        }
        if all_pick.transition_ms > P3_BUDGET_MENU_TO_ALL_PICK_MS {
            violations.push(format!(
                "menu_to_all_pick transition_ms {:.2} > P3 budget {:.2}",
                all_pick.transition_ms, P3_BUDGET_MENU_TO_ALL_PICK_MS
            ));
        }
        if boot.settings_open_ms > P3_BUDGET_SETTINGS_OPEN_MS {
            violations.push(format!(
                "settings_open_ms {:.2} > P3 budget {:.2}",
                boot.settings_open_ms, P3_BUDGET_SETTINGS_OPEN_MS
            ));
        }
        if demo.return_to_menu_ms > P3_BUDGET_RETURN_TO_MENU_MS
            || all_pick.return_to_menu_ms > P3_BUDGET_RETURN_TO_MENU_MS
        {
            violations.push(format!(
                "return_to_menu_ms (demo={:.2}, all_pick={:.2}) > P3 budget {:.2}",
                demo.return_to_menu_ms, all_pick.return_to_menu_ms, P3_BUDGET_RETURN_TO_MENU_MS
            ));
        }
        if !violations.is_empty() {
            for v in &violations {
                eprintln!("BUDGET FAILURE: {v}");
            }
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
