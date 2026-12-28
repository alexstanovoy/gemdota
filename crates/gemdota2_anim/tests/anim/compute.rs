use crate::compute_support as compute;
use crate::support::{Install, hero};
use gemdota2_anim::{
    gpu::{Batch, Instance, Palette, PaletteBase},
    *,
};

fn load(install: &Install, name: &str) -> SequenceGraph {
    let file = install.hero(name);
    let path = hero(&file, name).get("Model").unwrap().as_str().unwrap();
    let bytes = install.bytes(&format!("{path}_c"));
    SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap()).unwrap()
}

fn start(anim: &mut Animator<'_>, slot: Slot, sequence: SequenceId, at: i64, age: u64, rate: Rate) {
    anim.start(
        slot,
        AnimIntent {
            selection: Selection::Named(sequence),
            phase: Phase::Gesture,
            key: DrawKey {
                match_id: MatchId(1),
                perspective: Perspective(0),
                instance: InstanceId(9),
                occurrence: OccurrenceId(1),
                role: 0,
                path: 0,
                ordinal: 0,
            },
            timing: Timing {
                at: GameTime(at),
                age: Age::from_micros(age).unwrap(),
                rate,
            },
        },
    )
    .unwrap();
}

#[test]
#[ignore = "headless Vulkan and the build 6997 install"]
fn packed_temporal_palette_matches_analytic_pose_for_every_bone() {
    let install = crate::shared_install();
    let pudge = load(install, "pudge");
    let axe = load(install, "axe");
    let mut walk = Animator::new(&pudge);
    let mut pose = PoseInputs::new(&pudge);
    pose.set(pudge.parameter("turn").unwrap(), PoseValue(-20000))
        .unwrap();
    walk.set_drivers(GameTime(-1000), &pose).unwrap();
    start(
        &mut walk,
        Slot::Base,
        pudge.sequence_named("pudge_walkN_anim").unwrap(),
        -1000,
        2_220_000_000,
        Rate::fit(Span(4), Span(3)).unwrap(),
    );
    let mut gesture = Animator::new(&axe);
    start(
        &mut gesture,
        Slot::Base,
        axe.sequence_named("idle").unwrap(),
        -900_000,
        0,
        Rate::NORMAL,
    );
    start(
        &mut gesture,
        Slot::Base,
        axe.sequence_named("attack_main_anim").unwrap(),
        -500,
        0,
        Rate::NORMAL,
    );
    start(
        &mut gesture,
        Slot::overlay(7).unwrap(),
        axe.sequence_named("berserkers_call").unwrap(),
        -500,
        0,
        Rate::NORMAL,
    );
    let mut frozen = gesture.clone();
    frozen.suspend(GameTime(0)).unwrap();
    let mut packed = Batch::default();
    let actors = [
        (&walk, &pudge, 0),
        (&gesture, &axe, 46),
        (&frozen, &axe, 102),
    ];
    let instances = actors.map(|(animator, _, base)| Instance {
        animator,
        palette: PaletteBase(base),
    });
    packed.update(&instances).unwrap();
    let times = [
        0,
        1,
        49_500,
        99_500,
        149_500,
        199_500,
        333_333,
        749_000,
        1_099_500,
        5_000_000_000,
    ];
    let gpu = compute::Compute::new(
        gpu::SHADER,
        "animate",
        packed.assets(),
        packed.instances(),
        (packed.palette_len() * 48) as u64,
        times.len() as u32,
    );
    for (frame, t) in times.into_iter().enumerate() {
        let at = GameTime(t);
        gpu.run(
            packed.sample(at).unwrap(),
            packed.workgroups(),
            frame as u32,
        );
        let rows = gpu.output::<gpu::Bone>();
        for &(anim, graph, base) in &actors {
            let mut sampler = PoseSampler::new(graph);
            sampler.sample(anim.state(at).unwrap()).unwrap();
            let mut reference = Palette::new(graph).unwrap();
            let palette = reference.solve(sampler.local()).unwrap();
            for (joint, expected) in palette.iter().enumerate() {
                assert_eq!(
                    &rows[base as usize + joint],
                    expected,
                    "frame {frame} palette {base} bone {joint}"
                );
            }
        }
    }
    assert_eq!(gpu.times_ns().len(), times.len());
}

