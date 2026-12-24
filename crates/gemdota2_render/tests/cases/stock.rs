use crate::gpu;
use crate::stock_support as stock;

use gemdota2_render::{Batching, GameTime, Renderer, Sample, snapshot::Snapshot};
#[cfg(feature = "deterministic-render")]
use gemdota2_render::{Bone, Epoch, Error, InstanceId, ModelId, Page, PageFormat, ResidencyKey};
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

/// Axes that stand side by side, and what it takes to have the GPU pose them.
#[cfg(feature = "deterministic-render")]
struct Axes {
    _gpu: crate::GpuPermit,
    device: wgpu::Device,
    queue: wgpu::Queue,
    stock: Stock,
    config: gemdota2_render::Config,
    count: u32,
    graph: std::sync::Arc<gemdota2_anim::SequenceGraph>,
}

#[cfg(feature = "deterministic-render")]
impl Axes {
    const TIME: GameTime = GameTime::from_micros(150_000);

    fn new(count: u32) -> Self {
        let (_gpu, device, queue) = crate::shared_device();
        let bytes = stock::install::Install::open().model_bytes("axe");
        let model = heatel::Resource::parse(&bytes).unwrap();
        let graph = gemdota2_anim::SequenceGraph::read(&model).unwrap();
        Self {
            _gpu,
            device,
            queue,
            stock: Stock::load(),
            config: gpu::config([32, 18], Batching::Indirect),
            count,
            graph: std::sync::Arc::new(graph),
        }
    }

    fn renderer(&self) -> Renderer {
        let scene = self.stock.scene(self.count, |scene| {
            Renderer::new(&self.device, &self.queue, self.config, scene)
        });
        let mut renderer = scene.unwrap();
        publish(&mut renderer, 0, &self.stock.changes(self.count, 0));
        renderer
    }

    fn playing(&self, activity: &str) -> gemdota2_anim::Animator<'static> {
        let mut player = gemdota2_anim::Animator::new_shared(self.graph.clone());
        begin(&mut player, activity, gemdota2_anim::Phase::Attack, 1);
        player
    }

    fn animate(&self, renderer: &mut Renderer, activities: &[&str]) -> Result<(), Error> {
        let players: Vec<_> = activities.iter().map(|name| self.playing(name)).collect();
        Self::play(renderer, &players)
    }

    fn actor(slot: u32) -> InstanceId {
        InstanceId {
            model: ModelId::new(1),
            slot,
            generation: 1,
        }
    }

    fn play(
        renderer: &mut Renderer,
        players: &[gemdota2_anim::Animator<'static>],
    ) -> Result<(), Error> {
        let actors: Vec<_> = (0..).map(Self::actor).zip(players).collect();
        renderer.set_animation(Epoch::new(1), Self::TIME, &actors)
    }

    /// The palettes of all units on the GPU, with one axe for each of `activities`.
    fn pose(&self, renderer: &mut Renderer, activities: &[&str]) -> Vec<Bone> {
        self.animate(renderer, activities).unwrap();
        self.palettes(renderer)
    }

    fn palettes(&self, renderer: &mut Renderer) -> Vec<Bone> {
        let output = gpu::output(&self.device, self.config);
        let target = output.create_view(&Default::default());
        let view = view(self.count, Sample::START);
        renderer.draw_at(view, Self::TIME, &target).unwrap();
        pollster::block_on(renderer.snapshot(&output))
            .unwrap()
            .palettes
    }
}

