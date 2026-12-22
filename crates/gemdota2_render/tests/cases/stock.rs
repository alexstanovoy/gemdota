use crate::gpu;
use crate::stock_support as stock;

use gemdota2_render::{Batching, GameTime, Renderer, Sample, snapshot::Snapshot};
use stock::{Stock, publish, view};

fn capture(
    stock: &Stock,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mode: Batching,
    float: bool,
    reuse: bool,
) -> Snapshot {
    let config = gpu::config([960, 540], mode);
    let mut renderer = stock
        .scene(1, |scene| {
            if float {
                Renderer::new_float(device, queue, config, scene)
            } else {
                Renderer::new(device, queue, config, scene)
            }
        })
        .unwrap();
    let output = gpu::output(device, config);
    let target = output.create_view(&Default::default());
    publish(&mut renderer, 0, &stock.changes(1, 0));
    if reuse {
        renderer.draw(view(1, Sample::END), &target).unwrap();
    }
    publish(&mut renderer, 1, &stock.changes(1, 1));
    let sample = Sample::at(
        GameTime::from_micros(0),
        GameTime::from_micros(-1),
        GameTime::from_micros(1),
    )
    .unwrap();
    let frame = view(1, sample);
    let stats = renderer.draw(frame, &target).unwrap();
    assert_eq!(stats.draws, 12);
    let snapshot = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let counts = [2242, 4788, 3796, 3478, 3090];
    for (i, draw) in snapshot.draws.iter().enumerate() {
        let index = i % 5;
        assert_eq!(draw.index_count, counts[index] * 3);
        assert_eq!(draw.shadow, i < 5);
        assert_eq!(draw.first_instance, 0);
        assert_eq!(draw.visible, [[index as u32, index as u32]]);
    }
    for column in 0..5 {
        let start = column * 192;
        assert!(
            snapshot
                .depth
                .as_chunks::<960>()
                .0
                .iter()
                .any(|row| row[start..start + 192].iter().any(|&z| z < 1_f32.to_bits())),
            "empty column {column}"
        );
    }
    let again = renderer.draw(frame, &target).unwrap();
    assert_eq!(again.uploaded_bytes, 0);
    let repeated = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert!(repeated == snapshot, "reused image or scene differs");
    snapshot
}

#[test]
fn declared_lod_zero_poses_repeat_on_fresh_device_and_match_direct_draws() {
    let stock = Stock::load();
    let (_gpu, device, queue) = crate::shared_device();
    let fixed = capture(&stock, &device, &queue, Batching::Indirect, false, true);
    let direct = capture(&stock, &device, &queue, Batching::Direct, false, false);
    assert!(direct == fixed, "direct vs indirect");
    let fast = capture(&stock, &device, &queue, Batching::Indirect, true, true);
    let differences: u64 = fixed
        .color
        .iter()
        .zip(&fast.color)
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    eprintln!(
        "mean absolute channel difference {}",
        differences as f64 / fixed.color.len() as f64
    );
    assert!(
        differences < fixed.color.len() as u64,
        "mean deviation over one RGBA8 level"
    );
    let (other, other_queue) = pollster::block_on(gpu::device());
    let fresh = capture(
        &stock,
        &other,
        &other_queue,
        Batching::Indirect,
        false,
        false,
    );
    assert!(fresh == fixed, "fresh device vs reused");
    if let Some(path) = std::env::var_os("RENDER_CAPTURE") {
        let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), 960, 540);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&fixed.color)
            .unwrap();
    }
}

fn reference_vertex(v: &gemdota2_render::Vertex, palette: &[gemdota2_render::Bone]) -> [i32; 3] {
    if v.weights == [0; 8] {
        return v.position;
    }
    std::array::from_fn(|axis| {
        let mut sum = 0i64;
        for (&joint, &weight) in v.joints.iter().zip(&v.weights) {
            if weight == 0 {
                continue;
            }
            let row = palette[joint as usize].0[axis];
            let mut p = i64::from(row[3]);
            for (factor, value) in row.into_iter().zip(v.position) {
                p += (i64::from(factor) * i64::from(value)) >> 16;
            }
            sum += (p * i64::from(weight)) >> 15;
        }
        i32::try_from(sum).unwrap()
    })
}