#[test]
#[ignore = "headless Vulkan and the build 6997 install"]
fn uploaded_morphs_follow_the_axe_flex_stream_on_original_vertex_indices() {
    use face::{Channel, FacePose, FaceRig, Flex};
    use heatel::{Model, Resource, sound::token, texture::Texture};
    let install = crate::shared_install();
    let script = install.hero("axe");
    let name = hero(&script, "axe").get("Model").unwrap().as_str().unwrap();
    let bytes = install.bytes(&format!("{name}_c"));
    let model = Model::read(&Resource::parse(&bytes).unwrap()).unwrap();
    let mesh = model.meshes.iter().find(|m| m.morph.is_some()).unwrap();
    let set = mesh.morph.as_ref().unwrap();
    let atlas = install.bytes(&format!("{}_c", set.atlas));
    let texture = Texture::parse(&atlas).unwrap();
    let vertices = mesh.vertices.iter().map(|v| v.len()).sum::<usize>();
    let targets = set
        .targets(
            &texture.to_rgba8().unwrap(),
            (texture.width() as usize, texture.height() as usize),
            vertices,
        )
        .unwrap();
    let rig = FaceRig::compile(&set.flex).unwrap();
    let mut face = FacePose::new(&rig);
    face.sample(None, |emit| {
        emit(Flex {
            controller: token("jawOpen"),
            channel: Channel::Viseme,
            value_millionths: 450000,
            weight_millionths: 1000000,
        })
    })
    .unwrap();
    // Test fixture adapter only. The assets lane supplies these sparse Source-space rows.
    let mut rows = Vec::new();
    for target in &targets {
        for (vertex, (&[y, z, x], &[ny, nz, nx])) in
            target.positions.iter().zip(&target.normals).enumerate()
        {
            if [x, y, z] != [0.; 3] || [nx, ny, nz] != [0.; 3] {
                rows.push(gpu::Contribution {
                    vertex: vertex as u32,
                    flex: target.desc as u16,
                    position: [x, y, z].map(|p| (f64::from(p) * 65536.0 / 0.0254).round() as i32),
                    normal: [nx, ny, nz],
                });
            }
        }
    }
    let page = gpu::MorphPage::new(vertices as u32, rig.descriptions().len() as u32, rows).unwrap();
    let mut weights = vec![0; 2 * page.flexes() as usize];
    page.write_weights(&face, &mut weights[..page.flexes() as usize])
        .unwrap();
    let (params, groups) = page.dispatch(2).unwrap();
    let device = compute::Compute::new(
        gpu::MORPH_SHADER,
        "morph",
        page.assets(),
        &weights,
        (vertices * 2 * 32) as u64,
        1,
    );
    device.run(params, groups, 0);
    let result = device.output::<gpu::MorphDelta>();
    let mut moved = 0;
    for (v, delta) in result[..vertices].iter().enumerate() {
        assert_eq!(*delta, page.delta(v as u32, face.weights()).unwrap());
        moved += usize::from(delta[0] != [0; 4]);
    }
    assert!(moved > 0);
    assert!(result[vertices..].iter().all(|d| *d == [[0; 4]; 2]));
    eprintln!(
        "moved {moved}/{vertices} vertices, {} bytes, {} ns",
        page.assets().len() * 4,
        device.times_ns()[0]
    );
}