#[cfg(feature = "deterministic-render")]
#[test]
fn a_unit_whose_pose_is_refused_stands_still_while_the_one_beside_it_moves() {
    use gemdota2_anim as a;
    let axes = Axes::new(2);
    let bones = axes.graph.bind_pose().len();
    // Those of the units come after those of all else.
    let split = |palettes: Vec<Bone>| {
        let (first, second) = palettes[palettes.len() - 2 * bones..].split_at(bones);
        (first.to_vec(), second.to_vec())
    };
    let mut renderer = axes.renderer();
    let (resting, _) = split(axes.palettes(&mut renderer));
    let (_, attacking) = split(axes.pose(&mut renderer, &["ACT_DOTA_ATTACK"; 2]));

    let mut of_later = axes.playing("ACT_DOTA_IDLE");
    of_later.suspend(a::GameTime(1 << 48)).unwrap();
    let players = [of_later, axes.playing("ACT_DOTA_ATTACK")];
    Axes::play(&mut renderer, &players).unwrap();
    let refused = gemdota2_render::RefusedPose {
        instance: Axes::actor(0),
        error: a::gpu::Error::Stale,
    };
    assert_eq!(renderer.refused_poses(), [refused]);
    assert_eq!(split(axes.palettes(&mut renderer)), (resting, attacking));

    axes.animate(&mut renderer, &["ACT_DOTA_ATTACK"; 2])
        .unwrap();
    assert_eq!(renderer.refused_poses(), []);
}

#[cfg(feature = "deterministic-render")]
#[test]
fn a_unit_that_changes_its_action_uploads_only_the_clips_it_has_not_played() {
    let axes = Axes::new(2);
    let mut kept = axes.renderer();
    axes.pose(&mut kept, &["ACT_DOTA_IDLE_RARE", "ACT_DOTA_ATTACK"]);
    let attack = kept.clip_upload_bytes();
    axes.pose(&mut kept, &["ACT_DOTA_IDLE_RARE", "ACT_DOTA_ATTACK"]);
    let again = kept.clip_upload_bytes();
    assert_eq!(again, attack, "the attack was there already");

    let mut fresh = axes.renderer();
    let kept_pose = axes.pose(&mut kept, &["ACT_DOTA_IDLE_RARE", "ACT_DOTA_RUN"]);
    let fresh_pose = axes.pose(&mut fresh, &["ACT_DOTA_IDLE_RARE", "ACT_DOTA_RUN"]);
    let (both, fresh) = (kept.clip_upload_bytes(), fresh.clip_upload_bytes());
    assert!(both > attack, "the run was new");
    assert!(both - attack < fresh, "the rest was not");
    assert_eq!(kept_pose, fresh_pose);

    axes.animate(&mut kept, &[]).unwrap();
    assert_eq!(kept.clip_upload_bytes(), 0, "nothing moves any more");
}

#[cfg(feature = "deterministic-render")]
#[test]
fn clips_survive_a_larger_page_and_take_at_most_twice_what_the_units_play() {
    let activities = [
        "ACT_DOTA_RUN",
        "ACT_DOTA_DIE",
        "ACT_DOTA_DISABLED",
        "ACT_DOTA_FLAIL",
        "ACT_DOTA_VICTORY",
        "ACT_DOTA_SPAWN",
        "ACT_DOTA_TELEPORT",
        "ACT_DOTA_TELEPORT_END",
        "ACT_DOTA_CAST_ABILITY_3",
        "ACT_DOTA_IDLE_RARE",
        "ACT_DOTA_ATTACK",
        "ACT_DOTA_IDLE",
    ];
    let axes = Axes::new(3);
    let mut kept = axes.renderer();
    let [mut grown, mut restarted] = [0; 2];
    let mut before = [u64::MAX, 0];
    for start in 0..activities.len() {
        // Two of the three go on with what they played before.
        let playing = [0, 1, 2].map(|unit| activities[(start + unit) % activities.len()]);
        let mut fresh = axes.renderer();
        let posed = axes.pose(&mut kept, &playing);
        assert!(posed == axes.pose(&mut fresh, &playing), "{playing:?}");
        // A new page is as large as its clips at least, so one more time their size is twice.
        let most = fresh.resident_bytes() + fresh.clip_upload_bytes();
        assert!(kept.resident_bytes() <= most, "{playing:?}");
        let now = [kept.resident_bytes(), kept.clip_upload_bytes()];
        grown += u32::from(now[1] > before[1] && now[0] > before[0]);
        restarted += u32::from(now[1] < before[1]);
        before = now;
    }
    assert!(grown > 0, "the page never grew");
    assert!(restarted > 0, "the page never started over");
}

