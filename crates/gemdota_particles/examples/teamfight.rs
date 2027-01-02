//! Fixed particle workload, not game hooks. Ten casts and simultaneous attack
//! effects from one opposing pair of creep waves. The camera does not cull.
#[path = "../tests/support/device.rs"]
mod device;

/// The only adapter of the process.
fn adapter() -> wgpu::Adapter {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let options = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    };
    pollster::block_on(instance.request_adapter(&options)).expect("headless adapter")
}
#[path = "../tests/support/mod.rs"]
mod support;

use gemdota_particles::{
    ControlPoints, CpIndex, CpuParticleSim, EffectId, GameTime, Quat, Start, Vec3, Visibility,
    bridge::{self, SystemDefinition},
    geometry::{Terrain, Trace},
    gpu::{
        self,
        compute::{Evaluator, Launch},
    },
};
use std::{hint::black_box, sync::Arc, time::Instant};

const FRAMES: usize = 600;
const HERO_CASTS: [&str; 10] = [
    "pudge_meathook",
    "faceless_void_chronosphere",
    "phoenix_supernova_egg",
    "legion_duel_ring",
    "axe_beserkers_call",
    "earthshaker_echoslam",
    "lich_chain_frost",
    "maiden_freezing_field_caster",
    "lina_spell_light_strike_array_explosion",
    "sven_storm_bolt_projectile_explosion",
];

#[derive(Debug)]
struct VisiblePlane;
impl Terrain for VisiblePlane {
    fn trace(&self, start: Vec3, end: Vec3) -> Trace {
        let t = start.z / (start.z - end.z);
        if (0.0..=1.).contains(&t) {
            Trace::Hit {
                position: start.lerp(end, t),
                normal: Vec3::Z,
            }
        } else {
            Trace::Miss
        }
    }
}
impl Visibility for VisiblePlane {
    fn fraction(&self, _position: Vec3, _radius: f32) -> f32 {
        1.
    }
}

fn scene() -> Vec<Arc<SystemDefinition>> {
    let archive = support::install();
    let compile = |path: &str| {
        let tree = bridge::compile(path, archive).unwrap();
        let c = &tree.coverage;
        println!(
            "{path} nodes={} capacity={} gaps={:?} renderer_gaps={:?} unresolved={:?}",
            c.systems, c.capacity, c.unsupported, c.renderer_gaps, c.unresolved
        );
        assert_eq!(
            tree.definition.children.len(),
            archive.read(path).unwrap().children.len()
        );
        tree.definition
    };
    let mut definitions = Vec::new();
    for hero in HERO_CASTS {
        definitions.push(compile(&archive.hero(hero)));
    }
    let hit = compile("particles/generic_gameplay/generic_hit_blood.vpcf");
    for ranged in [
        "particles/base_attacks/ranged_goodguy.vpcf",
        "particles/base_attacks/ranged_badguy.vpcf",
    ] {
        definitions.push(compile(ranged));
        definitions.extend(std::iter::repeat_n(hit.clone(), 3));
    }
    definitions
}

fn inputs(i: usize) -> ControlPoints {
    let mut points = ControlPoints::default();
    points.set_terrain(Arc::new(VisiblePlane));
    points.set_visibility(Arc::new(VisiblePlane));
    for (slot, value) in [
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
        points.set_transform(CpIndex::new(slot).unwrap(), value, Quat::IDENTITY);
    }
    move_origin(&mut points, i, 0);
    points
}
fn move_origin(points: &mut ControlPoints, i: usize, frame: usize) {
    let side = if i.is_multiple_of(2) { 1. } else { -1. };
    let x = side * (300. - frame as f32 * 0.25);
    let y = (i / 2) as f32 * 64. - 256.;
    points.set_transform(CpIndex::ORIGIN, Vec3::new(x, y, 64.), Quat::IDENTITY);
}