#[test]
#[ignore = "headless Vulkan and the build 6997 install"]
fn model_space_mask_and_nested_directional_blend_match_cpu_at_every_joint() {
    let install = crate::shared_install();
    let blood = load(install, "bloodseeker");
    let nested = load(install, "bristleback");
    let mut upper = Animator::new(&blood);
    let mut grid = Animator::new(&nested);
    let sequence = blood.sequence_named("cast_thirst").unwrap();
    start(
        &mut upper,
        Slot::overlay(3).unwrap(),
        sequence,
        0,
        0,
        Rate::NORMAL,
    );
    let sequence = nested
        .sequence_named("bristleback_shard_8_way_soike_2022_weapon")
        .unwrap();
    let axes = &nested.sequence(sequence).unwrap().grid.axes;
    let mut drivers = PoseInputs::new(&nested);
    drivers
        .set(
            axes[0].as_ref().unwrap().parameter().unwrap(),
            PoseValue(-36555),
        )
        .unwrap();
    drivers
        .set(
            axes[1].as_ref().unwrap().parameter().unwrap(),
            PoseValue(24812),
        )
        .unwrap();
    grid.set_drivers(GameTime(0), &drivers).unwrap();
    start(&mut grid, Slot::Base, sequence, 0, 0, Rate::NORMAL);
    let mut packed = Batch::default();
    let base = blood.bind_pose().len();
    let actors = [(&upper, &blood, 0), (&grid, &nested, base)];
    packed
        .update(&actors.map(|(animator, _, start)| Instance {
            animator,
            palette: PaletteBase(start as u32),
        }))
        .unwrap();
    let times = [0, 1, 33333, 81011, 190000, 250000, 320017, 510934, 733333];
    let gpu = compute::Compute::new(
        gpu::SHADER,
        "animate",
        packed.assets(),
        packed.instances(),
        (packed.palette_len() * 48) as u64,
        times.len() as u32,
    );
    for (i, time) in times.into_iter().enumerate() {
        let at = GameTime(time);
        gpu.run(packed.sample(at).unwrap(), packed.workgroups(), i as u32);
        let rows: Vec<gpu::Bone> = gpu.output();
        for &(anim, graph, start) in &actors {
            let mut sampler = PoseSampler::new(graph);
            sampler.sample(anim.state(at).unwrap()).unwrap();
            let mut cpu = Palette::new(graph).unwrap();
            let expected = cpu.solve(sampler.local()).unwrap();
            for (joint, reference) in expected.iter().enumerate() {
                assert_eq!(
                    &rows[start + joint],
                    reference,
                    "palette {start} joint {joint} t {time}"
                );
            }
        }
    }
}

#[test]
#[ignore = "headless Vulkan and the build 7029 install"]
fn wide_skeleton_over_256_bones_matches_cpu_at_every_joint() {
    let install = crate::shared_install();
    let bex = load(install, "bex");
    assert!(
        bex.bind_pose().len() > 256 && bex.bind_pose().len() <= gpu::MAX_BONES,
        "expected Bex wide skeleton > 256 and <= {}, got {}",
        gpu::MAX_BONES,
        bex.bind_pose().len()
    );
    let mut anim = Animator::new(&bex);
    let idle = bex
        .activity("ACT_DOTA_IDLE")
        .or_else(|| bex.activity("ACT_DOTA_LOADOUT"))
        .expect("bex idle activity");
    anim.start(
        Slot::Base,
        AnimIntent {
            selection: Selection::Activity(idle, &[]),
            phase: Phase::Gesture,
            key: DrawKey {
                match_id: MatchId(1),
                perspective: Perspective(0),
                instance: InstanceId(42),
                occurrence: OccurrenceId(1),
                role: 0,
                path: 0,
                ordinal: 0,
            },
            timing: Timing {
                at: GameTime(0),
                age: Age::ZERO,
                rate: Rate::NORMAL,
            },
        },
    )
    .unwrap();
    let mut packed = Batch::default();
    packed
        .update(&[Instance {
            animator: &anim,
            palette: PaletteBase(0),
        }])
        .unwrap();
    let times = [0, 33_333, 250_000, 750_000];
    let gpu = compute::Compute::new(
        gpu::SHADER,
        "animate",
        packed.assets(),
        packed.instances(),
        (packed.palette_len() * 48) as u64,
        times.len() as u32,
    );
    let identity: gpu::Bone = [[65536, 0, 0, 0], [0, 65536, 0, 0], [0, 0, 65536, 0]];
    let mut moved_joints = 0usize;
    for (frame, time) in times.into_iter().enumerate() {
        let at = GameTime(time);
        gpu.run(
            packed.sample(at).unwrap(),
            packed.workgroups(),
            frame as u32,
        );
        let rows: Vec<gpu::Bone> = gpu.output();
        let mut sampler = PoseSampler::new(&bex);
        sampler.sample(anim.state(at).unwrap()).unwrap();
        let mut cpu = Palette::new(&bex).unwrap();
        let expected = cpu.solve(sampler.local()).unwrap();
        assert_eq!(expected.len(), bex.bind_pose().len());
        for (joint, reference) in expected.iter().enumerate() {
            assert_eq!(
                &rows[joint],
                reference,
                "wide skeleton frame {frame} joint {joint}/{len} t {time}",
                len = expected.len()
            );
            if *reference != identity {
                moved_joints += 1;
            }
        }
    }
    assert!(
        moved_joints > 256,
        "expected animated non-identity bones across Bex's wide skeleton, got {moved_joints}"
    );
}
