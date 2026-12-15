//! Native end-to-end renderer fixture. Keep private exports under target/.
#[cfg(not(target_arch = "wasm32"))]
pub mod fixture;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../tests/support/gpu.rs"]
mod gpu;

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use fixture::{Fixture, SIZE};
    use gemdota2_render::Batching;
    let args = std::env::args().collect::<Vec<_>>();
    let path = args.get(2).expect("match_scene cook|capture|time FILE");
    #[cfg(feature = "snapshot")]
    if args[1] == "sweep" {
        fixture::cook::sweep::run(std::path::Path::new(path));
        return;
    }
    if args[1] == "cook" {
        let scene = fixture::cook::build();
        let bytes = scene.encode();
        println!("frozen {} bytes", bytes.len());
        std::fs::write(path, bytes).unwrap();
        return;
    }
    let scene = Fixture::decode(&std::fs::read(path).unwrap()).unwrap();
    let config = gpu::config(SIZE, Batching::Indirect);
    let (device, queue) = pollster::block_on(gpu::device());
    let output = gpu::output(&device, config);
    let attachment = output.create_view(&Default::default());
    let count = scene.units.iter().map(|u| u.slots.len()).sum::<usize>();
    println!(
        "{} model pools, {count} bodies, {} particles in {} groups, {} materials {} pages",
        scene.units.len(),
        scene.rows.len() / size_of::<gemdota2_render::particles::Particle>(),
        scene.sprites.len(),
        scene.materials.len(),
        scene.pages.len()
    );
    println!(
        "world triangles {} animated triangles {}",
        scene
            .world
            .iter()
            .map(|g| g.indices.len() / 3)
            .sum::<usize>(),
        scene
            .units
            .iter()
            .map(|u| u
                .geometry
                .iter()
                .map(|g| g.indices.len() / 3)
                .sum::<usize>()
                * u.slots.len())
            .sum::<usize>()
    );
    let mut renderer = scene.build(&device, &queue, config.format, true).unwrap();
    println!(
        "logical GPU bytes {} incl clip and effect buffers",
        renderer.resident_bytes()
    );
    match args[1].as_str() {
        "time" => measure(
            &device,
            &mut renderer,
            scene.views[0],
            &attachment,
            &scene.hud,
        ),
        #[cfg(feature = "snapshot")]
        "capture" => {
            use gemdota2_render::GameTime;
            let directory = std::path::Path::new(path).parent().unwrap();
            let check = |renderer: &mut gemdota2_render::Renderer, view, stamp, name: &str| {
                let render = |r: &mut gemdota2_render::Renderer| {
                    let stats = r
                        .draw_at(view, GameTime::from_micros(stamp), &attachment)
                        .unwrap();
                    println!(
                        "{name} calls={} uploads={} dispatches={}",
                        stats.draws, stats.uploaded_bytes, stats.compute_dispatches
                    );
                    pollster::block_on(r.snapshot(&output)).unwrap()
                };
                let picture = render(renderer);
                let again = render(renderer);
                assert!(again == picture, "{name} repeated frame");
                println!(
                    "visible triangles {} particles {}",
                    picture
                        .draws
                        .iter()
                        .filter(|d| !d.shadow)
                        .map(|d| d.visible.len() * d.index_count as usize / 3)
                        .sum::<usize>(),
                    picture.particles.len()
                );
                let file = std::fs::File::create(directory.join(format!("{name}.png"))).unwrap();
                let mut encoder = png::Encoder::new(file, SIZE[0], SIZE[1]);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&picture.color)
                    .unwrap();
            };
            let mut view = scene.views[0];
            view.sample = gemdota2_render::Sample::from_q16(32768);
            check(&mut renderer, view, 375000, "fight");
            drop(renderer);
            let mut terrain = scene.build(&device, &queue, config.format, false).unwrap();
            for (i, &view) in scene.views.iter().enumerate() {
                check(&mut terrain, view, 0, fixture::cook::CAPTURES[i].0);
            }
        }
        _ => panic!("choose time or build with snapshot for capture"),
    }
    if let Ok(text) = std::fs::read_to_string("/proc/self/status") {
        for line in text
            .lines()
            .filter(|s| s.starts_with("VmHWM:") || s.starts_with("VmRSS:"))
        {
            println!("{line}");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[expect(clippy::disallowed_methods, reason = "combined scene timing harness")]
fn measure(
    device: &wgpu::Device,
    renderer: &mut gemdota2_render::Renderer,
    view: gemdota2_render::View,
    target: &wgpu::TextureView,
    hud: &[gemdota2_render::panorama::Publication],
) {
    use std::time::{Duration, Instant};
    const N: u32 = 720;
    const WARM: u32 = 32;
    let mut elapsed = Vec::with_capacity(N as usize);
    let mut cpu = Vec::with_capacity(N as usize);
    let mut gpu = Vec::with_capacity(N as usize);
    let mut stages = [0_u64; 7];
    let mut bytes = 0;
    let mut misses = 0;
    let mut streak = 0;
    let mut longest = 0;
    for frame in 0..N + WARM {
        let start = Instant::now();
        let stats = fixture::sample(renderer, view, target, frame, hud).unwrap();
        let submit = start.elapsed().as_nanos() as u64;
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(60)),
            })
            .unwrap();
        while let Some(stamp) = renderer.take_timing() {
            if stamp.frame > u64::from(WARM) {
                gpu.push(stamp.span_ns);
                let times = [
                    stamp.animation_ns.unwrap_or(0),
                    stamp.cull_ns.unwrap_or(0),
                    stamp.motion_ns.unwrap_or(0),
                    stamp.shadow_ns,
                    stamp.world_ns,
                    stamp.water_ns.unwrap_or(0),
                    stamp.composite_ns,
                ];
                for (sum, cost) in stages.iter_mut().zip(times) {
                    *sum += cost;
                }
            }
        }
        if frame >= WARM {
            let cost = start.elapsed().as_nanos() as u64;
            if cost * 240 > 1_000_000_000 {
                misses += 1;
                streak += 1;
                longest = longest.max(streak);
            } else {
                streak = 0;
            }
            elapsed.push(cost);
            cpu.push(submit);
            bytes += stats.uploaded_bytes;
            if frame == WARM {
                println!(
                    "draws={} dispatches={}",
                    stats.draws, stats.compute_dispatches
                );
            }
        }
    }
    if !gpu.is_empty() {
        println!(
            "mean pass us [pose,cull,particles,shadow,opaque,water+alpha,post] {:?}",
            stages.map(|x| x as f64 / (1000. * gpu.len() as f64))
        );
    }
    for (label, mut v) in [("wall", elapsed), ("cpu_submit", cpu), ("gpu_span", gpu)] {
        if v.is_empty() {
            println!("{label} unavailable");
            continue;
        }
        v.sort_unstable();
        let p = |n: usize| v[(n * v.len()).div_ceil(100) - 1] as f64 / 1e6;
        let mean = v.iter().sum::<u64>() as f64 / v.len() as f64 / 1e6;
        println!(
            "{label} n={} mean_ms={mean:.4} p50={:.4} p95={:.4} p99={:.4} max={:.4} rate={:.1}",
            v.len(),
            p(50),
            p(95),
            p(99),
            p(100),
            1000. / mean
        );
    }
    println!(
        "misses={misses}/{N} longest={longest}, uploaded={}/frame",
        bytes / u64::from(N)
    );
}