fn report(label: &str, mut ns: [u64; FRAMES]) {
    let missed = ns.iter().filter(|&&t| t > 1_000_000_000 / 240).count();
    ns.sort_unstable();
    println!(
        "{label} ns/frame mean={} p50={} p99={} max={} missed_240={missed}",
        ns.iter().sum::<u64>() / FRAMES as u64,
        ns[FRAMES / 2 - 1],
        ns[FRAMES * 99 / 100 - 1],
        ns[FRAMES - 1]
    );
}

#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "CPU time in the headless particle measurement only"
)]
fn running_ns() -> u64 {
    use rustix::time::{ClockId, clock_gettime};
    let now = clock_gettime(ClockId::ThreadCPUTime);
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}
#[cfg(not(target_os = "linux"))]
fn running_ns() -> u64 {
    0
}

fn tail(name: &str, wall: &[u64; FRAMES], cpu: &[u64; FRAMES]) {
    if !cfg!(target_os = "linux") {
        return;
    }
    report(&format!("{name} thread"), *cpu);
    let mut order = std::array::from_fn::<_, FRAMES, _>(|i| i);
    order.sort_unstable_by_key(|&i| std::cmp::Reverse(wall[i]));
    let slow = &order[..FRAMES / 100 + 1];
    let total: u64 = slow.iter().map(|&i| wall[i]).sum();
    let running: u64 = slow.iter().map(|&i| cpu[i]).sum();
    println!(
        "tail {name} slowest {} frames {:?} wall_ns={total} running_ns={running} off_thread_pct={:.1}",
        slow.len(),
        slow,
        total.saturating_sub(running) as f64 * 100. / total.max(1) as f64
    );
}

fn flatten<'a>(node: &'a SystemDefinition, out: &mut Vec<&'a SystemDefinition>) {
    out.push(node);
    for child in &node.children {
        flatten(&child.definition, out);
    }
}