#[cfg(feature = "deterministic-render")]
#[test]
fn clips_that_no_one_plays_make_room_for_others_once_the_budget_is_spent() {
    let axes = Axes::new(3);
    let play = |renderer: &mut Renderer, third| {
        axes.pose(renderer, &["ACT_DOTA_IDLE_RARE", "ACT_DOTA_ATTACK", third])
    };
    let [mut at_ease, mut pressed, mut fresh] = [(); 3].map(|()| axes.renderer());
    for renderer in [&mut at_ease, &mut pressed] {
        play(renderer, "ACT_DOTA_IDLE");
        play(renderer, "ACT_DOTA_RUN");
    }
    let before = pressed.clip_upload_bytes();
    let spare = 1024;
    let taken = pressed.max_bytes() - pressed.resident_bytes() - spare;
    pressed.set_external_particle_bytes(taken).unwrap();

    let expected = play(&mut fresh, "ACT_DOTA_VICTORY");
    assert!(play(&mut at_ease, "ACT_DOTA_VICTORY") == expected);
    assert!(play(&mut pressed, "ACT_DOTA_VICTORY") == expected);
    assert!(
        at_ease.clip_upload_bytes() > before,
        "there was room to grow"
    );
    assert_eq!(pressed.clip_upload_bytes(), fresh.clip_upload_bytes());
    assert!(pressed.resident_bytes() <= pressed.max_bytes());
}

#[cfg(feature = "deterministic-render")]
#[test]
fn clips_that_fit_the_budget_to_the_byte_are_not_refused() {
    let axes = Axes::new(1);
    let mut roomy = axes.renderer();
    let expected = axes.pose(&mut roomy, &["ACT_DOTA_ATTACK"]);
    let mut tight = axes.renderer();
    let free = tight.max_bytes() - tight.resident_bytes();
    let state = 1024;
    let room = roomy.clip_upload_bytes() + state;
    tight.set_external_particle_bytes(free - room).unwrap();
    // Clips that were refused leave nothing behind that would take the room of others.
    let refused = axes.animate(&mut tight, &["ACT_DOTA_VICTORY"]);
    assert!(
        matches!(refused, Err(Error::Limit("animation pages"))),
        "{refused:?}"
    );
    assert_eq!(axes.pose(&mut tight, &["ACT_DOTA_ATTACK"]), expected);
}

/// Pictures and models come before there is anybody to pose, and go on coming until they are
/// refused.
#[cfg(feature = "deterministic-render")]
#[test]
fn a_unit_moves_though_pictures_have_taken_all_the_room_they_get() {
    let axes = Axes::new(1);
    let expected = axes.pose(&mut axes.renderer(), &["ACT_DOTA_ATTACK"]);
    let mut full = axes.renderer();
    let free = full.max_bytes() - full.resident_bytes();
    full.set_external_particle_bytes(free - (32 << 20)).unwrap();
    for side in [1024_u32, 64] {
        let texels = vec![255; (side * side * 4) as usize];
        let page = Page {
            size: [side; 2],
            display: [side; 2],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &texels,
        };
        let refused = (0..256_u32).find_map(|count| {
            let id = [side, count].map(u32::to_le_bytes).concat();
            let key = ResidencyKey::from_tagged(b"picture", &id);
            full.admit_page(key, None, &page).err()
        });
        assert_eq!(refused, Some(Error::Limit("GPU payload")));
    }
    assert!(axes.pose(&mut full, &["ACT_DOTA_ATTACK"]) == expected);
}

#[cfg(feature = "deterministic-render")]
#[test]
fn a_unit_that_the_gpu_poses_uploads_no_palette_when_its_program_is_replaced() {
    use gemdota2_anim as a;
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
    let bones = player.graph().bind_pose().len() * size_of::<Bone>();
    assert_eq!(uploaded, bones as u64);
}