#[test]
fn every_stock_vertex_matches_widened_cpu_skin_at_an_authored_key() {
    use gemdota2_render::{InstanceId, ModelId};
    let stock = Stock::load();
    let (_gpu, device, queue) = crate::shared_device();
    let config = gpu::config([95, 53], Batching::Indirect);
    let mut renderer = stock
        .scene(1, |scene| Renderer::new(&device, &queue, config, scene))
        .unwrap();
    publish(&mut renderer, 0, &stock.changes(1, 0));
    publish(&mut renderer, 1, &stock.changes(1, 1));
    let output = gpu::output(&device, config);
    let t = Sample::at(
        GameTime::from_micros(-1),
        GameTime::from_micros(-2),
        GameTime::from_micros(1),
    )
    .unwrap();
    renderer
        .draw(view(1, t), &output.create_view(&Default::default()))
        .unwrap();
    for (i, body) in stock.bodies.iter().enumerate() {
        let id = InstanceId {
            model: ModelId::new(i as u32),
            slot: 0,
            generation: 1,
        };
        let gpu = pollster::block_on(renderer.samples(id)).unwrap();
        assert_eq!(
            gpu.origin,
            [((i as i32 - 2) * 160 - 16) * 65536 + 32 * 21845, 0, 0]
        );
        assert_eq!(gpu.skinned.len(), body.vertices.len());
        for (j, (v, actual)) in body.vertices.iter().zip(&gpu.skinned).enumerate() {
            assert_eq!(
                *actual,
                reference_vertex(v, &body.poses[1]),
                "body {i}, vertex {j}"
            );
        }
    }
}

/// An axe with nothing to do.
#[cfg(feature = "deterministic-render")]
fn axe() -> gemdota2_anim::Animator<'static> {
    let bytes = stock::install::Install::open().model_bytes("axe");
    let model = heatel::Resource::parse(&bytes).unwrap();
    let graph = gemdota2_anim::SequenceGraph::read(&model).unwrap();
    gemdota2_anim::Animator::new_shared(std::sync::Arc::new(graph))
}

/// `player` begins `activity` as the match starts.
#[cfg(feature = "deterministic-render")]
fn begin(
    player: &mut gemdota2_anim::Animator<'static>,
    activity: &str,
    phase: gemdota2_anim::Phase,
    occurrence: u64,
) {
    use gemdota2_anim as a;
    let activity = player.graph().activity(activity).unwrap();
    player
        .start(
            a::Slot::Base,
            a::AnimIntent {
                selection: a::Selection::Activity(activity, &[]),
                phase,
                key: a::DrawKey {
                    match_id: a::MatchId(1),
                    perspective: a::Perspective(1),
                    instance: a::InstanceId(1),
                    occurrence: a::OccurrenceId(occurrence),
                    role: 0,
                    path: 0,
                    ordinal: 0,
                },
                timing: a::Timing {
                    at: a::GameTime(0),
                    age: a::Age::from_micros(0).unwrap(),
                    rate: a::Rate::NORMAL,
                },
            },
        )
        .unwrap();
}

#[cfg(feature = "deterministic-render")]
#[test]
fn animation_program_feeds_both_surface_passes_and_matches_the_cpu_palette() {
    use gemdota2_anim as a;
    use gemdota2_render::{Epoch, InstanceId, ModelId};
    let mut player = axe();
    begin(&mut player, "ACT_DOTA_ATTACK", a::Phase::Attack, 1);
    let (_gpu, device, queue) = crate::shared_device();
    let stock = Stock::load();
    let config = gpu::config([320, 180], Batching::Indirect);
    let mut renderer = stock
        .scene(1, |s| Renderer::new(&device, &queue, config, s))
        .unwrap();
    let actor = InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation: 1,
    };
    publish(&mut renderer, 0, &stock.changes(1, 0));
    renderer
        .set_animation(Epoch::new(1), GameTime::from_micros(0), &[(actor, &player)])
        .unwrap();
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let mut sampler = a::PoseSampler::new(player.graph());
    let mut cpu = a::gpu::Palette::new(player.graph()).unwrap();
    let offset = stock.bodies[0].poses[0].len();
    for t in [0, 241357, 499999] {
        sampler
            .sample(player.state(a::GameTime(t)).unwrap())
            .unwrap();
        let palette = cpu.solve(sampler.local()).unwrap();
        renderer
            .draw_at(view(1, Sample::START), GameTime::from_micros(t), &target)
            .unwrap();
        let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
        for (joint, matrix) in palette.iter().enumerate() {
            assert_eq!(
                image.palettes[offset + joint].0,
                *matrix,
                "{t} joint {joint}"
            );
        }
        let samples = pollster::block_on(renderer.samples(actor)).unwrap();
        for (vertex, actual) in stock.bodies[1].vertices.iter().zip(samples.skinned) {
            assert_eq!(actual, reference_vertex(vertex, &image.palettes[offset..]));
        }
    }
}

