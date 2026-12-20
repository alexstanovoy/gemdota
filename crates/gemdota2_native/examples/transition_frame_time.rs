//! Headless transition frame-time probe (Cold Boot -> Menu -> Demo -> Menu -> Practice -> Menu -> Demo).
//! Measures real wall-clock CPU + GPU-fenced frame times using `NativePackLoader` and `Presenter`.
//! Timings are diagnostics only, never engine input.

use gemdota2_assets::Priority;
use gemdota2_native::loader::NativePackLoader;
use gemdota2_present::api::{
    Batching, Clock, HeroId, HostTime, Instant as EngineInstant, Match, Phase, Presenter,
    TransitionState, gpu,
};
use std::{
    env,
    path::PathBuf,
    time::{Duration, Instant},
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const VIEWPORT: [u32; 2] = [1280, 720];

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
    if !blocking.is_empty() {
        loader.submit(Priority::Blocking, &blocking);
    }
    if !prefetch.is_empty() {
        loader.submit(Priority::Prefetch, &prefetch);
    }
    count
}

#[expect(
    clippy::disallowed_methods,
    reason = "headless transition frame-time timing harness"
)]
fn measure_transition(
    label: &str,
    device: &wgpu::Device,
    view: &wgpu::TextureView,
    presenter: &mut Presenter,
    loader: &mut NativePackLoader,
    sim: &mut SimClock,
    launch: impl FnOnce(&mut Presenter, EngineInstant),
) {
    let t_launch = Instant::now();
    launch(presenter, sim.next());
    let launch_ms = t_launch.elapsed().as_secs_f64() * 1000.0;
    let mut waiting_ms = Vec::<f64>::new();
    let mut commit_ms = 0.0_f64;
    let mut steady_ms = Vec::<f64>::new();
    let total_start = Instant::now();
    let mut committed = false;
    for _ in 0..600 {
        let f_start = Instant::now();
        let _ = pump_one(presenter, loader, sim);
        let was_playing = presenter.phase() == Phase::Playing;
        let _ = presenter
            .present(sim.next(), view)
            .expect("present transition");
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(30)),
            })
            .expect("gpu wait");
        let dt = f_start.elapsed().as_secs_f64() * 1000.0;
        let now_playing = presenter.phase() == Phase::Playing;
        if !was_playing && now_playing {
            commit_ms = dt;
            committed = true;
        } else if !committed {
            waiting_ms.push(dt);
            if matches!(
                presenter.transition_state(),
                TransitionState::Waiting { .. }
            ) && !presenter.desired_shard_requests().is_empty()
            {
                std::thread::sleep(Duration::from_millis(1));
            }
        } else {
            steady_ms.push(dt);
            if steady_ms.len() >= 10 {
                break;
            }
        }
    }
    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    waiting_ms.sort_by(f64::total_cmp);
    steady_ms.sort_by(f64::total_cmp);
    let pct = |xs: &[f64], p: usize| -> f64 {
        if xs.is_empty() {
            0.0
        } else {
            xs[(xs.len() * p).div_ceil(100).saturating_sub(1)]
        }
    };
    println!(
        "TRANSITION {label} launch_ms={launch_ms:.2} wait_frames={} wait_p50={:.2} wait_p95={:.2} wait_max={:.2} commit_ms={commit_ms:.2} steady_max={:.2} total_ms={total_ms:.2} rebuilds={} groups={} world_chunks={} res_fail={}",
        waiting_ms.len(),
        pct(&waiting_ms, 50),
        pct(&waiting_ms, 95),
        pct(&waiting_ms, 100),
        pct(&steady_ms, 100),
        presenter.scene_rebuild_count(),
        presenter.world_group_count(),
        presenter
            .last_world_upload_stats()
            .map_or(0, |s| s.uploaded_chunks + s.instanced_models),
        presenter.residency_failures(),
    );
}

