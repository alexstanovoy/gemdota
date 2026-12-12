//! Compare structured outputs and intermediate storage. No frame is saved.
use super::appearance::mount;
use bota_proto::{HeroId, SlotId, Vec2};
use gemdota2_engine::api::{Action, Input};
use gemdota2_render::{self as gpu, Projection, Renderer, Sample};
use gemdota2_testkit::{Client, Expected, Server, expect};

fn device() -> (wgpu::Device, wgpu::Queue) {
    pollster::block_on(async {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await
            .unwrap();
        let tier = gpu::Tier::choose(adapter.features()).unwrap();
        adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: tier.feature(),
                ..Default::default()
            })
            .await
            .unwrap()
    })
}

#[test]
fn live_bracket_and_cooked_skeleton_reach_the_device_exactly() {
    verify_pose(None);
}

#[test]
fn every_animated_vertex_matches_independent_wide_integer_skinning() {
    // An explicit pose fixture. No inferred gameplay transition.
    verify_pose(Some("berserkers_call"));
}

fn verify_pose(sequence: Option<&str>) {
    let server = Server::demo();
    let [mut player, mut opponent] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = player.frame().presented();
    player.act(Input::Play(
        stamp,
        Action::Move(Vec2::from_ints(6600, 10560)),
    ));
    for _ in 0..12 {
        Client::step(&mut player, &mut opponent);
    }
    let frame = player.frame();
    let unit = frame.hero(SlotId(0)).unwrap();
    let (app, _, _, _) = mount(unit.observation().template.unwrap());
    let art = app.appearance(&unit).unwrap();
    let graph =
        gemdota2_anim::SequenceGraph::read(&heatel::Resource::parse(&art.source.bytes).unwrap())
            .unwrap();
    let mut sampler = gemdota2_anim::PoseSampler::new(&graph);
    if let Some(name) = sequence {
        use gemdota2_anim::{Cycle, PoseInputs, Weight};
        let authored = graph.sequence_named(name).unwrap();
        sampler
            .layer(
                authored,
                Cycle::fraction(1 << 31),
                Weight::ONE,
                &PoseInputs::new(&graph),
            )
            .unwrap();
        expect(
            sampler.local() != graph.bind_pose(),
            Expected::contract("nontrivial authored gesture at half cycle", true),
        );
    }
    verify_actor(&app, &frame, &graph, sampler.local());
}