fn rank(definitions: &[Arc<SystemDefinition>], spans: &[gpu::compute::Span], counts: &[u64]) {
    let mut nodes = Vec::new();
    for root in definitions {
        flatten(root, &mut nodes);
    }
    assert_eq!(nodes.len(), counts.len());
    let mut groups = std::collections::BTreeMap::new();
    for ((def, span), n) in nodes.iter().zip(spans).zip(counts) {
        let (_, total, count) = groups
            .entry((span.device, &def.path))
            .or_insert((*def, 0u64, 0));
        *total += n;
        *count += 1;
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(_, (_, n, _))| std::cmp::Reverse(*n));
    for ((device, path), (def, n, count)) in groups {
        let short = path.rsplit('/').next().unwrap();
        let label = if device { "gpu" } else { "cpu" };
        println!("node {label} {n} {count} {short}");
        if !device {
            for stage in &def.pre_emission {
                if matches!(
                    stage.function,
                    gemdota_particles::PreEmission::Center { .. }
                ) {
                    println!("center {short} {:?}", stage.function);
                }
            }
            for stage in &def.operators {
                if !matches!(stage.function, bridge::Update::Particle(_)) {
                    println!("cp {short} {:?}", stage.function);
                }
            }
            for child in &def.children {
                use gemdota_particles::{Initializer as Init, Operator as Op};
                let child = &child.definition;
                let name = child.path.rsplit('/').next().unwrap();
                for stage in &child.initializers {
                    if matches!(
                        stage.function,
                        Init::CreateFromParent { .. } | Init::InheritFromParent { .. }
                    ) {
                        println!("birth {short} -> {name} {:?}", stage.function);
                    }
                }
                for stage in &child.operators {
                    if let bridge::Update::Particle(op) = &stage.function
                        && matches!(**op, Op::InheritFromParentParticlesV2 { .. })
                    {
                        println!("inherit {short} -> {name} {op:?}");
                    }
                }
            }
        }
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "headless teamfight timing harness"
)]
fn main() {
    let (device, queue) = device::device();
    assert!(device.features().contains(wgpu::Features::TIMESTAMP_QUERY));
    let definitions = scene();
    let mut points: Vec<_> = (0..definitions.len()).map(inputs).collect();
    let launches: Vec<_> = definitions
        .iter()
        .zip(&points)
        .enumerate()
        .map(|(i, (definition, points))| {
            let start = Start {
                at: GameTime::from_micros(0),
                id: EffectId::new(i as u64 + 1).unwrap(),
                variation: 0,
                held: true,
            };
            Launch {
                definition: definition.clone(),
                start,
                points,
            }
        })
        .collect();
    let mut cpu: Vec<_> = launches
        .iter()
        .map(|l| CpuParticleSim::new(l.definition.clone(), l.start, l.points))
        .collect();
    let mut gpu = Evaluator::new(&device, &queue, &launches).unwrap();
    drop(launches);
    let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("teamfight pass times"),
        ty: wgpu::QueryType::Timestamp,
        count: (FRAMES * 2) as u32,
    });
    let mut reference = [0; FRAMES];
    let mut render = [0; FRAMES];
    let mut host = [0; FRAMES];
    let mut compute = [0; FRAMES];
    let mut host_run = [0; FRAMES];
    let mut cpu_run = [0; FRAMES];
    let mut parts = [[0; FRAMES]; 4];
    let mut parts_cpu = [[0; FRAMES]; 4];
    let mut peak = 0;
    let mut peak_device = 0;
    let mut rows = 0u64;
    let mut device_rows = 0u64;
    let mut feedback_rows = 0u64;
    let mut operations = 0;
    let mut upload = 0;
    let mut sampled = 0usize;
    let mut peak_batches = 0u32;
    let mut missing = 0;
    let mut checked = 0;
    let mut checked_bytes = 0;
    let mut state = gpu::State::default();
    let mut expected = Vec::new();
    let initial = gpu
        .dispatch(GameTime::from_micros(0), &points, &[], None)
        .unwrap();
    println!(
        "compiled systems={} device_systems={} initial={initial:?}",
        gpu.spans().len(),
        initial.device_systems
    );
    let mut counts = vec![0u64; gpu.spans().len()];
    for index in 0..FRAMES {
        let time = GameTime::from_micros((index + 1) as i64 * 1_000_000 / 240);
        for (i, input) in points.iter_mut().enumerate() {
            move_origin(input, i, index + 1);
        }
        let cpu_start = running_ns();
        let start = Instant::now();
        for (effect, input) in cpu.iter_mut().zip(&points) {
            effect.advance(time, input).unwrap();
        }
        reference[index] = start.elapsed().as_nanos() as u64;
        let start = Instant::now();
        let mut batches = 0;
        for effect in &cpu {
            let stats = effect.root().render(|batch| {
                for row in batch.samples() {
                    black_box(row);
                    sampled += 1;
                }
            });
            batches += stats.batches as u32;
            missing += stats.missing;
        }
        render[index] = start.elapsed().as_nanos() as u64;
        cpu_run[index] = running_ns() - cpu_start;
        peak_batches = peak_batches.max(batches);
        let start_run = running_ns();
        let start = Instant::now();
        let stamps = wgpu::ComputePassTimestampWrites {
            query_set: &queries,
            beginning_of_pass_write_index: Some(index as u32 * 2),
            end_of_pass_write_index: Some(index as u32 * 2 + 1),
        };
        let (mut last, mut last_run) = (start, start_run);
        let stats = gpu
            .dispatch_profiled(time, &points, &[], Some(stamps), |phase| {
                let now = Instant::now();
                let running = running_ns();
                parts[phase as usize][index] = (now - last).as_nanos() as u64;
                parts_cpu[phase as usize][index] = running - last_run;
                last = now;
                last_run = running;
            })
            .unwrap();
        host[index] = start.elapsed().as_nanos() as u64;
        host_run[index] = running_ns() - start_run;
        for (n, span) in counts.iter_mut().zip(gpu.spans()) {
            *n += u64::from(span.count);
        }
        peak = peak.max(stats.rows);
        peak_device = peak_device.max(stats.device_rows);
        rows += u64::from(stats.rows);
        device_rows += u64::from(stats.device_rows);
        feedback_rows += u64::from(stats.motion_feedback_rows);
        operations += stats.operations;
        upload += stats.upload_bytes;
        {
            expected.clear();
            for effect in &cpu {
                state.capture(effect.root());
                expected.extend_from_slice(&state.particles);
            }
            assert_eq!(expected.len(), stats.rows as usize);
            let bytes = std::mem::size_of_val(expected.as_slice()) as u64;
            let actual = device::read(&device, &queue, gpu.output(), bytes);
            if let Some(byte) = bytemuck::cast_slice::<_, u8>(&expected)
                .iter()
                .zip(&actual)
                .position(|(a, b)| a != b)
            {
                let i = byte / 128;
                let result =
                    bytemuck::pod_read_unaligned::<gpu::Particle>(&actual[128 * i..][..128]);
                let span = gpu
                    .spans()
                    .iter()
                    .find(|span| (span.first..span.first + span.count).contains(&(i as u32)))
                    .unwrap();
                let mut systems = Vec::new();
                flatten(&definitions[span.effect.get() as usize - 1], &mut systems);
                let def = systems[span.system as usize];
                eprintln!("{} {span:?} operators {:?}", def.path, def.operators);
                panic!(
                    "frame {} row {i} byte {} expected {:?} actual {result:?}",
                    index + 1,
                    byte % 128,
                    expected[i]
                );
            }
            checked += 1;
            checked_bytes += bytes;
        }
    }
    let size = (FRAMES * 16) as u64;
    let resolve = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("teamfight times"),
        size,
        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.resolve_query_set(&queries, 0..(FRAMES * 2) as u32, &resolve, 0);
    queue.submit([encoder.finish()]);
    let data = device::read(&device, &queue, &resolve, size);
    for (sample, bytes) in compute.iter_mut().zip(data.as_chunks::<16>().0) {
        let [begin, end] = bytemuck::pod_read_unaligned::<[u64; 2]>(bytes);
        *sample = ((end - begin) as f64 * f64::from(queue.get_timestamp_period())).round() as u64;
    }
    assert_eq!(checked, FRAMES);
    assert_eq!(rows, 1_411_065);
    assert_eq!(device_rows, rows, "a live row fell back to CPU output");
    assert_eq!(checked_bytes, rows * size_of::<gpu::Particle>() as u64);
    let metrics: Vec<_> = cpu.iter().map(CpuParticleSim::metrics).collect();
    println!("matched checkpoints={checked} bytes={checked_bytes}");
    println!(
        "rows={rows} device_rows={device_rows} motion_feedback={feedback_rows} ops={operations} peak={peak} peak_device={peak_device} peak_batches={peak_batches} draw_samples={sampled} missing_batches={missing}"
    );
    println!(
        "slots={} emitted={} dropped={} skipped={} reference_bytes={} device_buffers={} upload_bytes/frame={}",
        metrics.iter().map(|m| m.reserved).sum::<usize>(),
        metrics.iter().map(|m| m.counts.emitted).sum::<u64>(),
        metrics.iter().map(|m| m.counts.dropped).sum::<u64>(),
        metrics.iter().map(|m| m.counts.skipped).sum::<u64>(),
        metrics.iter().map(|m| m.state_bytes).sum::<usize>(),
        gpu.storage_bytes(),
        upload / FRAMES
    );
    report("cpu sim", reference);
    report("cpu draws", render);
    report(
        "cpu sim+draws",
        std::array::from_fn(|i| reference[i] + render[i]),
    );
    report("gpu host", host);
    report("gpu pass", compute);
    tail(
        "cpu sim+draws",
        &std::array::from_fn(|i| reference[i] + render[i]),
        &cpu_run,
    );
    tail("gpu host", &host, &host_run);
    for (i, name) in ["prepare", "pack", "upload", "submit"]
        .into_iter()
        .enumerate()
    {
        report(name, parts[i]);
        tail(name, &parts[i], &parts_cpu[i]);
    }
    rank(&definitions, gpu.spans(), &counts);
}
