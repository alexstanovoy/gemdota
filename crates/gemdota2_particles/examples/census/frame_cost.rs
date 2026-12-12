//! A fixed render-side workload. CP values and terrain here are injected test
//! signals, not claims about how any gameplay occurrence binds its controls.
use super::install;
use gemdota2_particles::{
    ControlPoints, CpIndex, CpuParticleSim, EffectId, GameTime, Quat, Start, Vec3, bridge,
    geometry::{Terrain, Trace},
    gpu,
};
use std::{hint::black_box, sync::Arc, time::Instant};

#[derive(Debug)]
struct Plane;
impl Terrain for Plane {
    fn trace(&self, start: Vec3, end: Vec3) -> Trace {
        let t = start.z / (start.z - end.z);
        if (0.0..=1.0).contains(&t) {
            Trace::Hit {
                position: start.lerp(end, t),
                normal: Vec3::Z,
            }
        } else {
            Trace::Miss
        }
    }
}

fn controls() -> ControlPoints {
    let mut points = ControlPoints::default();
    points.set_terrain(Arc::new(Plane));
    for (index, position) in [
        (1, Vec3::splat(300.)),
        (2, Vec3::X * 3.),
        (3, Vec3::X * 8.),
        (4, Vec3::X),
        (5, Vec3::ZERO),
        (6, Vec3::X * 150.),
        (7, Vec3::ZERO),
        (60, Vec3::splat(255.)),
        (61, Vec3::ZERO),
        (62, Vec3::ZERO),
    ] {
        points.set_transform(CpIndex::new(index).unwrap(), position, Quat::IDENTITY);
    }
    points
}

const FRAMES: usize = 600;

fn timing(label: &str, mut samples: [u64; FRAMES]) {
    samples.sort_unstable();
    let mean = samples.iter().sum::<u64>() as f64 / FRAMES as f64;
    println!(
        "{label} ns/frame mean={mean:.0} p50={} p99={} max={}",
        samples[FRAMES / 2 - 1],
        samples[FRAMES * 99 / 100 - 1],
        samples[FRAMES - 1]
    );
}

#[expect(
    clippy::disallowed_methods,
    reason = "headless particle timing harness"
)]
pub(super) fn run(names: &[String]) {
    assert!(!names.is_empty(), "supply hero system stems for --frames");
    let archive = install();
    let mut points = controls();
    let mut effects = Vec::new();
    let mut program_bytes = 0;
    for (index, name) in names.iter().enumerate() {
        let tree = bridge::compile(&archive.hero(name), archive).unwrap();
        let gpu = gpu::Program::compile(&tree.definition).unwrap();
        program_bytes += gpu.storage_bytes();
        let start = Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(index as u64 + 1).unwrap(),
            variation: 0,
            held: true,
        };
        let effect = CpuParticleSim::new(tree.definition, start, &points);
        let c = &tree.coverage;
        println!(
            "{name} nodes={} unique={} capacity={} missing={} unresolved={} stage_gaps={:?} renderer_gaps={:?}",
            c.systems,
            c.unique,
            c.capacity,
            c.missing_children.len(),
            c.unresolved.len(),
            c.unsupported,
            c.renderer_gaps
        );
        effects.push(effect);
    }
    let mut step = [0; FRAMES];
    let mut sample = [0; FRAMES];
    let mut total = [0; FRAMES];
    let (mut peak_live, mut peak_drawn, mut peak_batches) = (0, 0, 0);
    let (mut samples, mut unbound) = (0, 0);
    for frame in 1..=FRAMES {
        let time = GameTime::from_micros(frame as i64 * 1_000_000 / 240);
        points.set_transform(
            CpIndex::ORIGIN,
            Vec3::new(frame as f32 / 4., 0., 64.),
            Quat::IDENTITY,
        );
        let begin = Instant::now();
        for effect in &mut effects {
            effect.advance(time, &points).unwrap();
        }
        let split = Instant::now();
        let (mut drawn, mut batches) = (0, 0);
        for effect in &effects {
            let draws = effect.root().render(|batch| {
                for value in batch.samples() {
                    black_box(value);
                    drawn += 1;
                }
            });
            batches += draws.batches;
            unbound += draws.missing;
        }
        let end = Instant::now();
        step[frame - 1] = (split - begin).as_nanos() as u64;
        sample[frame - 1] = (end - split).as_nanos() as u64;
        total[frame - 1] = step[frame - 1] + sample[frame - 1];
        samples += drawn;
        peak_drawn = peak_drawn.max(drawn);
        peak_batches = peak_batches.max(batches);
        peak_live = peak_live.max(effects.iter().map(|e| e.metrics().live).sum::<usize>());
    }
    timing("simulation", step);
    timing("render inputs", sample);
    timing("combined", total);
    let metrics: Vec<_> = effects.iter().map(CpuParticleSim::metrics).collect();
    let slots = metrics.iter().map(|m| m.reserved).sum::<usize>();
    let state = metrics.iter().map(|m| m.state_bytes).sum::<usize>();
    let emitted = metrics.iter().map(|m| m.counts.emitted).sum::<u64>();
    let skipped = metrics.iter().map(|m| m.counts.skipped).sum::<u64>();
    let dropped = metrics.iter().map(|m| m.counts.dropped).sum::<u64>();
    let culled = metrics.iter().map(|m| m.counts.culled).sum::<u64>();
    let invocations = metrics.iter().map(|m| m.counts.invocations).sum::<u64>();
    println!(
        "peak_live={peak_live} peak_drawn={peak_drawn} peak_batches={peak_batches} samples={samples} unbound_batches={unbound}"
    );
    println!(
        "invocations={invocations} emitted={emitted} culled={culled} skipped={skipped} dropped={dropped}"
    );
    println!("reserved={slots} state_bytes={state} gpu_program_bytes={program_bytes}");
}
