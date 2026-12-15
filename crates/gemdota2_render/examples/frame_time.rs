//! Headless render workload, including the CPU/GPU fence for every frame.
//! Timings and process memory are diagnostics only, never engine input.

#[cfg(not(target_arch = "wasm32"))]
#[path = "../tests/support/gpu.rs"]
mod gpu;
#[cfg(not(target_arch = "wasm32"))]
#[path = "../tests/support/stock.rs"]
pub mod stock;

#[cfg(not(target_arch = "wasm32"))]
use gemdota2_render::{Batching, GameTime, Renderer, Sample, Timing};

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let (device, queue) = pollster::block_on(gpu::device());
    let stock = stock::Stock::load();
    println!(
        "deterministic={} snapshot={} time=us viewport=1920x1080 shadow=2048",
        cfg!(feature = "deterministic-render"),
        cfg!(feature = "snapshot")
    );
    for copies in [1, 10, 44] {
        for mode in [Batching::Direct, Batching::Indirect] {
            measure(&stock, &device, &queue, copies, mode);
        }
    }
    if let Ok(status) = std::fs::read_to_string("/proc/self/status")
        && let Some(line) = status.lines().find(|l| l.starts_with("VmHWM:"))
    {
        println!("process peak {line}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[expect(clippy::disallowed_methods, reason = "headless render timing harness")]
fn measure(
    stock: &stock::Stock,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    copies: u32,
    mode: Batching,
) {
    use std::time::{Duration, Instant};
    const WARM: usize = 64;
    const FRAMES: usize = 720;
    // The fixture publishes a different authored idle key every eight samples.
    // Its 30 Hz update script and 240 Hz samples are independent of wall time.
    const STEP: usize = 8;
    let keys: Vec<_> = (0..(WARM + FRAMES) / STEP)
        .map(|i| stock.changes(copies, i))
        .collect();
    let config = gpu::config([1920, 1080], mode);
    let size = stock
        .bodies
        .iter()
        .map(|b| b.indices.len() / 3)
        .sum::<usize>()
        * copies as usize;
    let output = gpu::output(device, config);
    let target = output.create_view(&Default::default());
    let mut cost = Vec::with_capacity(FRAMES);
    let mut cpu = Vec::with_capacity(FRAMES);
    let mut timings = Vec::<Timing>::with_capacity(FRAMES);
    let mut uploads = 0;
    let mut calls = 0;
    let mut misses = 0;
    let mut longest = 0;
    let mut streak = 0;
    let setup = Instant::now();
    let mut renderer = stock
        .scene(copies, |scene| Renderer::new(device, queue, config, scene))
        .unwrap();
    let mut cold = Duration::ZERO;
    for i in 0..WARM + FRAMES {
        let start = Instant::now();
        if i.is_multiple_of(STEP) {
            stock::publish(&mut renderer, (i / STEP) as u64, &keys[i / STEP]);
        }
        let micros = |n: usize| GameTime::from_micros((n * 1_000_000 / 240) as i64);
        let sample = Sample::at(micros(i), micros(0), micros(WARM + FRAMES)).unwrap();
        let stats = renderer.draw(stock::view(copies, sample), &target).unwrap();
        let submitted = start.elapsed();
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(30)),
            })
            .unwrap();
        if i == 0 {
            cold = setup.elapsed();
        }
        while let Some(t) = renderer.take_timing() {
            if t.frame > WARM as u64 {
                timings.push(t);
            }
        }
        if i < WARM {
            continue;
        }
        let elapsed = start.elapsed().as_nanos() as u64;
        if elapsed * 240 > 1_000_000_000 {
            misses += 1;
            streak += 1;
            longest = longest.max(streak);
        } else {
            streak = 0;
        }
        cost.push(elapsed);
        cpu.push(submitted.as_nanos() as u64);
        uploads += stats.uploaded_bytes;
        calls += u64::from(stats.draws);
    }
    cost.sort_unstable();
    let us = |ns: u64| ns as f64 / 1000.;
    let mean = |values: &[u64]| us(values.iter().sum()) / FRAMES as f64;
    let p = |percent: usize| us(cost[(FRAMES * percent).div_ceil(100) - 1]);
    println!(
        "bodies={} {mode:?} tris/pass={size} gpu_bytes={} uploads/frame={} draws={} cold_ms={:.2}",
        copies * 5,
        renderer.resident_bytes(),
        uploads / FRAMES as u64,
        calls / FRAMES as u64,
        cold.as_secs_f64() * 1000.
    );
    println!(
        "  serial mean={:.1} p50={:.1} p95={:.1} p99={:.1} max={:.1} fps={:.1} misses={misses}/{FRAMES} longest={longest} cpu_to_submit={:.1}",
        mean(&cost),
        p(50),
        p(95),
        p(99),
        p(100),
        1e6 / mean(&cost),
        mean(&cpu)
    );
    if !timings.is_empty() {
        let avg =
            |field: fn(&Timing) -> u64| us(timings.iter().map(field).sum()) / timings.len() as f64;
        println!(
            "  timestamps={} cull={:?} shadow={:.1} world={:.1} post={:.1} gpu_span={:.1}",
            timings.len(),
            timings[0].cull_ns.map(|_| avg(|t| t.cull_ns.unwrap())),
            avg(|t| t.shadow_ns),
            avg(|t| t.world_ns),
            avg(|t| t.composite_ns),
            avg(|t| t.span_ns)
        );
    } else {
        println!("  timestamps unavailable");
    }
}