#[cfg(feature = "deterministic-render")]
#[test]
fn a_unit_that_changes_its_action_uploads_only_the_clips_it_has_not_played() {
    use gemdota2_anim as a;
    use gemdota2_render::{Epoch, InstanceId, ModelId};
    let mut player = axe();
    begin(&mut player, "ACT_DOTA_ATTACK", a::Phase::Attack, 1);
    let (_gpu, device, queue) = crate::shared_device();
    let stock = Stock::load();
    let config = gpu::config([32, 18], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let actor = InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation: 1,
    };
    let new_renderer = || {
        let mut renderer = stock
            .scene(1, |s| Renderer::new(&device, &queue, config, s))
            .unwrap();
        publish(&mut renderer, 0, &stock.changes(1, 0));
        renderer
    };
    let time = GameTime::from_micros(150_000);
    // The palettes that `player` has at `time`, and how much of its clips went up so far.
    let pose = |renderer: &mut Renderer, player: &a::Animator<'static>| {
        renderer
            .set_animation(Epoch::new(1), time, &[(actor, player)])
            .unwrap();
        renderer
            .draw_at(view(1, Sample::START), time, &target)
            .unwrap();
        let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
        (image.palettes, renderer.clip_upload_bytes())
    };
    let mut kept = new_renderer();
    let (_, attack) = pose(&mut kept, &player);
    let (_, again) = pose(&mut kept, &player);
    assert_eq!(again, attack, "the attack was there already");

    begin(&mut player, "ACT_DOTA_RUN", a::Phase::Walk, 2);
    let (kept_pose, both) = pose(&mut kept, &player);
    let (fresh_pose, fresh) = pose(&mut new_renderer(), &player);
    assert!(both > attack, "the run was new");
    assert!(both - attack < fresh, "the skeleton was not");
    assert_eq!(kept_pose, fresh_pose);

    kept.set_animation(Epoch::new(1), time, &[]).unwrap();
    assert_eq!(kept.clip_upload_bytes(), 0, "nothing moves any more");
}

#[cfg(feature = "deterministic-render")]
#[test]
fn a_unit_that_the_gpu_poses_uploads_no_palette_when_its_program_is_replaced() {
    use gemdota2_anim as a;
    use gemdota2_render::{Epoch, InstanceId, ModelId};
    let mut player = axe();
    begin(&mut player, "ACT_DOTA_ATTACK", a::Phase::Attack, 1);
    let (_gpu, device, queue) = crate::shared_device();
    let stock = Stock::load();
    let config = gpu::config([32, 18], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let mut renderer = stock
        .scene(1, |s| Renderer::new(&device, &queue, config, s))
        .unwrap();
    publish(&mut renderer, 0, &stock.changes(1, 0));
    let actor = InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation: 1,
    };
    let time = GameTime::from_micros(150_000);
    let draw = |renderer: &mut Renderer, actors: &[_]| {
        renderer.set_animation(Epoch::new(1), time, actors).unwrap();
        let drawn = renderer.draw_at(view(1, Sample::START), time, &target);
        let uploaded = drawn.unwrap().uploaded_bytes;
        let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
        (image.palettes, uploaded)
    };
    let (first, _) = draw(&mut renderer, &[(actor, &player)]);
    let (second, uploaded) = draw(&mut renderer, &[(actor, &player)]);
    assert_eq!(second, first);
    assert_eq!(uploaded, 16, "the time of the pose is all it needs");

    let (idle, uploaded) = draw(&mut renderer, &[]);
    assert_ne!(
        idle, first,
        "the unit has the palette it was published with"
    );
    let bones = player.graph().bind_pose().len() * size_of::<gemdota2_render::Bone>();
    assert_eq!(uploaded, bones as u64);
}