pub(super) fn verify_actor(
    app: &gemdota2_engine::api::ClientApp<gemdota2_feed::Session>,
    frame: &gemdota2_engine::api::WorldFrame<'_>,
    graph: &gemdota2_anim::SequenceGraph,
    local: &[gemdota2_anim::BonePose],
) {
    let unit = frame.hero(SlotId(0)).unwrap();
    let art = app.appearance(&unit).unwrap();
    let model = art.model;
    let mut pose = gemdota2_anim::BoneMatrices::new(graph);
    pose.solve(graph, local).unwrap();
    let palette = pose
        .palette()
        .iter()
        .map(|matrix| gpu::Bone::from_columns(matrix.to_cols_array_2d()).unwrap())
        .collect::<Vec<_>>();
    let header = frame.header();
    let mut upload = gpu::Upload::new(app.pack().unwrap(), app.assets().unwrap(), 256 << 20);
    let lod = model.levels().next().unwrap();
    let id = upload
        .model(
            model,
            lod,
            model.default_mask,
            usize::from(art.appearance.base.skin),
            1,
        )
        .unwrap();
    let (device, queue) = device();
    let config = gpu::Config {
        size: [128, 128],
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        shadow_size: 128,
        batching: gpu::Batching::Direct,
        timestamps: false,
        max_bytes: 256 << 20,
    };
    let (mut renderer, mut projection) = upload.scene(header, [1, 1], |scene| {
        (
            Renderer::new(&device, &queue, config, scene).unwrap(),
            Projection::new(scene, &device.limits()).unwrap(),
        )
    });
    let transform = gpu::Transform {
        scale: art.appearance.scale.q16() as f32 / 65536.,
        ..gpu::Transform::IDENTITY
    };
    let body = gpu::Body {
        key: unit.key(),
        part: 0,
        model: id,
        bracket: unit.bracket(),
        palette: &palette,
        instance: gpu::Instance {
            from: transform,
            to: transform,
            radius: 256,
            tint: [1.; 4],
        },
    };
    let sample = projection
        .publish(header, &[body], &mut Vec::new(), |batch| {
            renderer.apply(batch)
        })
        .unwrap();
    expect(
        sample,
        Expected::contract(
            "the device receives the same Q0.16 fraction",
            Sample::from_q16(header.fraction),
        ),
    );
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 128,
            height: 128,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: config.format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let center = unit.transform();
    let [x, y] = center.xy.map(|v| v as f32 / 65536.);
    let clip = [
        [1. / 128., 0., 0., 0.],
        [0., 1. / 128., 0., 0.],
        [0., 0., -1. / 512., 0.],
        [-x / 128., -y / 128., 0.75, 1.],
    ];
    let view = gpu::View {
        environment: None,
        sample,
        view_projection: clip,
        light_projection: clip,
        eye: [center.xy[0], center.xy[1], 256 << 16],
        light_direction: [0., 0., -1.],
        sun: [1.; 3],
        ambient: [1.; 3],
        fog_bounds: [x - 128., y - 128., 256., 256.],
        fog_light: 0.,
        exposure: 1.,
    };
    renderer
        .draw(view, &target.create_view(&Default::default()))
        .unwrap();
    let record = pollster::block_on(renderer.samples(gpu::InstanceId {
        model: id,
        slot: 0,
        generation: 0,
    }))
    .unwrap();
    expect(
        (record.origin, record.facing),
        Expected::self_check(
            "live fixed CPU sample vs device",
            ([center.xy[0], center.xy[1], 0], center.facing),
        ),
    );
    let mut vertices = 0;
    for mesh in model.visible(lod, model.default_mask) {
        for part in &mesh.primitives {
            let data = &mesh.buffers[usize::from(part.vertices)];
            for index in 0..data.positions.len() {
                let point = data
                    .positions
                    .get(index)
                    .unwrap()
                    .map(|v| i32::try_from(v).expect("compact actor point"));
                let reference = skin(
                    point,
                    &palette,
                    [data.skin.get(index), data.secondary.get(index)],
                );
                if record.skinned.get(vertices) != Some(&reference) {
                    panic!(
                        "vertex {vertices} at tick {}: expected {reference:?}, received {:?}",
                        header.tick,
                        record.skinned.get(vertices)
                    );
                }
                vertices += 1;
            }
        }
    }
    expect(
        record.skinned.len(),
        Expected::contract("one result for each submitted vertex", vertices),
    );
    expect(
        record.skinned.is_empty(),
        Expected::contract("installed indexed body", false),
    );
}

fn skin(
    point: [i32; 3],
    palette: &[gpu::Bone],
    sets: [Option<&gemdota2_assets::model::Weights>; 2],
) -> [i32; 3] {
    let mut total = [0i128; 3];
    let mut any = false;
    for set in sets.into_iter().flatten() {
        for (joint, weight) in set.joints.into_iter().zip(set.weights) {
            if weight == 0 {
                continue;
            }
            any = true;
            for (sum, row) in total.iter_mut().zip(palette[usize::from(joint)].0) {
                let mut value = i128::from(row[3]);
                for (a, b) in row.iter().zip(point) {
                    value += (i128::from(*a) * i128::from(b)).div_euclid(65536);
                }
                *sum += (value * i128::from(weight)).div_euclid(32768);
            }
        }
    }
    if any {
        total.map(|v| i32::try_from(v).unwrap())
    } else {
        point
    }
}