#[expect(
    clippy::disallowed_methods,
    reason = "headless transition frame-time timing harness"
)]
fn main() {
    let pack_dir = env::args()
        .nth(1)
        .or_else(|| env::var("GEMDOTA_PROBE_PACK").ok())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let cache = env::var("GEMDOTA_PACK_CACHE")
                .expect("pass PACK_DIR arg or set GEMDOTA_PACK_CACHE");
            let mut best: Option<(u64, PathBuf)> = None;
            for entry in std::fs::read_dir(&cache)
                .expect("read GEMDOTA_PACK_CACHE")
                .flatten()
            {
                let p = entry.path();
                if p.join("pack.desc").is_file()
                    && let Ok(meta) = std::fs::metadata(p.join("pack.bin"))
                {
                    let len = meta.len();
                    if best.as_ref().is_none_or(|(b, _)| len > *b) {
                        best = Some((len, p));
                    }
                }
            }
            best.expect("no pack directory in GEMDOTA_PACK_CACHE").1
        });

    println!("probe_pack={}", pack_dir.display());
    let ctx = pollster::block_on(gpu::request_headless(
        Some("gemdota2-transition-probe"),
        false,
    ))
    .expect("headless GPU");
    let target = ctx.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("transition-probe-target"),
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

    let origin = Instant::now();
    let mut sim = SimClock::new();

    let open_start = Instant::now();
    let (mut loader, pack, desc) = NativePackLoader::open(&pack_dir).expect("open pack");
    let open_ms = open_start.elapsed().as_secs_f64() * 1000.0;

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
        .mount_pack(sim.next(), pack, Some(desc))
        .expect("mount pack");
    loader.bind_epoch(epoch);
    let init_reqs = presenter.desired_shard_requests();
    loader.submit(Priority::Blocking, &init_reqs);

    // 1. Cold boot -> Menu ready + first Menu frame.
    let boot_start = Instant::now();
    while !presenter.is_screen_ready() {
        pump_one(&mut presenter, &mut loader, &mut sim);
        if !presenter.is_screen_ready() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let menu_ready_ms = boot_start.elapsed().as_secs_f64() * 1000.0;
    let t0 = Instant::now();
    let _ = presenter.present(sim.next(), &view).expect("menu frame 1");
    ctx.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(30)),
        })
        .expect("gpu wait");
    let menu_frame1_ms = t0.elapsed().as_secs_f64() * 1000.0;
    for _ in 0..4 {
        let _ = presenter.present(sim.next(), &view).expect("menu");
        ctx.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(30)),
            })
            .expect("gpu wait");
    }
    println!(
        "BOOT open_desc_ms={open_ms:.2} menu_ready_ms={menu_ready_ms:.2} menu_frame1_ms={menu_frame1_ms:.2} total_ms={:.2}",
        origin.elapsed().as_secs_f64() * 1000.0
    );

    // 2. Menu -> Demo (Shadow Fiend).
    measure_transition(
        "menu_to_demo",
        &ctx.device,
        &view,
        &mut presenter,
        &mut loader,
        &mut sim,
        |p, at| {
            p.launch_demo(at, HeroId::SHADOW_FIEND)
                .expect("launch demo")
        },
    );

    // 3. Demo -> Menu.
    let leave_start = Instant::now();
    presenter.client_mut().leave_to_dashboard(sim.next());
    let _ = presenter.present(sim.next(), &view).expect("demo to menu");
    ctx.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(30)),
        })
        .expect("gpu wait");
    println!(
        "RETURN demo_to_menu_ms={:.2} rebuilds={}",
        leave_start.elapsed().as_secs_f64() * 1000.0,
        presenter.scene_rebuild_count()
    );

    // 4. Menu -> Practice (Lina, full Dota map).
    measure_transition(
        "menu_to_practice",
        &ctx.device,
        &view,
        &mut presenter,
        &mut loader,
        &mut sim,
        |p, at| {
            p.launch_practice(at, HeroId::LINA)
                .expect("launch practice")
        },
    );

    // 5. Practice -> Menu -> Demo (map switch back to Demo).
    presenter.client_mut().leave_to_dashboard(sim.next());
    let _ = presenter.present(sim.next(), &view).expect("menu");
    measure_transition(
        "practice_to_menu_to_demo",
        &ctx.device,
        &view,
        &mut presenter,
        &mut loader,
        &mut sim,
        |p, at| {
            p.launch_demo(at, HeroId::SHADOW_FIEND)
                .expect("launch demo")
        },
    );
}
