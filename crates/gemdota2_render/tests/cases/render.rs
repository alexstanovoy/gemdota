use crate::gpu;

use gemdota2_render::*;
use gemdota2_ui::{LayoutUnit, Viewport};

fn device_and_queue() -> (crate::GpuPermit, wgpu::Device, wgpu::Queue) {
    crate::shared_device()
}

pub(crate) const UNIT: i32 = 65536;
const IDENTITY: [[f32; 4]; 4] = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];

pub(crate) fn camera() -> View {
    View {
        environment: None,
        view_projection: IDENTITY,
        light_projection: IDENTITY,
        sample: Sample::START,
        eye: [0, 0, 2 * UNIT],
        light_direction: [0., 0., 1.],
        sun: [1.; 3],
        ambient: [0.; 3],
        fog_bounds: [-1., -1., 2., 2.],
        fog_light: 0.,
        exposure: 1.,
    }
}

fn white() -> Page<'static> {
    Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[255; 4],
    }
}

fn unlit(layer: u32) -> Material {
    Material::unlit(Image {
        page: PageId::new(0),
        layer,
    })
}

fn vertex([x, y]: [i32; 2]) -> Vertex {
    Vertex {
        position: [x * UNIT, y * UNIT, UNIT / 2],
        normal: [0., 0., 1.],
        tangent: [1., 0., 0., 1.],
        uv: [0.5; 2],
        joints: [0; 8],
        weights: [4096; 8],
        blend: [1., 0., 0., 0.],
        softness: [0.5; 4],
        paint: [1.; 4],
        face: 0,
    }
}

fn id(slot: u32, generation: u32) -> InstanceId {
    InstanceId {
        model: ModelId::new(0),
        slot,
        generation,
    }
}

fn instance(x: i32) -> Instance {
    let pose = Transform {
        origin: [x * UNIT, 0, 0],
        ..Transform::IDENTITY
    };
    Instance {
        from: pose,
        to: pose,
        radius: 2,
        tint: [1.; 4],
        cut: None,
    }
}

pub(crate) fn fog(value: &'static [u8]) -> Delta<'static> {
    Delta::Fog {
        origin: [0, 0],
        size: [1, 1],
        visibility: value,
    }
}

fn apply(renderer: &mut Renderer, sequence: u64, changes: &[Delta<'_>]) -> Result<(), Error> {
    renderer.apply(Batch {
        epoch: Epoch::new(10),
        sequence,
        changes,
    })
}

#[test]
fn ordered_compaction_depth_skin_fog_and_transactional_slot_reuse() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([17, 9], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let page = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 2,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[0, 255, 0, 255, 255, 0, 0, 255],
    };
    let mat = Material {
        casts_shadow: true,
        ..unlit(1)
    };
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = [Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let models = [Model {
        capacity: 130,
        bones: 1,
        faces: 0,
        parts: &parts,
    }];
    let scene = Scene {
        first_sequence: 0,
        epoch: Epoch::new(10),
        pages: &[page],
        materials: &[mat],
        models: &models,
        overlay: None,
        fog_size: [1, 1],
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let capture = |renderer: &mut Renderer, view| {
        let stats = renderer.draw(view, &target).unwrap();
        let snapshot = pollster::block_on(renderer.snapshot(&output)).unwrap();
        (stats, snapshot)
    };
    let (_, empty) = capture(&mut renderer, camera());
    assert_eq!(empty.color, vec![0; 17 * 9 * 4]);
    assert_eq!(empty.depth, vec![1_f32.to_bits(); 17 * 9]);
    let live = [id(0, 1), id(63, 1), id(64, 1), id(129, 1)];
    let mut updates = live
        .map(|id| Delta::Spawn(id, instance(0), &[Bone::IDENTITY]))
        .to_vec();
    updates.push(Delta::Spawn(id(121, 1), instance(8), &[Bone::IDENTITY]));
    updates.push(fog(&[255]));
    apply(&mut renderer, 0, &updates).unwrap();
    let (_, lit) = capture(&mut renderer, camera());
    assert_eq!(lit.draws.len(), 2);
    assert_eq!(lit.draws[0].visible, [[0, 0], [63, 0], [64, 0], [129, 0]]);
    assert_eq!(lit.draws[1].visible, lit.draws[0].visible);
    assert_eq!(lit.color, [255, 0, 0, 255].repeat(17 * 9));
    assert_eq!(lit.depth, vec![0.5_f32.to_bits(); 17 * 9]);
    let next = id(0, 2);
    let invalid = [
        fog(&[0]),
        Delta::Despawn(live[0]),
        Delta::Spawn(next, instance(0), &[Bone::IDENTITY]),
        Delta::Despawn(live[0]),
    ];
    assert_eq!(
        apply(&mut renderer, 1, &invalid),
        Err(Error::Instance(live[0]))
    );
    let (idle, same) = capture(&mut renderer, camera());
    assert_eq!(same, lit);
    assert_eq!((idle.uploaded_bytes, idle.compute_dispatches), (0, 0));
    let mut bone = Bone::IDENTITY;
    bone.0[2][3] = -UNIT / 4;
    apply(
        &mut renderer,
        1,
        &[
            Delta::Despawn(live[0]),
            Delta::Spawn(next, instance(0), &[bone]),
            fog(&[0]),
        ],
    )
    .unwrap();
    let (_, dark) = capture(&mut renderer, camera());
    assert_eq!(dark.depth, vec![0.25_f32.to_bits(); 17 * 9]);
    assert_eq!(dark.color, [0, 0, 0, 255].repeat(17 * 9));
    assert_eq!(
        apply(&mut renderer, 2, &[Delta::Despawn(live[0])]),
        Err(Error::Instance(live[0]))
    );
    apply(
        &mut renderer,
        2,
        &[fog(&[255]), Delta::Palette(next, &[Bone::IDENTITY])],
    )
    .unwrap();
    let (_, reused) = capture(&mut renderer, camera());
    assert_eq!(reused, lit);
    let mut direct = Renderer::new(
        &device,
        &queue,
        Config {
            batching: Batching::Direct,
            ..config
        },
        &scene,
    )
    .unwrap();
    apply(&mut direct, 0, &updates).unwrap();
    assert_eq!(capture(&mut direct, camera()).1, lit);
}

#[test]
fn retained_overlay_respects_half_open_clip_order_and_partial_replacement() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 4], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let page = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 2,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[255, 255, 255, 255, 0, 0, 255, 255],
    };
    let overlay = Overlay {
        pages: &[page],
        capacity: 3,
    };
    let scene = Scene {
        first_sequence: 0,
        epoch: Epoch::new(10),
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1, 1],
        overlay: Some(overlay),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let quad = Quad {
        corners: [[0, 0], [512, 0], [512, 256], [0, 256]],
        clip: [0, 0, 512, 256],
        uv: [0., 0., 1., 1.],
        tint: [1., 0., 0., 1.],
        ..Quad::default()
    };
    let blue = Quad {
        clip: [128, 64, 384, 192],
        layer: 1,
        tint: [1.; 4],
        ..quad
    };
    let green = Quad {
        clip: [320, 0, 448, 256],
        mask: true,
        tint: [0., 1., 0., 1.],
        ..quad
    };
    let capture = |renderer: &mut Renderer| {
        let stats = renderer.draw(camera(), &target).unwrap();
        let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
        (stats, image.color)
    };
    apply(
        &mut renderer,
        0,
        &[Delta::Quads {
            first: QuadIndex::new(0),
            items: &[quad, blue, green],
        }],
    )
    .unwrap();
    let (first, image) = capture(&mut renderer);
    assert_eq!(first.draws, 2);
    let red = [255, 0, 0, 255];
    let expected = (0..32)
        .flat_map(|i| match (i % 8, i / 8) {
            (5..=6, _) => [0, 255, 0, 255],
            (2..=4, 1..=2) => [0, 0, 255, 255],
            _ => red,
        })
        .collect::<Vec<_>>();
    assert_eq!(image, expected);
    assert_eq!(
        apply(
            &mut renderer,
            1,
            &[
                Delta::TruncateQuads(1),
                Delta::Quads {
                    first: QuadIndex::new(2),
                    items: &[green]
                }
            ]
        ),
        Err(Error::Invalid("quad range"))
    );
    let (idle, unchanged) = capture(&mut renderer);
    assert_eq!(idle.uploaded_bytes, 0);
    assert_eq!(unchanged, expected);
    apply(
        &mut renderer,
        1,
        &[
            Delta::TruncateQuads(2),
            Delta::Quads {
                first: QuadIndex::new(1),
                items: &[quad],
            },
        ],
    )
    .unwrap();
    let (changed, last) = capture(&mut renderer);
    // One replaced GpuQuad (208 bytes, including label-box `brush_rect`).
    assert_eq!(changed.uploaded_bytes, 208);
    assert_eq!(last, red.repeat(32));
    apply(&mut renderer, 2, &[Delta::TruncateQuads(0)]).unwrap();
    assert_eq!(capture(&mut renderer).1, vec![0; 128]);
}

use crate::install_support as install;

#[test]
fn installed_texel_round_trips_srgb_and_vmat_cutoff_exposes_the_layer_behind_it() {
    let install = install::Install::open();
    let model = install.model("faceless_void");
    let vmat = install.material(&model.meshes[0].primitives[0].material);
    let cutoff = vmat.float("g_flAlphaTestReference").unwrap();
    assert_eq!(cutoff, 0.5);
    let color = vmat
        .textures
        .iter()
        .find(|(name, _)| name == "g_tColor")
        .unwrap();
    let image = install.texture(&color.1);
    assert_eq!(image.pixel_format(), heatel::texture::PixelFormat::Bc1);
    let level = image.mip(0).unwrap();
    let [width, height, _] = level.dimensions();
    let pixels = level.decode_rgba8(0, 0, Default::default()).unwrap();
    // Select a stored endpoint. An interpolated BC palette entry has a
    // decoder-dependent rounding rule on different graphics hardware.
    let (at, expected) = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .find(|(i, rgba)| {
            let x = *i as u32 % width;
            let y = *i as u32 / width;
            let block = ((y / 4) * (width / 4) + x / 4) as usize * 8;
            let selector = level.data()[block + 4 + (y % 4) as usize] >> (2 * (x % 4)) & 3;
            selector < 2 && rgba[3] == 255 && rgba[0] != rgba[1] && rgba[2] > 0
        })
        .unwrap();
    let uv = [
        ((at as u32 % width) as f32 + 0.5) / width as f32,
        ((at as u32 / width) as f32 + 0.5) / height as f32,
    ];
    let page = Page {
        size: [width, height],
        display: [width, height],
        layers: 1,
        mips: 1,
        format: PageFormat::Bc1RgbaUnormSrgb,
        data: level.data(),
    };
    let texture = Image {
        page: PageId::new(0),
        layer: 0,
    };
    let materials = [
        Material::unlit(texture),
        Material {
            cutoff,
            ..Material::unlit(texture)
        },
    ];
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(|p| Vertex { uv, ..vertex(p) });
    let part = Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    };
    let back = [part];
    let front = [Part {
        material: MaterialId::new(1),
        ..part
    }];
    let models = [
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &back,
        },
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &front,
        },
    ];
    let scene = Scene {
        first_sequence: 0,
        epoch: Epoch::new(10),
        pages: &[page],
        materials: &materials,
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([3, 3], Batching::Indirect);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let front_id = InstanceId {
        model: ModelId::new(1),
        ..id(0, 1)
    };
    let pose = |alpha| Instance {
        tint: [0., 0., 0., alpha],
        ..instance(0)
    };
    let mut bone = Bone::IDENTITY;
    bone.0[2][3] = -UNIT / 4;
    apply(
        &mut renderer,
        0,
        &[
            fog(&[255]),
            Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(front_id, pose(0.25), &[bone]),
        ],
    )
    .unwrap();
    renderer.draw(camera(), &target).unwrap();
    let cut = pollster::block_on(renderer.snapshot(&output)).unwrap();
    // Dota 7029 filmic tonemapping runs on the linear HDR buffer before sRGB encoding.
    let srgb_filmic = |channel: u8| -> u8 {
        let lin = gemdota2_draw::overlay::srgb_to_linear(f32::from(channel) / 255.0);
        let mapped = material::dota_filmic(lin);
        let enc = if mapped <= 0.003_130_8 {
            12.92 * mapped
        } else {
            1.055 * libm::powf(mapped, 1.0 / 2.4) - 0.055
        };
        (enc.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    let expected_filmic = [
        srgb_filmic(expected[0]),
        srgb_filmic(expected[1]),
        srgb_filmic(expected[2]),
        expected[3],
    ];
    for px in cut.color.as_chunks::<4>().0 {
        for c in 0..4 {
            assert!(
                px[c].abs_diff(expected_filmic[c]) <= 1,
                "cut pixel {px:?} vs expected filmic {expected_filmic:?}"
            );
        }
    }
    assert_eq!(cut.depth, [0.5f32.to_bits(); 9]);
    apply(&mut renderer, 1, &[Delta::Keyframe(front_id, pose(cutoff))]).unwrap();
    renderer.draw(camera(), &target).unwrap();
    let opaque = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(opaque.depth, [0.25f32.to_bits(); 9]);
    assert_eq!(opaque.color, [0, 0, 0, 255].repeat(9));
    // The surviving foreground covers the same pixels under the
    // projected veil. Distance fog is applied to that result last.
    apply(&mut renderer, 2, &[fog(&[0])]).unwrap();
    let mut view = camera();
    let mut zone = Environment {
        fog_start: 10.,
        fog_end: 20.,
        fog_exponent: 2.,
        veil_tint: [0., 1., 0.],
        distance_fog: [0., 0., 1.],
        ..Environment::default()
    };
    view.environment = Some(zone);
    renderer.draw(view, &target).unwrap();
    let veiled = pollster::block_on(renderer.snapshot(&output)).unwrap();
    // Under Dota 7029 FoW luma-power transfer, black surface (lum=0) clamps pow(lum, darkness)
    // to floor 0.5 -> veil_tint * 0.5 = [0, 0.5, 0], then filmic tonemap + sRGB encoding.
    let expected_veil = {
        let mapped = material::dota_filmic(0.5);
        let enc = 1.055 * libm::powf(mapped, 1.0 / 2.4) - 0.055;
        [0, (enc * 255.0).round() as u8, 0, 255]
    };
    for px in veiled.color.as_chunks::<4>().0 {
        assert_eq!(px[0], 0);
        assert!(
            px[1].abs_diff(expected_veil[1]) <= 1,
            "veiled pixel {px:?} vs expected {expected_veil:?}"
        );
        assert_eq!(px[2], 0);
        assert_eq!(px[3], 255);
    }
    assert_eq!(veiled.depth, opaque.depth);
    zone.fog_start = 0.;
    zone.fog_end = 1.;
    view.environment = Some(zone);
    renderer.draw(view, &target).unwrap();
    let distant = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(distant.color, [0, 0, 255, 255].repeat(9));
    assert_eq!(distant.depth, opaque.depth);
}

#[test]
fn frustum_selection_and_lod_at_signed_extremes_do_not_lose_a_caster() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([3, 3], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let page = white();
    let mat = Material {
        casts_shadow: true,
        ..unlit(0)
    };
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let part = Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: Some(2),
    };
    let parts = [
        part,
        Part {
            near: 2,
            far: None,
            ..part
        },
    ];
    let models = [Model {
        capacity: 3,
        bones: 1,
        faces: 0,
        parts: &parts,
    }];
    let scene = Scene {
        first_sequence: 0,
        epoch: Epoch::new(10),
        pages: &[page],
        materials: &[mat],
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let edge = |x| Transform {
        origin: [x, 0, 0],
        ..Transform::IDENTITY
    };
    let moving = Instance {
        from: edge(i32::MIN),
        to: edge(i32::MAX),
        ..instance(0)
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(id(0, 1), moving, &[Bone::IDENTITY]),
            Delta::Spawn(id(1, 1), instance(8), &[Bone::IDENTITY]),
            Delta::Spawn(id(2, 1), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    let mut view = camera();
    view.sample = Sample::at(
        GameTime::from_micros(0),
        GameTime::from_micros(-1),
        GameTime::from_micros(1),
    )
    .unwrap();
    view.light_projection[3][0] = -8.;
    renderer.draw(view, &target).unwrap();
    let data = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert!(data.draws[0].visible.is_empty());
    assert_eq!(data.draws[1].visible, [[1, 0]]);
    assert!(data.draws[2].visible.is_empty());
    assert_eq!(data.draws[3].visible, [[0, 0], [2, 0]]);
    assert_eq!(
        pollster::block_on(renderer.samples(id(0, 1)))
            .unwrap()
            .origin,
        [-1, 0, 0]
    );
    view.sample = Sample::END;
    renderer.draw(view, &target).unwrap();
    assert_eq!(
        pollster::block_on(renderer.samples(id(0, 1)))
            .unwrap()
            .origin,
        [i32::MAX, 0, 0]
    );
    assert_eq!(
        pollster::block_on(renderer.snapshot(&output))
            .unwrap()
            .draws[3]
            .visible,
        [[2, 0]]
    );
}

#[test]
fn opaque_draws_precede_translucent_draws_and_equal_depth_keeps_paint_order() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([3, 3], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let page = white();
    let base = unlit(0);
    let materials = [
        Material {
            blend: Blend::Alpha,
            ..base
        },
        base,
        Material {
            blend: Blend::Alpha,
            ..base
        },
    ];
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = [0, 1, 2].map(|i| {
        [Part {
            vertices: &vertices,
            indices: &[0, 1, 2, 0, 2, 3],
            material: MaterialId::new(i),
            near: 0,
            far: None,
        }]
    });
    let models = parts.each_ref().map(|parts| Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts,
    });
    let scene = Scene {
        first_sequence: 0,
        epoch: Epoch::new(10),
        pages: &[page],
        materials: &materials,
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let actor = |model| InstanceId {
        model: ModelId::new(model),
        ..id(0, 1)
    };
    let pose = |tint| Instance {
        tint,
        ..instance(0)
    };
    let mut bone = Bone::IDENTITY;
    bone.0[2][3] = -UNIT / 4;
    apply(
        &mut renderer,
        0,
        &[
            fog(&[255]),
            Delta::Spawn(actor(0), pose([0., 1., 0., 1.]), &[bone]),
            Delta::Spawn(actor(1), pose([1., 0., 0., 1.]), &[Bone::IDENTITY]),
            Delta::Spawn(actor(2), pose([0., 0., 1., 1.]), &[bone]),
        ],
    )
    .unwrap();
    renderer.draw(camera(), &target).unwrap();
    let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(
        image
            .draws
            .iter()
            .map(|d| d.visible[0][1])
            .collect::<Vec<_>>(),
        [1, 0, 2]
    );
    assert_eq!(image.depth, [0.5_f32.to_bits(); 9]);
    assert_eq!(image.color, [0, 0, 255, 255].repeat(9));
    apply(&mut renderer, 1, &[Delta::Despawn(actor(2))]).unwrap();
    renderer.draw(camera(), &target).unwrap();
    let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(image.color, [0, 255, 0, 255].repeat(9));
}

/// The same two panes of glass come in every pack, in packs that differ by whatever else is in them.
#[test]
fn panes_of_glass_lie_in_the_same_order_whichever_pack_they_come_from() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([3, 3], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let glass = Material {
        blend: Blend::Alpha,
        ..unlit(0)
    };
    let seen_with = |pack: u8| {
        let empty = Scene {
            first_sequence: 0,
            epoch: Epoch::new(10),
            pages: &[white()],
            materials: &[],
            models: &[],
            fog_size: [1, 1],
            overlay: None,
        };
        let mut renderer = Renderer::new(&device, &queue, config, &empty).unwrap();
        let panes = [("green", [0., 1., 0., 0.5]), ("blue", [0., 0., 1., 0.5])];
        let mut spawns = vec![fog(&[255])];
        for (name, tint) in panes {
            let identity = |tag: &[u8]| Identity::in_pack(tag, [pack; 32], name.as_bytes());
            let material = renderer
                .admit_material(identity(b"material"), glass)
                .unwrap();
            let part = Part {
                vertices: &vertices,
                indices: &[0, 1, 2, 0, 2, 3],
                material,
                near: 0,
                far: None,
            };
            let model = Model {
                capacity: 1,
                bones: 1,
                faces: 0,
                parts: &[part],
            };
            let (model, _) = renderer.admit_model(identity(b"model"), &model).unwrap();
            let pane = Instance {
                tint,
                ..instance(0)
            };
            let slot = InstanceId { model, ..id(0, 1) };
            spawns.push(Delta::Spawn(slot, pane, &[Bone::IDENTITY]));
        }
        renderer.prepare().unwrap();
        apply(&mut renderer, 0, &spawns).unwrap();
        renderer.draw(camera(), &target).unwrap();
        pollster::block_on(renderer.snapshot(&output))
            .unwrap()
            .color
    };
    let first = seen_with(0);
    assert_ne!(first[1], first[2], "one pane lies over the other");
    for pack in 1..12 {
        assert_eq!(seen_with(pack), first, "pack {pack}");
    }
}

#[test]
fn malformed_scene_data_is_rejected_before_gpu_work_or_advancing_the_epoch() {
    use wgpu::Features as F;
    assert_eq!(Tier::choose(F::empty()), Err(Error::Compression));
    assert_eq!(Tier::choose(F::TEXTURE_COMPRESSION_ETC2), Ok(Tier::Etc2));
    assert_eq!(
        Tier::choose(F::TEXTURE_COMPRESSION_ETC2 | F::TEXTURE_COMPRESSION_ASTC),
        Ok(Tier::Astc)
    );
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([4, 4], Batching::Direct);
    let epoch = Epoch::new(10);
    let empty = Scene {
        first_sequence: 0,
        epoch,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1, 1],
        overlay: None,
    };
    let page = Page {
        size: [4, 4],
        display: [4, 4],
        layers: 1,
        mips: 2,
        format: PageFormat::Bc1RgbaUnormSrgb,
        data: &[0; 8],
    };
    let load = |scene: &Scene<'_>| Renderer::new(&device, &queue, config, scene).err();
    assert_eq!(
        load(&Scene {
            pages: &[page],
            ..empty
        }),
        Some(Error::Page(
            PageId::new(0),
            "wrong byte length for mip chain"
        ))
    );
    let material = unlit(0);
    assert_eq!(
        load(&Scene {
            materials: &[material],
            ..empty
        }),
        Some(Error::Page(PageId::new(0), "missing page"))
    );
    assert_eq!(
        Renderer::new(
            &device,
            &queue,
            Config {
                max_bytes: 1,
                ..config
            },
            &empty
        )
        .err(),
        Some(Error::Limit("GPU payload"))
    );
    let mut renderer = Renderer::new(&device, &queue, config, &empty).unwrap();
    let other = Epoch::new(11);
    assert_eq!(
        renderer.apply(Batch {
            epoch: other,
            sequence: 0,
            changes: &[]
        }),
        Err(Error::Epoch {
            expected: epoch,
            actual: other
        })
    );
    assert_eq!(
        apply(&mut renderer, 0, &[fog(&[])]),
        Err(Error::Invalid("fog rectangle"))
    );
    assert_eq!(
        apply(&mut renderer, 1, &[]),
        Err(Error::Sequence {
            expected: 0,
            actual: 1
        })
    );
    apply(&mut renderer, 0, &[]).unwrap();
}

#[test]
fn descending_positions_round_down_in_the_published_bracket() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([1, 1], Batching::Indirect);
    let page = white();
    let mat = unlit(0);
    let vertices = [[-1, -1], [1, -1], [1, 1]].map(vertex);
    let part = Part {
        vertices: &vertices,
        indices: &[0, 1, 2],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    };
    let model = Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts: &[part],
    };
    let scene = Scene {
        first_sequence: 722,
        epoch: Epoch::new(10),
        pages: &[page],
        materials: &[mat],
        models: &[model],
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let start = Transform {
        origin: [i32::MAX, i32::MIN, 1],
        ..Transform::IDENTITY
    };
    let end = Transform {
        origin: [i32::MIN, i32::MAX, 0],
        facing: 32768,
        ..Transform::IDENTITY
    };
    let actor = Instance {
        from: start,
        to: end,
        ..instance(0)
    };
    apply(
        &mut renderer,
        722,
        &[Delta::Spawn(id(0, 0), actor, &[Bone::IDENTITY])],
    )
    .unwrap();
    let mut view = camera();
    view.sample = Sample::from_q16(32768);
    let output = gpu::output(&device, config);
    renderer
        .draw(view, &output.create_view(&Default::default()))
        .unwrap();
    let samples = pollster::block_on(renderer.samples(id(0, 0))).unwrap();
    assert_eq!(samples.origin, [-1, -1, 0]);
    assert_eq!(samples.facing, 49152);
}

#[test]
fn glyph_upload_changes_only_the_requested_atlas_rectangle() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([4, 2], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let page = Page {
        size: [4, 2],
        display: [4, 2],
        layers: 2,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[0; 16],
    };
    let overlay = Overlay {
        pages: &[page],
        capacity: 1,
    };
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1, 1],
        overlay: Some(overlay),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let quad = Quad {
        corners: [[0, 0], [256, 0], [256, 128], [0, 128]],
        clip: [0, 0, 256, 128],
        uv: [0., 0., 1., 1.],
        layer: 1,
        tint: [1.; 4],
        mask: true,
        ..Quad::default()
    };
    apply(
        &mut renderer,
        0,
        &[Delta::Quads {
            first: QuadIndex::new(0),
            items: &[quad],
        }],
    )
    .unwrap();
    renderer.draw(camera(), &target).unwrap();
    let patch = |layer| Delta::Atlas {
        layer,
        origin: [1, 0],
        size: [2, 2],
        bytes: &[255, 0, 0, 255],
    };
    assert_eq!(
        apply(&mut renderer, 1, &[patch(1), patch(2)]),
        Err(Error::Invalid("atlas rectangle"))
    );
    assert_eq!(renderer.draw(camera(), &target).unwrap().uploaded_bytes, 0);
    let empty = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(empty.color, [0; 32]);
    apply(&mut renderer, 1, &[patch(1)]).unwrap();
    let stats = renderer.draw(camera(), &target).unwrap();
    assert_eq!(stats.uploaded_bytes, 4);
    let mask = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let expected: Vec<u8> = [0, 255, 0, 0, 0, 0, 255, 0]
        .into_iter()
        .flat_map(|v| [v; 4])
        .collect();
    assert_eq!(mask.color, expected);
}

#[test]
fn particles_preserve_birth_order_and_match_widened_positions_and_selection() {
    use bytemuck::Zeroable;
    use gemdota2_render::particles::{Particle, SpriteDraw};
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = [Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let models = [Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts: &parts,
    }];
    let epoch = Epoch::new(10);
    let scene = Scene {
        epoch,
        first_sequence: 0,
        pages: &[white()],
        materials: &[unlit(0)],
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let mut body = instance(0);
    body.from.scale = 0.5;
    body.to = body.from;
    let style = Style {
        finish: Finish::Stone,
        tint: [0., 1., 0., 1.],
        outline: [1., 0., 0., 1.],
        ..Style::default()
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(id(0, 1), body, &[Bone::IDENTITY]),
            Delta::Style(id(0, 1), style),
            fog(&[255]),
        ],
    )
    .unwrap();
    let mut view = camera();
    view.sample = Sample::from_q16(23456);
    renderer.draw(view, &target).unwrap();
    let snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(&snap.color[4 * (8 * 16 + 3)..][..4], &[255, 0, 0, 255]);
    assert_eq!(&snap.color[4 * (8 * 16 + 4)..][..4], &[0, 255, 0, 255]);
    let mut rows = [Particle::zeroed(); 65];
    for (i, row) in rows.iter_mut().enumerate() {
        row.id = [i as u32, 7];
        row.parent = [123, 456];
        row.position = [i as f32 * 0.125, 0., 0.125];
        row.previous = [-(i as f32) * 0.25, 0., 0.125];
        row.alpha = 1.;
        row.alpha2 = 1.;
        row.color = [0., 0., 1.];
    }
    rows[0].radius = 0.25;
    renderer
        .set_particles(
            epoch,
            &rows,
            &[SpriteDraw {
                page: PageId::new(0),
                count: 65,
                blend: Blend::Alpha,
                orientation: SpriteOrientation::Screen,
                uv: [0., 0., 1., 1.],
                ..Default::default()
            }],
        )
        .unwrap();
    renderer.draw(view, &target).unwrap();
    let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(image.particles.len(), 65);
    for (i, (key, center)) in image.particles.iter().enumerate() {
        assert_eq!(*key, [i as u32, 7, 123, 456]);
        let x = -16384 * i as i64 + ((24576 * i as i64 * 23456) >> 16);
        assert_eq!(*center, [x as i32, 0, 8192, if i == 0 { 16384 } else { 0 }]);
    }
    assert_eq!(&image.color[4 * (8 * 16 + 8)..][..4], &[0, 0, 255, 255]);
    renderer.set_particles(epoch, &[], &[]).unwrap();
    apply(
        &mut renderer,
        1,
        &[Delta::Style(
            id(0, 1),
            Style {
                finish: Finish::Invisible,
                opacity: 0.,
                ..style
            },
        )],
    )
    .unwrap();
    renderer.draw(view, &target).unwrap();
    assert_eq!(
        pollster::block_on(renderer.snapshot(&output))
            .unwrap()
            .color,
        [0; 1024]
    );
    for (seq, finish, tint, expected) in [
        (2, Finish::Ethereal, [0., 0., 1., 1.], [0, 0, 255, 255]),
        (3, Finish::Frozen, [0., 1., 1., 1.], [0, 255, 255, 255]),
        (4, Finish::Base, [0.; 4], [255; 4]),
    ] {
        let next = Style {
            finish,
            tint,
            opacity: 1.,
            ..Style::default()
        };
        apply(
            &mut renderer,
            seq,
            &[
                Delta::Style(id(0, 1), next),
                Delta::Keyframe(id(0, 1), body),
            ],
        )
        .unwrap();
        renderer.draw(view, &target).unwrap();
        let picture = pollster::block_on(renderer.snapshot(&output)).unwrap();
        assert_eq!(
            &picture.color[4 * (8 * 16 + 4)..][..4],
            &expected,
            "{finish:?}"
        );
        assert_eq!(
            &picture.color[4 * (8 * 16 + 3)..][..4],
            &[0; 4],
            "outline cleared"
        );
    }
}

/// The number of a look has the place where what effects draw has the opacity under which it is cut
/// away, and all bodies but the first that was painted were cut away by theirs.
#[test]
fn a_painted_body_is_whole_whatever_the_number_of_its_look() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = [Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let models = [Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts: &parts,
    }];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[white()],
        materials: &[unlit(0)],
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    renderer.set_status_looks(&vec![gemdota2_draw::StatusDraw::default(); 200]);
    let spawn = Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]);
    apply(&mut renderer, 0, &[spawn, fog(&[255])]).unwrap();
    let mut picture = |sequence, change| {
        apply(&mut renderer, sequence, &[change]).unwrap();
        renderer.draw(camera(), &target).unwrap();
        let snapshot = pollster::block_on(renderer.snapshot(&output)).unwrap();
        snapshot.color
    };
    let plain = picture(1, Delta::Paint(id(0, 1), None));
    assert_eq!(&plain[4 * (8 * 16 + 8)..][..4], &[255; 4]);
    for (sequence, look) in (2..).zip([0, 1, 2, 199]) {
        let painted = picture(sequence, Delta::Paint(id(0, 1), Some(look)));
        assert_eq!(painted, plain, "look {look}");
    }
    let cut = Instance {
        cut: Some(1.5),
        ..instance(0)
    };
    let worn = picture(6, Delta::Keyframe(id(0, 1), cut));
    assert_eq!(worn, [0; 1024], "less opaque than its effect asks");
}

#[test]
fn installed_multiblend_water_and_hero_use_cooked_pages_in_one_surface_pass() {
    use a::texture::Class;
    use gemdota2_assets as a;
    use gemdota2_cooker::{Install, Plan};
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap())
        .unwrap()
        .overlay("maps/dota.vpk")
        .unwrap();
    let mut plan = Plan::new(a::Tier::Bc, 0);
    let links = [
        plan.material("materials/blends/dire_lava_tint_00.vmat", Class::World)
            .unwrap(),
        plan.material("materials/water/water_generic_000.vmat", Class::World)
            .unwrap(),
        plan.material(
            "materials/models/heroes/axe/axe_body_color.vmat",
            Class::Hero,
        )
        .unwrap(),
    ];
    let cooked = plan.cook(&install, [0; 32]).unwrap();
    let pack = a::Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = a::Assets::new(&pack, a::Epoch::new(1));
    for request in pack.requests(assets.epoch()) {
        assets
            .publish(
                pack.decode(request, &cooked.store.bundles[request.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    let mut library = material::Surfaces::new(&pack, &assets);
    let ids = links.map(|link| library.bind(link).unwrap());
    let pages = library.pages().collect::<Vec<_>>();
    let materials = library.materials().collect::<Vec<_>>();
    assert_eq!(
        materials.iter().map(|m| m.surface).collect::<Vec<_>>(),
        [Surface::MultiBlend, Surface::Water, Surface::Hero]
    );
    assert_eq!(
        materials[0].terrain.unwrap().map(|l| l.scale),
        [4., 6., 4., 6.]
    );
    assert_eq!(materials[1].water.unwrap().normal_scale, 500.);
    assert_eq!(materials[2].exponent, 20.);
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([32, 32], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = ids.map(|material| Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material,
        near: 0,
        far: None,
    });
    let model = Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts: &parts,
    };
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &pages,
        materials: &materials,
        models: &[model],
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    let mut capture = |time| {
        renderer
            .draw_at(camera(), GameTime::from_micros(time), &target)
            .unwrap();
        pollster::block_on(renderer.snapshot(&output)).unwrap()
    };
    let first = capture(123456);
    assert!(first.color.iter().any(|&b| b > 0));
    assert_eq!(first.draws.last().unwrap().visible, [[0, 1]]);
    assert!(!capture(654321).color.is_empty());
    assert!(first == capture(123456));
}

#[test]
fn painter_order_across_glyph_and_image_pages_is_atomic_at_the_draw_limit() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([4, 2], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let mask = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let image = Page {
        format: PageFormat::Rgba8UnormSrgb,
        data: &[0, 255, 0, 255],
        ..mask
    };
    let mut pages = [mask; 9];
    pages[8] = image;
    let capacity = (gemdota2_draw::MAX_OVERLAY_DRAWS + 8) as u32;
    let overlay = Overlay {
        pages: &pages,
        capacity,
    };
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(overlay),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    // Slots 1..OVERLAY_STATIC_PAGE_BASE are reserved for dynamic offscreen targets (blur/scene).
    let static_mask_page = OverlayPageId::new(gemdota2_draw::OVERLAY_STATIC_PAGE_BASE);
    let red = Quad {
        page: Some(static_mask_page),
        corners: [[0, 0], [256, 0], [256, 128], [0, 128]],
        clip: [0, 0, 256, 128],
        uv: [0., 0., 1., 1.],
        tint: [1., 0., 0., 1.],
        mask: true,
        ..Quad::default()
    };
    let right = Quad {
        page: Some(OverlayPageId::new(8)),
        mask: false,
        tint: [1.; 4],
        progress: Some(0.5),
        ..red
    };
    let last = Quad {
        clip: [192, 0, 256, 128],
        tint: [0., 0., 1., 1.],
        ..red
    };
    fn quads(items: &[Quad]) -> Delta<'_> {
        Delta::Quads {
            first: QuadIndex::new(0),
            items,
        }
    }
    apply(&mut renderer, 0, &[quads(&[red, right, last])]).unwrap();
    assert_eq!(renderer.draw(camera(), &target).unwrap().draws, 4);
    let pixels = [
        255, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255,
    ]
    .repeat(2);
    assert_eq!(
        pollster::block_on(renderer.snapshot(&output))
            .unwrap()
            .color,
        pixels
    );
    let excess: Vec<Quad> = (0..gemdota2_draw::MAX_OVERLAY_DRAWS + 4)
        .map(|i| if i % 2 == 0 { right } else { red })
        .collect();
    assert_eq!(
        apply(&mut renderer, 1, &[quads(&excess)]),
        Err(Error::DrawBudget("overlay runs"))
    );
    let idle = renderer.draw(camera(), &target).unwrap();
    assert_eq!((idle.draws, idle.uploaded_bytes), (4, 0));
    assert_eq!(
        pollster::block_on(renderer.snapshot(&output))
            .unwrap()
            .color,
        pixels
    );
    apply(&mut renderer, 1, &[quads(&excess), Delta::TruncateQuads(1)]).unwrap();
    assert_eq!(renderer.draw(camera(), &target).unwrap().draws, 2);
}

#[test]
fn transformed_and_rounded_ancestor_clips_mask_descendant_quads() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 8], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let mask = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &[mask],
            capacity: 4,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    // 45-degree diamond clip centered at (4, 4) with corners (4,1), (7,4), (4,7), (1,4) in pixels (*64).
    let diamond = ClipRegion {
        parent: 0,
        corners: [[256, 64], [448, 256], [256, 448], [64, 256]],
        axes: [true, true],
        radius: 0,
        radii: [0; 4],
    };
    let full = Quad {
        clip_node: 1,
        corners: [[0, 0], [512, 0], [512, 512], [0, 512]],
        clip: [0, 0, 512, 512],
        uv: [0., 0., 1., 1.],
        tint: [1., 0., 0., 1.],
        mask: true,
        ..Quad::default()
    };
    // Invalid clip node rejected before state change.
    assert_eq!(
        apply(
            &mut renderer,
            0,
            &[Delta::Quads {
                first: QuadIndex::new(0),
                items: &[full],
            }]
        ),
        Err(Error::Invalid("atlas layer or quad parameters"))
    );
    apply(
        &mut renderer,
        0,
        &[
            Delta::Clips(&[diamond]),
            Delta::Quads {
                first: QuadIndex::new(0),
                items: &[full],
            },
        ],
    )
    .unwrap();
    renderer.draw(camera(), &target).unwrap();
    let img = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let px = |x: usize, y: usize| &img.color[(y * 8 + x) * 4..(y * 8 + x + 1) * 4];
    // Corner pixel (0,0) and (7,7) are outside the rotated diamond; center (4,4) is inside.
    assert_eq!(px(0, 0), [0, 0, 0, 0]);
    assert_eq!(px(7, 7), [0, 0, 0, 0]);
    assert_eq!(px(4, 4), [255, 0, 0, 255]);
    assert_eq!(px(3, 4), [255, 0, 0, 255]);
    // Rounded ancestor clip (8x8 circle with radius 4px = 256 Q26.6) masks corners (0,0) while keeping (4,4).
    let circle = ClipRegion {
        parent: 0,
        corners: [[0, 0], [512, 0], [512, 512], [0, 512]],
        axes: [true, true],
        radius: 256,
        radii: [256; 4],
    };
    apply(&mut renderer, 1, &[Delta::Clips(&[circle])]).unwrap();
    renderer.draw(camera(), &target).unwrap();
    let img2 = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let px2 = |x: usize, y: usize| &img2.color[(y * 8 + x) * 4..(y * 8 + x + 1) * 4];
    assert_eq!(px2(0, 0), [0, 0, 0, 0]);
    assert_eq!(px2(7, 0), [0, 0, 0, 0]);
    assert_eq!(px2(4, 4), [255, 0, 0, 255]);
}

#[test]
fn overlay_gradients_hollow_border_radial_clip_and_luminance_mask_render_accurately() {
    use gemdota2_render::{Gradient, GradientStop, OpacityMask, RadialClip};

    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 8], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let atlas = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    // 2x1 luminance-only opacity mask (left black RGB=0 A=255, right white RGB=255 A=255).
    let mask_tex = Page {
        size: [2, 1],
        display: [2, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[0, 0, 0, 255, 255, 255, 255, 255],
    };
    // Slots 1..OVERLAY_STATIC_PAGE_BASE are reserved for dynamic offscreen targets (blur/scene).
    let mask_page = OverlayPageId::new(gemdota2_draw::OVERLAY_STATIC_PAGE_BASE);
    let mut overlay_pages = vec![atlas; gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize];
    overlay_pages.push(mask_tex);
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &overlay_pages,
            capacity: 4,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let mut stops = [GradientStop::default(); 8];
    stops[0] = GradientStop {
        offset: 0.0,
        srgb: [0.0, 1.0, 0.0, 1.0],
    };
    stops[1] = GradientStop {
        offset: 1.0,
        srgb: [0.0, 0.0, 1.0, 1.0],
    };
    let linear_grad = Gradient {
        radial: false,
        points: [0.0, 0.0, 1.0, 0.0],
        radii: [0.0, 0.0],
        stop_count: 2,
        stops,
    };

    // 1. Horizontal green -> blue analytical linear gradient across 8x8.
    let grad_quad = Quad {
        gradient: Some(0),
        corners: [[0, 0], [512, 0], [512, 512], [0, 512]],
        clip: [0, 0, 512, 512],
        uv: [0., 0., 1., 1.],
        tint: [1.; 4],
        ..Quad::default()
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Gradients(&[linear_grad]),
            Delta::Quads {
                first: QuadIndex::new(0),
                items: &[grad_quad],
            },
        ],
    )
    .unwrap();
    renderer.draw(camera(), &target).unwrap();
    let img = pollster::block_on(renderer.snapshot(&output)).unwrap();
    fn px(buf: &[u8], x: usize, y: usize) -> &[u8] {
        &buf[(y * 8 + x) * 4..(y * 8 + x + 1) * 4]
    }
    let left = px(&img.color, 0, 4);
    let right = px(&img.color, 7, 4);
    // Half a pixel in, the other colour is a sixteenth of the light.
    assert_eq!(left, [0, 248, 71, 255], "left should be green");
    assert_eq!(right, [0, 71, 248, 255], "right should be blue");

    // 2. Hollow border + radial clip (top-right quadrant 0..pi/2) + luminance mask (right half only).
    let border_quad = Quad {
        corners: [[0, 0], [512, 0], [512, 512], [0, 512]],
        clip: [0, 0, 512, 512],
        uv: [0., 0., 1., 1.],
        tint: [1., 0., 0., 1.],
        mask: true,
        border: [128; 4], // 2px border on all sides -> center (4,4) hollow!
        radial_clip: Some(RadialClip {
            center: [0.5, 0.5],
            start: 0.0,
            sweep: std::f32::consts::FRAC_PI_2,
        }),
        opacity_mask: Some(OpacityMask {
            page: mask_page,
            layer: 0,
            ycocg: false,
            uv: [0., 0., 1., 1.],
            strength: 1.0,
            modulate_rgba: false,
        }),
        ..Quad::default()
    };
    apply(
        &mut renderer,
        1,
        &[Delta::Quads {
            first: QuadIndex::new(0),
            items: &[border_quad],
        }],
    )
    .unwrap();
    renderer.draw(camera(), &target).unwrap();
    let img2 = pollster::block_on(renderer.snapshot(&output)).unwrap();
    // Top-right border pixel (7, 0) is inside border, inside 0..90deg quadrant, and in white half of mask.
    assert_eq!(px(&img2.color, 7, 0), [255, 0, 0, 255]);
    // Center (4, 4) is carved out by hollow border.
    assert_eq!(px(&img2.color, 4, 4), [0, 0, 0, 0]);
    // Top-left (0, 0) is excluded by both radial clip and black half of luminance mask.
    assert_eq!(px(&img2.color, 0, 0), [0, 0, 0, 0]);
    // Bottom-right (7, 7) is outside 0..90deg radial clip.
    assert_eq!(px(&img2.color, 7, 7), [0, 0, 0, 0]);
}

/// Colours of pictures, masks and gradients as build 7029 makes them. Seven backdrops of the hero page
/// and the greyed cards of the hero grid give the same rules, within one part in 255 of what is shown.
#[test]
fn pictures_masks_and_gradients_have_the_colours_of_the_game() {
    use gemdota2_render::{Gradient, GradientStop, OpacityMask};

    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([1, 1], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let page = |data| Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data,
    };
    let glyphs = Page {
        format: PageFormat::R8Unorm,
        ..page(&[255])
    };
    let base = gemdota2_draw::OVERLAY_STATIC_PAGE_BASE;
    let [picture, half] = [0, 1].map(|index| OverlayPageId::new(base + index));
    let mut pages = vec![glyphs; base as usize];
    pages.extend([page(&[200, 50, 100, 255]), page(&[128, 128, 128, 255])]);
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &pages,
            capacity: 1,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let shown = Quad {
        corners: [[0, 0], [64, 0], [64, 64], [0, 64]],
        clip: [0, 0, 64, 64],
        uv: [0., 0., 1., 1.],
        tint: [1.; 4],
        ..Quad::default()
    };
    let mask = OpacityMask {
        page: half,
        layer: 0,
        ycocg: false,
        uv: [0., 0., 1., 1.],
        strength: 1.0,
        modulate_rgba: false,
    };
    let mut stops = [GradientStop::default(); 8];
    for (stop, level) in stops.iter_mut().zip([0.0, 1.0, 1.0]) {
        *stop = GradientStop {
            offset: level,
            srgb: [level, level, level, 1.0],
        };
    }
    let black_to_white = Gradient {
        radial: false,
        points: [0.0, 0.0, 1.0, 0.0],
        radii: [0.0; 2],
        stop_count: 2,
        stops,
    };
    let with_a_third_colour = Gradient {
        stop_count: 3,
        ..black_to_white
    };
    let of_picture = |filters, tint| Quad {
        page: Some(picture),
        filters,
        tint,
        ..shown
    };
    let cases = [
        (
            "grey is as bright as the brightest channel",
            of_picture([1., 0., 1.], [1.; 4]),
            [200; 3],
        ),
        (
            "more saturation leaves the brightest channel",
            of_picture([1., 1.2, 1.], [1.; 4]),
            [200, 0, 54],
        ),
        (
            "a wash colours what has been turned grey",
            of_picture([1., 0., 1.], [0.0, 1.0, 0.0, 1.0]),
            [0, 200, 0],
        ),
        (
            "a mask of half its number lets half of the light through",
            Quad {
                mask: true,
                opacity_mask: Some(mask),
                ..shown
            },
            [188; 3],
        ),
        (
            "half way between black and white is half of the light",
            Quad {
                gradient: Some(0),
                ..shown
            },
            [188; 3],
        ),
        (
            "with a third colour half way is half of the number",
            Quad {
                gradient: Some(1),
                ..shown
            },
            [128; 3],
        ),
    ];
    for (sequence, (what, quad, wanted)) in (0..).zip(cases) {
        let deltas = [
            Delta::Gradients(&[black_to_white, with_a_third_colour]),
            Delta::Quads {
                first: QuadIndex::new(0),
                items: &[quad],
            },
        ];
        apply(&mut renderer, sequence, &deltas).unwrap();
        renderer.draw(camera(), &target).unwrap();
        let picture = pollster::block_on(renderer.snapshot(&output)).unwrap();
        let [r, g, b, _] = picture.color[..4] else {
            unreachable!("a pixel has four channels")
        };
        let near = [r, g, b]
            .iter()
            .zip(wanted)
            .all(|(&a, b): (&u8, u8)| a.abs_diff(b) <= 1);
        assert!(near, "{what}: {:?} is not {wanted:?}", [r, g, b]);
    }
}

/// An RGBA-modulating opacity mask scales both the quad's linear colour and its alpha cover,
/// letting the backdrop behind the quad show through proportionally to `1 - mask.a`.
#[test]
fn rgba_mask_scales_colour_and_lets_background_show_through() {
    use gemdota2_render::OpacityMask;

    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([1, 1], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let page = |data| Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data,
    };
    let glyphs = Page {
        format: PageFormat::R8Unorm,
        ..page(&[255])
    };
    let base = gemdota2_draw::OVERLAY_STATIC_PAGE_BASE;
    let mask_page = OverlayPageId::new(base);
    let mut pages = vec![glyphs; base as usize];
    pages.push(page(&[138, 138, 138, 214]));
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &pages,
            capacity: 2,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let unit_quad = Quad {
        corners: [[0, 0], [64, 0], [64, 64], [0, 64]],
        clip: [0, 0, 64, 64],
        uv: [0., 0., 1., 1.],
        mask: true,
        ..Quad::default()
    };
    let srgb_to_lin = |c: u8| gemdota2_draw::overlay::srgb_to_linear(f32::from(c) / 255.0);
    let bg_srgb = [68u8, 74, 78];
    let fg_srgb = [32u8, 32, 36];
    let bg_lin = bg_srgb.map(srgb_to_lin);
    let fg_lin = fg_srgb.map(srgb_to_lin);
    let m_rgb = srgb_to_lin(138);
    let m_a = 214.0 / 255.0;

    let mask = OpacityMask {
        page: mask_page,
        layer: 0,
        ycocg: false,
        uv: [0., 0., 1., 1.],
        strength: 1.0,
        modulate_rgba: true,
    };
    let bg_quad = Quad {
        tint: [bg_lin[0], bg_lin[1], bg_lin[2], 1.0],
        ..unit_quad
    };
    let fg_quad = Quad {
        tint: [fg_lin[0], fg_lin[1], fg_lin[2], 1.0],
        opacity_mask: Some(mask),
        ..unit_quad
    };
    let void_quad = Quad {
        tint: [0.0, 0.0, 0.0, 1.0],
        opacity_mask: Some(mask),
        ..unit_quad
    };

    for (seq, (label, top_lin, top_quad)) in [
        ("lit slate over panel", fg_lin, fg_quad),
        ("black void over panel", [0.0; 3], void_quad),
    ]
    .into_iter()
    .enumerate()
    {
        apply(
            &mut renderer,
            seq as u64,
            &[Delta::Quads {
                first: QuadIndex::new(0),
                items: &[bg_quad, top_quad],
            }],
        )
        .unwrap();
        renderer.draw(camera(), &target).unwrap();
        let picture = pollster::block_on(renderer.snapshot(&output)).unwrap();
        let got = [picture.color[0], picture.color[1], picture.color[2]];
        let want = [0, 1, 2].map(|ch| {
            let lin = top_lin[ch] * m_rgb * m_a + bg_lin[ch] * (1.0 - m_a);
            (shown_as(lin) + 0.5) as u8
        });
        assert!(
            got.iter().zip(want).all(|(&a, b)| a.abs_diff(b) <= 1),
            "{label}: got {got:?}, expected {want:?}"
        );
    }
}

/// The number a display holds for so much light.
fn shown_as(light: f32) -> f32 {
    let number = if light <= 0.003_130_8 {
        12.92 * light
    } else {
        1.055 * libm::powf(light, 1.0 / 2.4) - 0.055
    };
    255.0 * number
}

const FAINT_WIDTH: usize = 512;
const FAINT_COVER: f32 = 0.05;

/// The levels of a row of pixels from nothing to a twentieth of white, drawn at once or out of focus.
fn faint_levels(is_blurred: bool) -> Vec<u8> {
    use gemdota2_draw::{BlurPass, BlurRegion};
    use gemdota2_render::{Gradient, GradientStop, OffscreenPlan};

    const HEIGHT: usize = 8;
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([FAINT_WIDTH as u32, HEIGHT as u32], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let blank = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let pages = vec![blank; gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &pages,
            capacity: 1,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let mut stops = [GradientStop::default(); 8];
    for (stop, cover) in stops.iter_mut().zip([0.0, 1.0]) {
        *stop = GradientStop {
            offset: cover,
            srgb: [1.0, 1.0, 1.0, cover],
        };
    }
    let nothing_to_white = Gradient {
        radial: false,
        points: [0.0, 0.0, 1.0, 0.0],
        radii: [0.0; 2],
        stop_count: 2,
        stops,
    };
    let [right, bottom] = [FAINT_WIDTH, HEIGHT].map(|side| side as i32 * 64);
    let faint = Quad {
        corners: [[0, 0], [right, 0], [right, bottom], [0, bottom]],
        clip: [0, 0, right, bottom],
        tint: [1.0, 1.0, 1.0, FAINT_COVER],
        gradient: Some(0),
        ..Quad::default()
    };
    let atlas_size = gemdota2_draw::BLUR_ATLAS_SIZE;
    let shown = if is_blurred {
        let rect = [0, 0, FAINT_WIDTH as u32, HEIGHT as u32];
        renderer.set_offscreen(OffscreenPlan {
            blur: Some(BlurPass {
                target_page: OverlayPageId::BLUR,
                atlas_size,
                quads: vec![faint],
                clips: Vec::new(),
                gradients: vec![nothing_to_white],
                regions: vec![BlurRegion {
                    atlas_rect: rect,
                    sigma_texels: 2.0,
                    quad_range: [0, 1],
                }],
            }),
            ..OffscreenPlan::default()
        });
        Quad {
            page: Some(OverlayPageId::BLUR),
            uv: [
                0.0,
                0.0,
                FAINT_WIDTH as f32 / atlas_size[0] as f32,
                HEIGHT as f32 / atlas_size[1] as f32,
            ],
            tint: [1.0; 4],
            gradient: None,
            ..faint
        }
    } else {
        faint
    };
    let deltas = [
        Delta::Gradients(&[nothing_to_white]),
        Delta::Quads {
            first: QuadIndex::new(0),
            items: &[shown],
        },
    ];
    apply(&mut renderer, 0, &deltas).unwrap();
    renderer.draw(camera(), &target).unwrap();
    let picture = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let row = &picture.color.as_chunks::<4>().0[HEIGHT / 2 * FAINT_WIDTH..][..FAINT_WIDTH];
    row.iter().map(|pixel| pixel[0]).collect()
}

/// The pixels, but for those of the edges, that are more than one level from where they belong.
fn missed_levels(levels: &[u8]) -> Vec<(usize, u8, f32)> {
    const EDGE: usize = 8;
    let wanted = |x: usize| shown_as(FAINT_COVER * (x as f32 + 0.5) / FAINT_WIDTH as f32);
    let inner = levels.iter().enumerate().skip(EDGE);
    inner
        .take(FAINT_WIDTH - 2 * EDGE)
        .map(|(x, level)| (x, *level, wanted(x)))
        .filter(|(_, level, wanted)| (f32::from(*level) - wanted).abs() > 1.0)
        .collect()
}

/// What is hardly there adds but a few parts of 255 of the light. A display has more dark levels than
/// that, and all of them must be there.
#[test]
fn a_faint_gradient_has_every_level_between_its_ends() {
    assert_eq!(missed_levels(&faint_levels(false)), []);
}

/// A panel out of focus is drawn aside first. Kept there with too few levels, it has contours.
#[test]
fn a_faint_gradient_out_of_focus_has_no_contours() {
    assert_eq!(missed_levels(&faint_levels(true)), []);
}

#[test]
fn outer_shadow_surrounds_the_panel_box_without_a_gap_and_never_paints_under_it() {
    use gemdota2_render::OverlayShadow;

    const SIZE: usize = 16;
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([SIZE as u32; 2], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let atlas = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &[atlas],
            capacity: 4,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();

    // Panel box in device pixels, and the CSS shadow `0px 3px 2px <spread>px` around it.
    let panel = [4, 3, 12, 9];
    let blur = 2;
    let mut render = |sequence: u64, spread: i32, radius: i32, shadow_mode: OverlayShadow| {
        let grow = spread + blur;
        let quad = [
            panel[0] - grow,
            panel[1] + 3 - grow,
            panel[2] + grow,
            panel[3] + 3 + grow,
        ];
        let [left, top, right, bottom] = quad.map(|v| v * 64);
        let shadow = Quad {
            corners: [[left, top], [right, top], [right, bottom], [left, bottom]],
            clip: [0, 0, SIZE as i32 * 64, SIZE as i32 * 64],
            tint: [1., 0., 0., 1.],
            mask: true,
            radii: [radius * 64; 4],
            border: [
                panel[1] - quad[1],
                quad[2] - panel[2],
                quad[3] - panel[3],
                panel[0] - quad[0],
            ]
            .map(|v| v * 64),
            shadow_blur: blur * 64,
            shadow_mode,
            ..Quad::default()
        };
        apply(
            &mut renderer,
            sequence,
            &[Delta::Quads {
                first: QuadIndex::new(0),
                items: &[shadow],
            }],
        )
        .unwrap();
        renderer.draw(camera(), &target).unwrap();
        let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
        move |x: i32, y: i32| image.color[(y as usize * SIZE + x as usize) * 4 + 3]
    };
    let inside = |x, y| (panel[0]..panel[2]).contains(&x) && (panel[1]..panel[3]).contains(&y);

    // The row that touches the panel's bottom edge carries the shadow at full strength.
    let square = render(0, 0, 0, OverlayShadow::OuterHollow);
    for x in panel[0]..panel[2] {
        assert_eq!(
            square(x, panel[3]),
            255,
            "unshadowed gap below the panel at x={x}"
        );
    }
    for y in 0..SIZE as i32 {
        for x in 0..SIZE as i32 {
            assert!(
                !inside(x, y) || square(x, y) == 0,
                "painted under the panel at {x},{y}"
            );
        }
    }

    // A positive spread widens the shadow on every side, still up to the panel's own edge.
    let spread = render(1, 1, 0, OverlayShadow::OuterHollow);
    assert_eq!(spread(panel[2], panel[3] - 1), 255, "gap beside the panel");
    assert_eq!(spread(panel[2] - 1, panel[3] - 1), 0);

    // A negative spread shrinks the shadow, not the box it is cut by, and keeps the panel's corners.
    let tight = render(2, -1, 2, OverlayShadow::OuterHollow);
    assert_eq!(
        tight(7, panel[3]),
        255,
        "gap below the panel with a negative spread"
    );
    assert_eq!(tight(7, panel[3] - 1), 0);

    // Outside a rounded corner the shadow shows; just inside the same corner it does not.
    let rounded = render(3, 0, 3, OverlayShadow::OuterHollow);
    assert!(
        rounded(panel[0], panel[3] - 1) > 0,
        "gap outside the rounded corner"
    );
    assert_eq!(rounded(panel[0] + 1, panel[3] - 2), 0);

    // `fill` shadows are drawn behind the entire box.
    let filled = render(4, 0, 0, OverlayShadow::OuterFill);
    assert_eq!(filled(7, panel[3] - 1), 255);
}

/// How dark an inner shadow with `inset 1px 2px 4px 2px` makes each pixel of a square panel of 40, on a
/// display with `scale` pixels for each of them.
fn inner_shadow(scale: i32) -> Vec<u8> {
    use gemdota2_render::OverlayShadow;

    let size = 40 * scale;
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([size as u32; 2], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let atlas = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &[atlas],
            capacity: 1,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let end = size * 64;
    let shadow = Quad {
        corners: [[0, 0], [end, 0], [end, end], [0, end]],
        clip: [0, 0, end, end],
        tint: [1., 0., 0., 1.],
        mask: true,
        border: [4, 1, 0, 3].map(|inset| inset * scale * 64),
        shadow_blur: 4 * scale * 64,
        shadow_mode: OverlayShadow::Inset,
        ..Quad::default()
    };
    let quads = Delta::Quads {
        first: QuadIndex::new(0),
        items: &[shadow],
    };
    apply(&mut renderer, 0, &[quads]).unwrap();
    renderer.draw(camera(), &target).unwrap();
    let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
    image
        .color
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| pixel[3])
        .collect()
}

#[test]
fn an_inner_shadow_is_as_round_in_4k_as_in_1080p() {
    let [usual, dense] = [1, 2].map(inner_shadow);
    let at = |x: usize, y: usize| usual[y * 40 + x];
    // Four pixels are whole at the top, and light is back four further down, over the square of the way.
    let down = [2, 3, 4, 5, 6, 7, 8].map(|y| at(20, y));
    assert_eq!(down, [255, 255, 251, 219, 155, 60, 0]);
    // In the corner it goes around a circle of 6, one and a half times the blur.
    assert!(at(4, 5) > at(9, 5), "{} {}", at(4, 5), at(9, 5));
    for (x, y) in (0..40).flat_map(|y| (0..40).map(move |x| (x, y))) {
        let four = [(0, 0), (1, 0), (0, 1), (1, 1)]
            .map(|(right, down)| u32::from(dense[(2 * y + down) * 80 + 2 * x + right]));
        let mean = four.iter().sum::<u32>() / 4;
        let off = mean.abs_diff(u32::from(at(x, y)));
        // A corner that does not grow with the display is off by 34.
        assert!(off <= 9, "{off} at {x}, {y}: {four:?} and {}", at(x, y));
    }
}

/// Shows a panel of 16 by 16 with a border on some of its sides, `[top, right, bottom, left]`, and
/// nothing within. It starts so many 64ths of a pixel after the eighth.
fn show_bordered(renderer: &mut Renderer, sequence: u64, offset: i32, border: [i32; 4]) {
    let [near, far] = [8, 24].map(|pixel| pixel * 64 + offset);
    let quad = Quad {
        corners: [[near, near], [far, near], [far, far], [near, far]],
        clip: [0, 0, 32 * 64, 32 * 64],
        tint: [1.; 4],
        mask: true,
        border,
        ..Quad::default()
    };
    let quads = Delta::Quads {
        first: QuadIndex::new(0),
        items: &[quad],
    };
    apply(renderer, sequence, &[quads]).unwrap();
}

/// What a display draws a border with that has so many 64ths of a pixel there.
fn drawn_border(height: i32, width: i32, wanted: i32) -> i32 {
    let display = Viewport::new(height * 16 / 9, height).unwrap();
    let width = LayoutUnit::from_raw(width);
    assert_eq!(display.scale(width).raw(), wanted);
    display.stroke(width).raw()
}

/// One pixel of a style sheet at 1080p and at 1440p, the pixel and a half of the golden button of the shop,
/// and the two pixels of the lists of the menu in windows of 900 and of 1000 lines.
fn drawn_borders() -> [i32; 5] {
    [
        drawn_border(1080, 64, 64),
        drawn_border(1440, 64, 85),
        drawn_border(1080, 96, 96),
        drawn_border(900, 128, 107),
        drawn_border(1000, 128, 119),
    ]
}

/// The coverage, from 0 to 255, of every pixel of 32 by 32 that a panel shows with nothing within its border.
/// It starts at the third pixel.
fn show_round_border(size: [i32; 2], radius: i32, border: [i32; 4]) -> Vec<u8> {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([32; 2], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let atlas = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &[atlas],
            capacity: 1,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let [near, right, bottom] = [2, 2 + size[0], 2 + size[1]].map(|pixel| pixel * 64);
    let quad = Quad {
        corners: [[near, near], [right, near], [right, bottom], [near, bottom]],
        clip: [0, 0, 32 * 64, 32 * 64],
        tint: [1.; 4],
        mask: true,
        radii: [radius * 64; 4],
        border,
        ..Quad::default()
    };
    let quads = Delta::Quads {
        first: QuadIndex::new(0),
        items: &[quad],
    };
    apply(&mut renderer, 0, &[quads]).unwrap();
    renderer.draw(camera(), &target).unwrap();
    let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let pixels = image.color.as_chunks::<4>().0.iter();
    pixels.map(|pixel| pixel[3]).collect()
}

/// How much of a pixel the rings around the buttons of the courier cover in build 7029 at 1080p, which have
/// 28 pixels across and a border of one and a half: `(right, down, percent)`, counted from the middle. The
/// other seven eighths are the same mirrored, and the ones that are left out are clear.
const GAME_RING: [(usize, usize, i32); 25] = [
    (0, 13, 100),
    (1, 13, 100),
    (2, 13, 100),
    (3, 13, 66),
    (4, 13, 23),
    (0, 12, 9),
    (1, 12, 23),
    (2, 12, 44),
    (3, 12, 73),
    (4, 12, 99),
    (5, 12, 99),
    (6, 12, 30),
    (4, 11, 15),
    (5, 11, 59),
    (6, 11, 100),
    (7, 11, 78),
    (8, 11, 8),
    (6, 10, 23),
    (7, 10, 80),
    (8, 10, 100),
    (9, 10, 18),
    (7, 9, 2),
    (8, 9, 66),
    (9, 9, 100),
    (8, 8, 0),
];

/// Where a ring runs straight it is hardly wider than one pixel, and it is wider between.
#[test]
fn a_ring_of_a_pixel_and_a_half_covers_what_it_does_in_the_game() {
    let shown = show_round_border([28; 2], 14, [drawn_border(1080, 96, 96); 4]);
    for (x, y) in (0..14).flat_map(|y| (0..14).map(move |x| (x, y))) {
        let is_it = |&&(right, down, _): &&(usize, usize, i32)| {
            [(right, down), (down, right)].contains(&(x, y))
        };
        let game = GAME_RING.iter().find(is_it).map_or(0, |ring| ring.2);
        let around = [
            (16 + x, 16 + y),
            (15 - x, 16 + y),
            (16 + x, 15 - y),
            (15 - x, 15 - y),
        ];
        for (column, row) in around {
            let ours = i32::from(shown[row * 32 + column]) * 100 / 255;
            assert!(
                ours.abs_diff(game) <= 8,
                "{ours}% and not {game}% at {x}, {y} from the middle, in the pixel {column}, {row}"
            );
        }
    }
}

/// The part of a pixel is in the corners alone.
#[test]
fn a_box_with_round_corners_has_whole_pixels_on_its_straight_sides() {
    for border in drawn_borders() {
        let shown = show_round_border([28, 24], 6, [border; 4]);
        // Across the left side and the right one, and down through the one at the top and at the bottom.
        let across = |row: usize| (0..32).map(move |column| (column, row));
        let down = |column: usize| (0..32).map(move |row| (column, row));
        let lit = |line: &mut dyn Iterator<Item = (usize, usize)>| {
            let line = line.map(|(column, row)| shown[row * 32 + column]);
            let lit = line.enumerate().filter(|(_, light)| *light != 0);
            lit.collect::<Vec<_>>()
        };
        for row in 8..20 {
            let sides = lit(&mut across(row));
            assert_eq!(sides, [(2, 255), (29, 255)], "{border}/64 in row {row}");
        }
        for column in 8..24 {
            let sides = lit(&mut down(column));
            assert_eq!(
                sides,
                [(2, 255), (25, 255)],
                "{border}/64 in column {column}"
            );
        }
    }
}

/// A line over a round panel goes into the corners beside it, and there is none in the others.
#[test]
fn a_corner_between_two_sides_without_a_border_is_empty() {
    for border in drawn_borders() {
        let shown = show_round_border([28; 2], 8, [border, 0, 0, 0]);
        let [above, below] = [0..16, 16..32].map(|rows| {
            let part = shown[rows.start * 32..rows.end * 32].iter();
            part.filter(|&&light| light != 0).count()
        });
        assert!(above >= 12, "{above} pixels of a line of {border}/64");
        assert_eq!(below, 0, "pixels in the lower half with {border}/64 above");
    }
}

/// A border of whole pixels is cut as the panel under it is, so that nothing of that looks out.
#[test]
fn a_ring_of_whole_pixels_has_hard_edges() {
    for width in [1, 2, 3] {
        let shown = show_round_border([28; 2], 14, [width * 64; 4]);
        assert!(shown.iter().all(|light| [0, 255].contains(light)));
        let through_the_middle = shown[16 * 32..][..16].iter().filter(|&&light| light != 0);
        assert!(through_the_middle.count() >= width as usize);
    }
}

/// In a window the edge of a panel can fall right on the middle of a pixel. A side without a border has
/// none there either, and one with a border is no wider and no thinner for it. The game draws a pixel and a
/// part of one as one on every side.
#[test]
fn a_border_is_on_its_own_sides_and_a_pixel_wide_wherever_the_panel_starts() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([32; 2], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let atlas = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &[atlas],
            capacity: 1,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let mut sequence = 0;
    let offsets = [0, 1, 16, 31, 32, 33, 48, 63];
    for (width, offset) in drawn_borders()
        .into_iter()
        .flat_map(|w| offsets.map(|at| (w, at)))
    {
        // The first pixel whose middle is in the panel, and the first one behind it.
        let [first, end] = if offset <= 32 { [8, 24] } else { [9, 25] };
        for side in 0..4 {
            let border = std::array::from_fn(|n| if n == side { width } else { 0 });
            show_bordered(&mut renderer, sequence, offset, border);
            sequence += 1;
            renderer.draw(camera(), &target).unwrap();
            let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
            let is_painted = |x: usize, y: usize| image.color[(y * 32 + x) * 4 + 3] != 0;
            for (x, y) in (0..32).flat_map(|y| (0..32).map(move |x| (x, y))) {
                let within = |at: usize| (first..end).contains(&at);
                let on_side = [y == first, x + 1 == end, y + 1 == end, x == first][side];
                assert_eq!(
                    is_painted(x, y),
                    within(x) && within(y) && on_side,
                    "{x}, {y} of a panel that starts at 8 + {offset}/64 with side {side} of {width}/64"
                );
            }
        }
    }
}

#[test]
fn particle_pipelines_compiled_once() {
    use bytemuck::Zeroable;
    use gemdota2_render::particles::{Particle, SpriteDraw};

    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let atlas = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let epoch = Epoch::new(10);
    let scene = Scene {
        epoch,
        first_sequence: 0,
        pages: &[white()],
        materials: &[],
        models: &[],
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &[atlas],
            capacity: 4,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    // Particle pipelines compile lazily on first particle draw (or `precompile_step`), not at
    // cold Renderer::new boot, then stay compiled at 3 across blend switches and resize.
    assert_eq!(renderer.particle_pipeline_compiles(), 0);
    assert_eq!(renderer.world_page_count(), 1);
    assert_eq!(renderer.overlay_page_count(), 1);
    apply(&mut renderer, 0, &[fog(&[255])]).unwrap();

    let make_rows = |n: usize| -> Vec<Particle> {
        (0..n)
            .map(|i| {
                let mut p = Particle::zeroed();
                p.id = [i as u32, 1];
                p.position = [0.0, 0.0, 0.125];
                p.previous = [0.0, 0.0, 0.125];
                p.radius = 0.5;
                p.alpha = 1.0;
                p.alpha2 = 1.0;
                p.color = [1.0, 0.5, 0.0];
                p
            })
            .collect()
    };

    for (count, blend) in [
        (1, Blend::Alpha),
        (4, Blend::Additive),
        (8, Blend::Alpha),
        (4, Blend::Alpha),
        (0, Blend::Alpha),
        (12, Blend::Additive),
    ] {
        let rows = make_rows(count);
        let draws = if count > 0 {
            vec![SpriteDraw {
                page: PageId::new(0),
                count: count as u32,
                blend,
                orientation: SpriteOrientation::Screen,
                uv: [0.0, 0.0, 1.0, 1.0],
                ..Default::default()
            }]
        } else {
            Vec::new()
        };
        renderer.set_particles(epoch, &rows, &draws).unwrap();
        renderer.draw(camera(), &target).unwrap();
        assert_eq!(renderer.particle_pipeline_compiles(), 4);
    }
    let before_resize = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert!(
        before_resize.color.iter().any(|&b| b > 0),
        "particle draw should produce visible pixels before resize"
    );

    // Non-destructive resize preserves compiled particle pipelines, world/overlay pages, and renders cleanly.
    renderer.resize([32, 32]).unwrap();
    assert_eq!(renderer.size(), [32, 32]);
    assert_eq!(renderer.particle_pipeline_compiles(), 4);
    assert_eq!(renderer.world_page_count(), 1);
    assert_eq!(renderer.overlay_page_count(), 1);
    let resized_cfg = gpu::config([32, 32], Batching::Direct);
    let resized_output = gpu::output(&device, resized_cfg);
    let resized_target = resized_output.create_view(&Default::default());
    let rows = make_rows(6);
    renderer
        .set_particles(
            epoch,
            &rows,
            &[SpriteDraw {
                page: PageId::new(0),
                count: 6,
                blend: Blend::Alpha,
                orientation: SpriteOrientation::Screen,
                uv: [0.0, 0.0, 1.0, 1.0],
                ..Default::default()
            }],
        )
        .unwrap();
    renderer.draw(camera(), &resized_target).unwrap();
    assert_eq!(renderer.particle_pipeline_compiles(), 4);
    let after_resize = pollster::block_on(renderer.snapshot(&resized_output)).unwrap();
    assert_eq!(after_resize.color.len(), 32 * 32 * 4);
    assert!(
        after_resize.color.iter().any(|&b| b > 0),
        "particle draw should produce visible pixels after targets-only resize"
    );
}

#[test]
fn filmic_tonemap_applies_in_main_composite_and_portrait_hdr_blit() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 8], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = [Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let models = [Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts: &parts,
    }];
    let glyph = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let overlay_pages = vec![glyph; gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[white()],
        materials: &[unlit(0)],
        models: &models,
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &overlay_pages,
            capacity: 2,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let linear_to_srgb8 = |v: f32| -> u8 {
        let enc = if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * libm::powf(v, 1.0 / 2.4) - 0.055
        };
        (enc.clamp(0.0, 1.0) * 255.0).round() as u8
    };

    // Unlit white quad tinted to linear 0.10 (shadow deepening) and 0.50 (midtone lift).
    let mut seq = 0_u64;
    for (gen_idx, tint_lin) in [(1_u32, 0.10_f32), (2_u32, 0.50_f32)] {
        let actor = Instance {
            tint: [tint_lin, tint_lin, tint_lin, 1.0],
            ..instance(0)
        };
        apply(
            &mut renderer,
            seq,
            &[
                Delta::Spawn(id(0, gen_idx), actor, &[Bone::IDENTITY]),
                fog(&[255]),
            ],
        )
        .unwrap();
        seq += 1;
        renderer.draw(camera(), &target).unwrap();
        let snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
        let expected_filmic = linear_to_srgb8(material::dota_filmic(tint_lin));
        let expected_linear = linear_to_srgb8(tint_lin);
        let px = snap.color[0];
        assert!(
            px.abs_diff(expected_filmic) <= 1,
            "main composite at linear {tint_lin}: got {px}, expected filmic {expected_filmic} (unmapped {expected_linear})"
        );
        assert_ne!(
            px, expected_linear,
            "main composite at linear {tint_lin} must apply filmic curve rather than linear passthrough"
        );

        // Verify portrait HDR->sRGB blit (`blur.wgsl` mode 0) applies the same filmic curve.
        let mut plan = OffscreenPlan::default();
        plan.scene_panels.push(OffscreenScenePanel {
            atlas_rect: [0, 0, 8, 8],
            view: camera(),
            instances: vec![id(0, gen_idx)],
            static_slot_ranges: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
            smooth_edges: true,
            effect: OffscreenParticleBatch::default(),
        });
        renderer.set_offscreen(plan);
        let portrait_quad = Quad {
            page: Some(OverlayPageId::SCENE_PORTRAIT),
            corners: [[0, 0], [512, 0], [512, 512], [0, 512]],
            clip: [0, 0, 512, 512],
            uv: [
                0.0,
                0.0,
                8.0 / gemdota2_draw::SCENE_PANEL_ATLAS_SIZE[0] as f32,
                8.0 / gemdota2_draw::SCENE_PANEL_ATLAS_SIZE[1] as f32,
            ],
            tint: [1.0; 4],
            ..Quad::default()
        };
        apply(
            &mut renderer,
            seq,
            &[Delta::Quads {
                first: QuadIndex::new(0),
                items: &[portrait_quad],
            }],
        )
        .unwrap();
        seq += 1;
        renderer.draw(camera(), &target).unwrap();
        let p_snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
        let p_px = p_snap.color[(4 * 8 + 4) * 4];
        assert!(
            p_px.abs_diff(expected_filmic) <= 1,
            "portrait blit at linear {tint_lin}: got {p_px}, expected filmic {expected_filmic}"
        );
        renderer.set_offscreen(OffscreenPlan::default());
        apply(
            &mut renderer,
            seq,
            &[Delta::TruncateQuads(0), Delta::Despawn(id(0, gen_idx))],
        )
        .unwrap();
        seq += 1;
    }
}

#[test]
fn additive_blend_attenuates_toward_black_under_distance_fog_and_fow() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([4, 4], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let black_page = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[0, 0, 0, 255],
    };
    let materials = [
        Material {
            blend: Blend::Additive,
            ..Material::unlit(Image {
                page: PageId::new(0),
                layer: 0,
            })
        },
        Material {
            blend: Blend::Additive,
            ..Material::unlit(Image {
                page: PageId::new(1),
                layer: 0,
            })
        },
    ];
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts_black = [Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let parts_white = [Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(1),
        near: 0,
        far: None,
    }];
    let models = [
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &parts_black,
        },
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &parts_white,
        },
    ];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[black_page, white()],
        materials: &materials,
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let black_id = InstanceId {
        model: ModelId::new(0),
        slot: 0,
        generation: 1,
    };
    let white_id = InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation: 1,
    };
    // 0. World view fills uncovered void pixels with opaque distance fog (no alpha=0 holes),
    //    while portrait views (`environment: None`) preserve transparent alpha=0.
    let mut view = camera();
    view.environment = Some(Environment {
        distance_fog: [1.0, 0.35, 0.3],
        veil_tint: [0.0, 1.0, 0.0],
        fog_start: 0.0,
        fog_end: 1.0,
        fog_exponent: 2.0,
        ..Environment::default()
    });
    apply(&mut renderer, 0, &[fog(&[0])]).unwrap();
    renderer.draw(view, &target).unwrap();
    let empty_void = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(
        empty_void.color[3], 255,
        "world view void pixels must be opaque fog, never alpha=0"
    );

    // 1. Black additive quad beyond fog_end with bright salmon distance fog + green FoW veil
    //    adds zero RGB over the fog-filled void (never injects extra fog.rgb or veil.rgb).
    apply(
        &mut renderer,
        1,
        &[Delta::Spawn(black_id, instance(0), &[Bone::IDENTITY])],
    )
    .unwrap();
    renderer.draw(view, &target).unwrap();
    let snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(
        &snap.color[0..4],
        &empty_void.color[0..4],
        "black additive quad must add zero RGB over the background void"
    );

    // 2. White additive quad fades to zero contribution beyond fog_end even when visible,
    //    and fades to zero contribution under FoW.
    apply(
        &mut renderer,
        2,
        &[
            Delta::Despawn(black_id),
            Delta::Spawn(white_id, instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    renderer.draw(view, &target).unwrap();
    let distant_white = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(
        &distant_white.color[0..4],
        &empty_void.color[0..4],
        "additive quad beyond fog_end must fade to zero contribution"
    );

    view.environment = Some(Environment {
        distance_fog: [1.0, 0.35, 0.3],
        veil_tint: [0.0, 1.0, 0.0],
        fog_start: 10.0,
        fog_end: 20.0,
        fog_exponent: 2.0,
        ..Environment::default()
    });
    renderer.draw(view, &target).unwrap();
    let near_visible = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert!(
        near_visible.color[1] > empty_void.color[1] + 80
            && near_visible.color[2] > empty_void.color[2] + 80,
        "visible near additive quad adds bright white over fog void: near={:?} void={:?}",
        &near_visible.color[0..4],
        &empty_void.color[0..4]
    );

    apply(&mut renderer, 3, &[fog(&[0])]).unwrap();
    renderer.draw(view, &target).unwrap();
    let near_fow = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(
        &near_fow.color[0..4],
        &empty_void.color[0..4],
        "additive quad in FoW must attenuate to zero contribution without adding veil"
    );
}

#[test]
fn normal_map_y_sign_and_global_hemisphere_and_amb1_match_7029() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 4], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    // 2x1 DXT5nm-style AlphaGreen normal map (A=nx, G=ny):
    // texel 0 (left): nx=0 (128), ny=-0.75 (32) -> -ny = +0.75 -> tilts toward +B (+Y)
    // texel 1 (right): nx=0 (128), ny=+0.75 (223) -> -ny = -0.75 -> tilts toward -B (-Y)
    let normal_page = Page {
        size: [2, 1],
        display: [2, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8Unorm,
        data: &[0, 32, 0, 128, 0, 223, 0, 128],
    };
    let lit_normal = Material {
        surface: Surface::GlobalLit,
        normal: Some((
            Image {
                page: PageId::new(1),
                layer: 0,
            },
            NormalPacking::AlphaGreen,
        )),
        ..unlit(0)
    };
    let lit_plain = Material {
        surface: Surface::GlobalLit,
        double_sided: true,
        ..unlit(0)
    };
    let make_uv_quad = |uv: [f32; 2], normal: [f32; 3]| {
        [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(|p| Vertex {
            uv,
            normal,
            ..vertex(p)
        })
    };
    let upper_bevel = make_uv_quad([0.25, 0.5], [0., 0., 1.]);
    let lower_bevel = make_uv_quad([0.75, 0.5], [0., 0., 1.]);
    let up_quad = make_uv_quad([0.5, 0.5], [0., 0., 1.]);
    // Front-facing quad with reversed winding so front_facing == true while vertex normal points -Z.
    let down_quad = make_uv_quad([0.5, 0.5], [0., 0., -1.]);
    let parts_upper = [Part {
        vertices: &upper_bevel,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let parts_lower = [Part {
        vertices: &lower_bevel,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let parts_up = [Part {
        vertices: &up_quad,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(1),
        near: 0,
        far: None,
    }];
    let parts_down = [Part {
        vertices: &down_quad,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(1),
        near: 0,
        far: None,
    }];
    let models = [
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &parts_upper,
        },
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &parts_lower,
        },
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &parts_up,
        },
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &parts_down,
        },
    ];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[white(), normal_page],
        materials: &[lit_normal, lit_plain],
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let model_id = |m: u32, gen_idx: u32| InstanceId {
        model: ModelId::new(m),
        slot: 0,
        generation: gen_idx,
    };

    // 1. Normal map Y-sign: light from +Y (0, 0.9, 0.4359) illuminates upper bevel (ny<0 -> +B=+Y)
    //    strictly brighter than lower bevel (ny>0 -> -B=-Y).
    let mut light_y = camera();
    light_y.light_direction = [0.0, 0.9, 0.435_889_9];
    light_y.sun = [0.7, 0.7, 0.7];
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(model_id(0, 1), instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    renderer.draw(light_y, &target).unwrap();
    let upper_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[0];

    apply(
        &mut renderer,
        1,
        &[
            Delta::Despawn(model_id(0, 1)),
            Delta::Spawn(model_id(1, 1), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(light_y, &target).unwrap();
    let lower_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[0];
    assert!(
        upper_px > lower_px + 40,
        "DX normal map upper bevel (-ny -> +B) must be brighter than lower bevel (+ny -> -B) under +Y light: upper={upper_px} lower={lower_px}"
    );

    // 2. Hemisphere orientation: with grazing sun along +X (dot(N,L)=0 -> reach=0),
    //    N=+Z receives shade (blue) and N=-Z receives ground (red).
    let mut hemi_view = camera();
    hemi_view.light_direction = [1.0, 0.0, 0.0];
    hemi_view.sun = [0.0; 3];
    hemi_view.ambient = [0.0; 3];
    hemi_view.environment = Some(Environment {
        shade: [0.0, 0.0, 0.5],
        ground: [0.5, 0.0, 0.0],
        fog_start: 100.0,
        fog_end: 200.0,
        fog_exponent: 2.0,
        ..Environment::default()
    });
    apply(
        &mut renderer,
        2,
        &[
            Delta::Despawn(model_id(1, 1)),
            Delta::Spawn(model_id(2, 1), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(hemi_view, &target).unwrap();
    let up_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert!(
        up_px[2] > 150 && up_px[0] == 0,
        "N=+Z must sample shade (blue), got {:?}",
        &up_px[0..4]
    );

    apply(
        &mut renderer,
        3,
        &[
            Delta::Despawn(model_id(2, 1)),
            Delta::Spawn(model_id(3, 1), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(hemi_view, &target).unwrap();
    let down_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert!(
        down_px[0] > 150 && down_px[2] == 0,
        "N=-Z must sample ground (red), got {:?}",
        &down_px[0..4]
    );

    // 3. amb1 (`sky`) is NOT suppressed by (1 - reach): fully sunlit N=+Z (reach == 1) still receives green amb1.
    let mut amb1_view = camera();
    amb1_view.light_direction = [0.0, 0.0, 1.0];
    amb1_view.sun = [0.4, 0.0, 0.0];
    amb1_view.ambient = [0.0, 0.4, 0.0];
    amb1_view.environment = Some(Environment {
        ambient_direction: [0.0, 0.0, 1.0],
        shade: [0.0, 0.0, 0.0],
        ground: [0.0, 0.0, 0.0],
        fog_start: 100.0,
        fog_end: 200.0,
        fog_exponent: 2.0,
        ..Environment::default()
    });
    apply(
        &mut renderer,
        4,
        &[
            Delta::Despawn(model_id(3, 1)),
            Delta::Spawn(model_id(2, 2), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(amb1_view, &target).unwrap();
    let amb1_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert!(
        amb1_px[0] > 120 && amb1_px[1] > 120,
        "sunlit surface (reach == 1) must still receive amb1 (green), got {:?}",
        &amb1_px[0..4]
    );
}

#[test]
fn hero_vfx_half_lambert_phong_rim_nz_mask_and_mix_self_illum() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([4, 4], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let mid_gray = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[128, 128, 128, 255],
    };
    let full_self_illum = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8Unorm,
        data: &[0, 0, 0, 255], // masks1.a = 1.0 (full self-illum), masks1.b = 0 (non-metal)
    };
    let full_masks2 = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8Unorm,
        data: &[255, 255, 255, 255], // spec=1, rim=1, tint_by_spec=1, exp_scale=1
    };

    let hero_base = Material {
        surface: Surface::Hero,
        double_sided: true,
        masks: [
            None,
            Some(Image {
                page: PageId::new(2),
                layer: 0,
            }),
        ],
        specular: [1.0; 3],
        specular_scale: 1.0,
        exponent: 16.0,
        rim: [0.0; 3],
        emission: [1.0; 3],
        ..Material::unlit(Image {
            page: PageId::new(0),
            layer: 0,
        })
    };
    let hero_rim = Material {
        rim: [4.0, 4.0, 4.0],
        specular_scale: 0.0,
        ..hero_base
    };
    let hero_self_illum = Material {
        masks: [
            Some(Image {
                page: PageId::new(1),
                layer: 0,
            }),
            Some(Image {
                page: PageId::new(2),
                layer: 0,
            }),
        ],
        specular_scale: 0.0,
        ..hero_base
    };

    let make_quad = |normal: [f32; 3]| {
        [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(|p| Vertex {
            normal,
            ..vertex(p)
        })
    };
    let up_verts = make_quad([0.0, 0.0, 1.0]);
    let down_verts = make_quad([0.0, 0.0, -1.0]);
    // Slightly tilted normal (45 deg off view) so fresnel.r = 1 - N.V > 0 and N.z > 0.
    let tilt_up_verts = make_quad([0.707_106_77, 0.0, 0.707_106_77]);
    let parts = [
        [Part {
            vertices: &up_verts,
            indices: &[0, 1, 2, 0, 2, 3],
            material: MaterialId::new(0),
            near: 0,
            far: None,
        }],
        [Part {
            vertices: &down_verts,
            indices: &[0, 1, 2, 0, 2, 3],
            material: MaterialId::new(1),
            near: 0,
            far: None,
        }],
        [Part {
            vertices: &tilt_up_verts,
            indices: &[0, 1, 2, 0, 2, 3],
            material: MaterialId::new(1),
            near: 0,
            far: None,
        }],
        [Part {
            vertices: &up_verts,
            indices: &[0, 1, 2, 0, 2, 3],
            material: MaterialId::new(2),
            near: 0,
            far: None,
        }],
    ];
    let models = parts.each_ref().map(|p| Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts: p,
    });
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[mid_gray, full_self_illum, full_masks2],
        materials: &[hero_base, hero_rim, hero_self_illum],
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let mid = |m: u32, gen_idx: u32| InstanceId {
        model: ModelId::new(m),
        slot: 0,
        generation: gen_idx,
    };

    // 1. Half-Lambert with F_DIFFUSE_WARP=0 + zero world hemisphere on hero:
    //    grazing light along +X (dot(N, L) = 0) yields Half-Lambert = 0.5 -> non-zero lit diffuse;
    //    with sun=0, bright world shade/ground hemisphere must produce exact 0 on Hero.
    let mut v = camera();
    v.light_direction = [1.0, 0.0, 0.0];
    v.sun = [0.8, 0.8, 0.8];
    v.ambient = [0.0; 3];
    v.environment = Some(Environment {
        shade: [0.0, 0.0, 2.0],
        ground: [2.0, 0.0, 0.0],
        fog_start: 100.0,
        fog_end: 200.0,
        fog_exponent: 2.0,
        ..Environment::default()
    });
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(mid(0, 1), instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    renderer.draw(v, &target).unwrap();
    let hl_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert!(
        hl_px[0] > 50 && hl_px[0] == hl_px[1] && hl_px[1] == hl_px[2],
        "Half-Lambert at dot(N,L)=0 must be neutral grey (zero red/blue world hemisphere), got {:?}",
        &hl_px[0..4]
    );

    v.sun = [0.0; 3];
    renderer.draw(v, &target).unwrap();
    let no_hemi_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert_eq!(
        &no_hemi_px[0..3],
        &[0, 0, 0],
        "Hero must not receive world shade/ground hemisphere"
    );

    // 2. Hero Phong specular uses sun dir/color, NOT Environment.specular/specular_direction.
    v.light_direction = [0.0, 0.0, 1.0];
    v.sun = [0.0, 0.6, 0.0]; // green sun -> specular must be green, not red
    v.environment = Some(Environment {
        specular: [5.0, 0.0, 0.0],
        specular_direction: [0.0, 0.0, 1.0],
        fog_start: 100.0,
        fog_end: 200.0,
        fog_exponent: 2.0,
        ..Environment::default()
    });
    renderer.draw(v, &target).unwrap();
    let spec_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let center = &spec_px[(2 * 4 + 2) * 4..][..4];
    let corner = &spec_px[0..4];
    assert!(
        center[1] > 180 && center[0] == 0 && center[1] > corner[1] + 50,
        "Hero Phong specular must peak at on-axis center using green sun (zero red Environment.specular): center={center:?} corner={corner:?}"
    );

    // 3. Rim light masked by max(0, N.z): downward N=-Z gets exact 0, tilted upward N gets > 0.
    v.sun = [0.0; 3];
    apply(
        &mut renderer,
        1,
        &[
            Delta::Despawn(mid(0, 1)),
            Delta::Spawn(mid(1, 1), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(v, &target).unwrap();
    let rim_down = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert_eq!(
        &rim_down[0..3],
        &[0, 0, 0],
        "downward-facing hero normal (N.z < 0) must receive exact 0 rim"
    );

    apply(
        &mut renderer,
        2,
        &[
            Delta::Despawn(mid(1, 1)),
            Delta::Spawn(mid(2, 1), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(v, &target).unwrap();
    let rim_up = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert!(
        rim_up[0] > 150,
        "upward-tilted hero normal (N.z > 0, N.V < 1) must receive rim, got {:?}",
        &rim_up[0..4]
    );

    // 4. Self-illum uses mix(lit, base_albedo, mask): with masks1.a=1.0, output is invariant to sun!
    apply(
        &mut renderer,
        3,
        &[
            Delta::Despawn(mid(2, 1)),
            Delta::Spawn(mid(3, 1), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    v.sun = [0.0; 3];
    renderer.draw(v, &target).unwrap();
    let si_dark = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    v.sun = [6.0, 6.0, 6.0];
    renderer.draw(v, &target).unwrap();
    let si_bright = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert_eq!(
        si_dark, si_bright,
        "masks1.a == 1.0 must mix() to exact unlit albedo rather than adding onto lit color"
    );
    assert!(
        si_dark[0] > 90 && si_dark[0] < 160,
        "mid-gray self-illum albedo must stay unlit mid-gray (~126), got {:?}",
        &si_dark[0..4]
    );
}

#[test]
fn multiblend_softness_and_global_lit_self_illum_green_channel_and_blue_bloom_mask() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([4, 4], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let black_layer = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[0, 0, 0, 255],
    };
    // Layer 1 color = white, alpha = 128 (~0.502 mask height for modulation()).
    let white_half_alpha = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[255, 255, 255, 128],
    };
    let spec_blue_bloom_only = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8Unorm,
        data: &[0, 0, 255, 255], // B = bloom mask, G = 0 (no self-illum)
    };
    let spec_green_self_illum = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8Unorm,
        data: &[0, 255, 0, 255], // G = 1.0 (Dota 7029 TextureSelfIllumMask)
    };
    let layer = |page_idx: u32| Layer {
        color: Image {
            page: PageId::new(page_idx),
            layer: 0,
        },
        ycocg: false,
        scale: 1.0,
        rotation_degrees: 0.0,
        tint: [1.0; 3],
        secondary: [0.0; 3],
        normal: None,
        specular: None,
        offset: [0.0; 2],
        scroll: [0.0; 2],
    };
    let multiblend = Material {
        surface: Surface::MultiBlend,
        terrain: Some([layer(0), layer(1), layer(0), layer(0)]),
        ..Material::unlit(Image {
            page: PageId::new(0),
            layer: 0,
        })
    };
    let gl_bloom_only = Material {
        surface: Surface::GlobalLit,
        specular_bloom: 1.0,
        masks: [
            None,
            Some(Image {
                page: PageId::new(2),
                layer: 0,
            }),
        ],
        ..Material::unlit(Image {
            page: PageId::new(1),
            layer: 0,
        })
    };
    let gl_self_illum = Material {
        surface: Surface::GlobalLit,
        masks: [
            None,
            Some(Image {
                page: PageId::new(3),
                layer: 0,
            }),
        ],
        ..Material::unlit(Image {
            page: PageId::new(1),
            layer: 0,
        })
    };

    // Dota 2 build 7029 multiblend VS multiplies vertex softness by 0.5 before clamping to 0.0001
    // and passing to PS smoothstep(mask - s, mask + s, blend):
    //   with blend=0.7, mask=0.502, softness=0.8 -> s=0.4 -> smoothstep(0.102, 0.902, 0.7) ~= 0.844
    //   whereas without 0.5* -> s=0.8 -> smoothstep(0.0, 1.0, 0.7) ~= 0.784 (visibly darker).
    let mb_verts = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(|p| Vertex {
        blend: [0.7, 0.0, 0.0, 0.0],
        softness: [0.8, 0.8, 0.8, 0.8],
        ..vertex(p)
    });
    let plain_verts = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = [
        [Part {
            vertices: &mb_verts,
            indices: &[0, 1, 2, 0, 2, 3],
            material: MaterialId::new(0),
            near: 0,
            far: None,
        }],
        [Part {
            vertices: &plain_verts,
            indices: &[0, 1, 2, 0, 2, 3],
            material: MaterialId::new(1),
            near: 0,
            far: None,
        }],
        [Part {
            vertices: &plain_verts,
            indices: &[0, 1, 2, 0, 2, 3],
            material: MaterialId::new(2),
            near: 0,
            far: None,
        }],
    ];
    let models = parts.each_ref().map(|p| Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts: p,
    });
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[
            black_layer,
            white_half_alpha,
            spec_blue_bloom_only,
            spec_green_self_illum,
        ],
        materials: &[multiblend, gl_bloom_only, gl_self_illum],
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let mid = |m: u32| InstanceId {
        model: ModelId::new(m),
        slot: 0,
        generation: 1,
    };

    // 1. Multiblend softness halves vertex softness (`s = max(softness * 0.5, 0.0001)`),
    //    matching Dota 2 build 7029 multiblend VS: partial blend ~0.844 at x=0.7, softness=0.8.
    let mut v = camera();
    v.sun = [0.6, 0.6, 0.6]; // keep linear below filmic clip (~0.506 -> ~0.55)
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(mid(0), instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    renderer.draw(v, &target).unwrap();
    let mb_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[0];
    // Full blend (1.0 * 0.6) -> dota_filmic(0.6) = 0.665 -> sRGB ~212.
    // Partial blend (0.844 * 0.6 = 0.506) -> dota_filmic(0.506) = 0.551 -> sRGB ~195.
    assert!(
        mb_px > 188 && mb_px < 204,
        "multiblend 0.5*softness at softness=0.8 must produce partial blend ~195, got {mb_px}"
    );

    // 2. GlobalLit self-illum reads g_tSpecular.g (TextureSelfIllumMask), NOT .b (bloom mask).
    v.sun = [0.0; 3];
    v.ambient = [0.0; 3];
    apply(
        &mut renderer,
        1,
        &[
            Delta::Despawn(mid(0)),
            Delta::Spawn(mid(1), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(v, &target).unwrap();
    let bloom_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert_eq!(
        &bloom_px[0..3],
        &[0, 0, 0],
        "GlobalLit g_tSpecular.b (bloom mask) must not trigger self-illum"
    );

    // 3. Blue bloom_mask (g_tSpecular.b * specular_bloom) desaturates colored ambient toward luma.
    v.ambient = [0.0, 0.0, 1.0];
    v.environment = Some(Environment {
        ambient_direction: [0.0, 0.0, 1.0],
        shade: [0.0; 3],
        ground: [0.0; 3],
        fog_start: 100.0,
        fog_end: 200.0,
        ..Environment::default()
    });
    renderer.draw(v, &target).unwrap();
    let desat_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert!(
        desat_px[0] > 40 && desat_px[0].abs_diff(desat_px[2]) <= 1,
        "bloom_mask = 1.0 must desaturate pure-blue ambient into neutral luma: {:?}",
        &desat_px[0..3]
    );

    v.ambient = [0.0; 3];
    v.environment = None;
    apply(
        &mut renderer,
        2,
        &[
            Delta::Despawn(mid(1)),
            Delta::Spawn(mid(2), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(v, &target).unwrap();
    let si_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert_eq!(
        &si_px[0..3],
        &[255, 255, 255],
        "GlobalLit g_tSpecular.g == 1.0 must mix() to full unlit albedo"
    );
}

#[test]
fn a_hero_in_the_shadow_is_lit_by_the_sky_from_above_and_by_the_ground_from_below() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 8], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let skin = Material {
        surface: Surface::Hero,
        double_sided: true,
        casts_shadow: true,
        ..unlit(0)
    };
    let quad = |[left, right]: [i32; 2], height: i32, normal| {
        [[left, -1], [right, -1], [right, 1], [left, 1]].map(|[x, y]| Vertex {
            position: [x * UNIT, y * UNIT, height],
            normal,
            ..vertex([0, 0])
        })
    };
    let back = quad([-1, 0], UNIT / 2, [0.0, 0.0, 1.0]);
    let belly = quad([0, 1], UNIT / 2, [0.0, 0.0, -1.0]);
    // Out of the picture, yet between all of it and the sun.
    let cover = quad([2, 4], UNIT / 4, [0.0, 0.0, 1.0]);
    let parts = [&back, &belly, &cover].map(|vertices| {
        [Part {
            vertices,
            indices: &[0, 1, 2, 0, 2, 3],
            material: MaterialId::new(0),
            near: 0,
            far: None,
        }]
    });
    let models = parts.each_ref().map(|parts| Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts,
    });
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[white()],
        materials: &[skin],
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut view = camera();
    view.sun = [0.0; 3];
    view.ambient = [0.0; 3];
    view.environment = Some(Environment {
        shade: [0.0, 0.0, 0.5],
        ground: [0.5, 0.0, 0.0],
        fog_start: 100.0,
        fog_end: 200.0,
        fog_exponent: 2.0,
        ..Environment::default()
    });
    // The light comes in at such a slant that three units aside are a quarter of one higher up.
    view.light_projection = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [12.0, 0.0, 1.0, 0.0],
        [-6.0, 0.0, 0.0, 1.0],
    ];
    let back_and_belly = |shown: &[u32]| {
        let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
        let mut changes = vec![fog(&[255])];
        changes.extend(shown.iter().map(|&model| {
            let id = InstanceId {
                model: ModelId::new(model),
                slot: 0,
                generation: 1,
            };
            Delta::Spawn(id, instance(0), &[Bone::IDENTITY])
        }));
        apply(&mut renderer, 0, &changes).unwrap();
        renderer.draw(view, &target).unwrap();
        let picture = pollster::block_on(renderer.snapshot(&output)).unwrap();
        [2, 5].map(|x| {
            let pixel = &picture.color[4 * (4 * 8 + x)..][..3];
            [pixel[0], pixel[1], pixel[2]]
        })
    };
    assert_eq!(
        back_and_belly(&[0, 1]),
        [[0; 3]; 2],
        "the sun gets everywhere"
    );
    let [back, belly] = back_and_belly(&[0, 1, 2]);
    assert!(
        back[2] > 100 && back[..2] == [0; 2],
        "the back is as blue as the sky: {back:?}"
    );
    assert!(
        belly[0] > 100 && belly[1..] == [0; 2],
        "the belly is as red as the ground: {belly:?}"
    );
}

#[test]
fn shadow_9tap_gaussian_pcf_produces_multi_level_penumbra() {
    let (_gpu, device, queue) = device_and_queue();
    let mut config = gpu::config([32, 8], Batching::Direct);
    // Low-res shadow map (16x16) ensures 9-tap Gaussian PCF spans multiple output columns cleanly.
    config.shadow_size = 16;
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let receiver_mat = Material {
        surface: Surface::GlobalLit,
        casts_shadow: true,
        ..unlit(0)
    };
    let receiver_verts = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    // Shadow caster covers left half (x in [-1, 0]) closer to the sun (z = 0.25 vs receiver z = 0.5).
    let caster_verts = [[-1, -1], [0, -1], [0, 1], [-1, 1]].map(|[x, y]| Vertex {
        position: [x * UNIT, y * UNIT, UNIT / 4],
        ..vertex([x, y])
    });
    let receiver_parts = [Part {
        vertices: &receiver_verts,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let caster_parts = [Part {
        vertices: &caster_verts,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let models = [
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &receiver_parts,
        },
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &caster_parts,
        },
    ];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[white()],
        materials: &[receiver_mat],
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    // Place caster off-screen in main camera? No — render receiver visible in right half while
    // caster shadows x in [-1, 0] in light space: shift light_projection X slightly so caster's
    // shadow falls onto the right (unoccluded by caster) side of the receiver!
    // Caster occupies x in [-1, 0] at z=0.25; shift light_projection by x' = x + 0.5 -> caster
    // shadows receiver around x in [-0.5, +0.5], where x in (0, +0.5] is NOT occluded by caster!
    let mut view = camera();
    view.sun = [0.7, 0.7, 0.7];
    view.ambient = [0.0; 3];
    // Shift light_camera so world x=0.5 projects to light x=0 (edge of caster shifted to world x=+0.5?):
    // Wait: light_camera projects BOTH caster and receiver! Instead shift caster in X by placing
    // caster above receiver on left half and looking from an angle via view_projection? Simpler:
    // Tilt light_camera (shear X by Z): x_light = x + 2.0 * (z - 0.25)!
    // Then caster at z=0.25 has x_light = x in [-1, 0], while receiver at z=0.5 has
    // x_light = x + 0.5 -> shadowed for x in [-1, -0.5] and wait: x_light = x - 2.0*(z - 0.25)
    // shifts shadow RIGHT to receiver x in [0, +0.5] (completely unoccluded by caster at x <= 0)!
    view.light_projection = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [-2.0, 0.0, 1.0, 0.0],
        [0.5, 0.0, 0.0, 1.0],
    ];
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(
                InstanceId {
                    model: ModelId::new(0),
                    slot: 0,
                    generation: 1,
                },
                instance(0),
                &[Bone::IDENTITY],
            ),
            Delta::Spawn(
                InstanceId {
                    model: ModelId::new(1),
                    slot: 0,
                    generation: 1,
                },
                instance(0),
                &[Bone::IDENTITY],
            ),
            fog(&[255]),
        ],
    )
    .unwrap();
    renderer.draw(view, &target).unwrap();
    let snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
    // Inspect middle row (y=4) across right half (x in 17..31, unoccluded receiver surface).
    let row_vals: Vec<u8> = (17..32).map(|x| snap.color[(4 * 32 + x) * 4]).collect();
    let min_v = *row_vals.iter().min().unwrap();
    let max_v = *row_vals.iter().max().unwrap();
    let intermediate: std::collections::BTreeSet<u8> = row_vals
        .iter()
        .copied()
        .filter(|&v| v > min_v + 5 && v + 5 < max_v)
        .collect();
    assert!(
        min_v < 20 && max_v > 180 && intermediate.len() >= 2,
        "9-tap Gaussian PCF must produce full shadow, full light, and >=2 intermediate penumbra levels across shadow boundary: row={row_vals:?} intermediate={intermediate:?}"
    );
}

#[test]
fn fow_5tap_soft_filter_and_luma_power_transfer_reduce_chroma_and_smooth_boundary() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([32, 8], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let warm_orange = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &[230, 160, 60, 255],
    };
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = [Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let models = [Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts: &parts,
    }];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[warm_orange],
        materials: &[unlit(0)],
        models: &models,
        fog_size: [16, 16],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    // Sharp step FoW mask: left 8 columns = 0 (fogged), right 8 columns = 255 (visible).
    let mut fow_bytes = vec![0u8; 16 * 16];
    for y in 0..16 {
        for x in 8..16 {
            fow_bytes[y * 16 + x] = 255;
        }
    }
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]),
            Delta::Fog {
                origin: [0, 0],
                size: [16, 16],
                visibility: &fow_bytes,
            },
        ],
    )
    .unwrap();
    let mut view = camera();
    view.fog_light = 1.0 / 2.7; // stock maps/dota day fow_darkess = 2.7
    view.environment = Some(Environment {
        veil_tint: [1.0 / 255.0, 2.0 / 255.0, 4.0 / 255.0],
        fog_start: 100.0,
        fog_end: 200.0,
        fog_exponent: 2.0,
        ..Environment::default()
    });
    renderer.draw(view, &target).unwrap();
    let snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let px = |x: usize| -> [u8; 3] {
        let off = (4 * 32 + x) * 4;
        [snap.color[off], snap.color[off + 1], snap.color[off + 2]]
    };
    let luma =
        |c: [u8; 3]| 0.2126 * f32::from(c[0]) + 0.7152 * f32::from(c[1]) + 0.0722 * f32::from(c[2]);
    let chroma = |c: [u8; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);

    let fogged = px(2);
    let visible = px(29);
    assert!(
        luma(fogged) + 40.0 < luma(visible),
        "explored-fogged region must have strictly lower luma: fogged={fogged:?} visible={visible:?}"
    );
    assert!(
        chroma(fogged) + 20 < chroma(visible),
        "explored-fogged region must have strictly lower chroma: fogged={fogged:?} visible={visible:?}"
    );

    // 5-tap filter across sharp step boundary (cols 12..20) yields strictly intermediate values.
    let boundary_r: Vec<u8> = (12..20).map(|x| px(x)[0]).collect();
    let intermediate: std::collections::BTreeSet<u8> = boundary_r
        .iter()
        .copied()
        .filter(|&v| v > fogged[0] + 5 && v + 5 < visible[0])
        .collect();
    assert!(
        intermediate.len() >= 2,
        "5-tap FoW filter must produce smooth multi-level falloff across boundary: cols={boundary_r:?} fogged={} visible={}",
        fogged[0],
        visible[0]
    );
}

#[test]
fn global_lit_additive_and_forward_translucent_honor_allow_lighting_and_opacity_scale() {
    use gemdota2_assets as a;
    use gemdota2_assets::material::{Material as AssetMaterial, Parameter, Value};

    let solid_global_lit = |flags: &[&str], opacity: Option<f32>| {
        let mut parameters = vec![Parameter {
            name: "F_SOLID_COLOR".into(),
            value: Value::Int(1),
        }];
        for flag in flags {
            parameters.push(Parameter {
                name: (*flag).into(),
                value: Value::Int(1),
            });
        }
        if let Some(scale) = opacity {
            parameters.push(Parameter {
                name: "g_flOpacityScale".into(),
                value: Value::Float(scale),
            });
        }
        AssetMaterial {
            shader: "global_lit_simple.vfx".into(),
            parameters,
            attributes: Vec::new(),
            render_attributes: Vec::new(),
        }
    };

    let identity = a::Identity::new([0; 32], [0; 32], [0; 32], a::Tier::Bc);
    let mut writer = a::Writer::new(identity, 4096).unwrap();
    let cases = [
        (
            a::Link::<AssetMaterial>::from_digest([1; 16]),
            solid_global_lit(
                &["F_OVERLAY", "F_ADDITIVE_BLEND", "F_TRANSLUCENT"],
                Some(0.35),
            ),
            Blend::Additive,
            Surface::Unlit,
            0.35_f32,
        ),
        (
            a::Link::<AssetMaterial>::from_digest([2; 16]),
            solid_global_lit(
                &[
                    "F_ADDITIVE_BLEND",
                    "F_TRANSLUCENT",
                    "F_ALLOW_LIGHTING_ON_TRANSLUCENT",
                ],
                Some(0.8),
            ),
            Blend::Additive,
            Surface::GlobalLit,
            0.8_f32,
        ),
        (
            a::Link::<AssetMaterial>::from_digest([3; 16]),
            solid_global_lit(&["F_OVERLAY", "F_TRANSLUCENT"], Some(0.6)),
            Blend::Alpha,
            Surface::GlobalLit,
            0.6_f32,
        ),
        (
            a::Link::<AssetMaterial>::from_digest([4; 16]),
            solid_global_lit(&["F_TRANSLUCENT"], Some(0.5)),
            Blend::Alpha,
            Surface::Unlit,
            0.5_f32,
        ),
    ];
    for (link, mat, _, _, _) in &cases {
        writer.insert(*link, mat).unwrap();
    }
    let bytes = writer.finish().unwrap();
    let pack = a::Pack::open(&bytes.manifest, identity).unwrap();
    let mut assets = a::Assets::new(&pack, a::Epoch::new(1));
    for request in pack.requests(assets.epoch()) {
        assets
            .publish(
                pack.decode(request, &bytes.bundles[request.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    let mut surfaces = material::Surfaces::new(&pack, &assets);
    for (link, _, expected_blend, expected_surface, expected_opacity) in &cases {
        let id = surfaces.bind(*link).unwrap();
        let compiled = surfaces
            .materials()
            .nth(id.get() as usize)
            .expect("compiled material");
        assert_eq!(compiled.blend, *expected_blend);
        assert_eq!(compiled.surface, *expected_surface);
        assert!((compiled.tint[3] - *expected_opacity).abs() < 1e-6);
    }
}

/// Build 7029 draws a dragon of fire as one sees through it, and no shadow of it.
#[test]
fn what_one_can_see_through_casts_no_shadow() {
    let (_gpu, device, queue) = device_and_queue();
    let vertices = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = [Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let caster = Material {
        casts_shadow: true,
        ..unlit(0)
    };
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[white()],
        materials: &[caster],
        models: &[Model {
            capacity: 2,
            bones: 1,
            faces: 0,
            parts: &parts,
        }],
        fog_size: [1, 1],
        overlay: None,
    };
    let faint = Instance {
        tint: [1.0, 1.0, 1.0, 0.99],
        ..instance(0)
    };
    for batching in [Batching::Direct, Batching::Indirect] {
        let config = gpu::config([4, 4], batching);
        let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
        let output = gpu::output(&device, config);
        let spawned = [
            fog(&[255]),
            Delta::Spawn(id(0, 1), faint, &[Bone::IDENTITY]),
            Delta::Spawn(id(1, 1), instance(0), &[Bone::IDENTITY]),
        ];
        apply(&mut renderer, 0, &spawned).unwrap();
        let target = output.create_view(&Default::default());
        renderer.draw(camera(), &target).unwrap();
        let drawn = pollster::block_on(renderer.snapshot(&output)).unwrap();
        let shown: Vec<_> = drawn
            .draws
            .iter()
            .map(|draw| {
                let slots = draw.visible.iter().map(|[slot, _]| *slot);
                (draw.shadow, slots.collect::<Vec<_>>())
            })
            .collect();
        assert_eq!(shown, [(true, vec![1]), (false, vec![0, 1])]);
    }
}

/// A closed panel would otherwise keep the memory of textures that count as given back.
#[test]
fn a_particle_panel_lets_go_of_its_pages_once_it_shows_nothing() {
    use gemdota2_draw::{ParticleRow, SpriteDraw};
    use gemdota2_render::{OffscreenParticleBatch, OffscreenParticleScene};
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[white()],
        materials: &[],
        models: &[],
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &vec![white(); gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize],
            capacity: 1,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let spark = OffscreenParticleBatch {
        rows: vec![ParticleRow {
            radius: 1.0,
            color: [1.0; 3],
            alpha: 1.0,
            alpha2: 1.0,
            normal: [0.0, 0.0, 1.0],
            lifetime: 1.0,
            ..Default::default()
        }],
        draws: vec![SpriteDraw {
            count: 1,
            ..Default::default()
        }],
    };
    let mut plan = OffscreenPlan::default();
    plan.particle_scenes.push(OffscreenParticleScene {
        atlas_rect: [0, 0, 16, 16],
        view: camera(),
        clear_color: [0.0; 4],
    });
    let mut held_after = |batch: OffscreenParticleBatch| {
        renderer.set_offscreen(plan.clone());
        renderer.set_offscreen_particles(vec![batch]);
        renderer.draw(camera(), &target).unwrap();
        renderer.sheets_held_by_panels()
    };
    let held = [
        held_after(spark.clone()),
        held_after(spark),
        held_after(OffscreenParticleBatch::default()),
    ];
    assert_eq!(held, [1, 1, 0]);
}

#[test]
fn transparent_particle_scene_clears_transparent_and_composites_additive_and_alpha_cleanly() {
    use gemdota2_draw::{ParticleRow, SCENE_PANEL_ATLAS_SIZE, SpriteDraw};
    use gemdota2_render::{OffscreenParticleBatch, OffscreenParticleScene};
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    // Page 0: additive test sprite — black RGB with high alpha (0.5) on left half,
    // bright orange-white with alpha 1.0 on right half. A broken additive alpha blend
    // (`alpha = OVER`) turns the black-RGB half into a dark translucent rectangle.
    let add_tex_bytes = [0u8, 0, 0, 128, 255, 180, 40, 255];
    let add_page = Page {
        size: [2, 1],
        display: [2, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &add_tex_bytes,
    };
    let glyph = Page {
        size: [1; 2],
        display: [1; 2],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[255],
    };
    let overlay_pages = vec![glyph; gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[add_page, white()],
        materials: &[],
        models: &[],
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &overlay_pages,
            capacity: 4,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let full_corners = [[0, 0], [16 * 64, 0], [16 * 64, 16 * 64], [0, 16 * 64]];
    let full_clip = [0, 0, 16 * 64, 16 * 64];
    let bg_quad = Quad {
        page: None,
        mask: true,
        corners: full_corners,
        clip: full_clip,
        tint: [0.20, 0.40, 0.60, 1.0],
        ..Quad::default()
    };
    let particle_quad = Quad {
        page: Some(OverlayPageId::SCENE_PARTICLE),
        corners: full_corners,
        clip: full_clip,
        uv: [
            0.0,
            0.0,
            16.0 / SCENE_PANEL_ATLAS_SIZE[0] as f32,
            16.0 / SCENE_PANEL_ATLAS_SIZE[1] as f32,
        ],
        tint: [1.0; 4],
        ..Quad::default()
    };

    // Baseline: solid UI background only (also set world fog to 0 to verify UI particle isolation).
    apply(
        &mut renderer,
        0,
        &[
            fog(&[0]),
            Delta::Quads {
                first: QuadIndex::new(0),
                items: &[bg_quad],
            },
        ],
    )
    .unwrap();
    renderer.draw(camera(), &target).unwrap();
    let baseline = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let bg_px = [baseline[0], baseline[1], baseline[2], baseline[3]];
    assert!(bg_px[2] > bg_px[1] && bg_px[1] > bg_px[0] && bg_px[0] > 80);

    // Case A: Transparent particle panel cleared to (0,0,0,0) with zero sprites must not darken UI.
    let mut plan = OffscreenPlan::default();
    plan.particle_scenes.push(OffscreenParticleScene {
        atlas_rect: [0, 0, 16, 16],
        view: camera(),
        clear_color: [0.0, 0.0, 0.0, 0.0],
    });
    renderer.set_offscreen(plan.clone());
    renderer.set_offscreen_particles(vec![OffscreenParticleBatch::default()]);
    apply(
        &mut renderer,
        1,
        &[Delta::Quads {
            first: QuadIndex::new(1),
            items: &[particle_quad],
        }],
    )
    .unwrap();
    renderer.draw(camera(), &target).unwrap();
    let empty_overlay = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert_eq!(
        empty_overlay, baseline,
        "empty transparent <DOTAParticleScenePanel> must leave underlying UI pixels bit-exact"
    );

    // Case B: Additive sprite with black-RGB/0.5-alpha left half and bright-orange right half.
    // Left half must never create a dark box; right half must brighten UI even under world FoW=0.
    let add_row = ParticleRow {
        id: [1, 1],
        parent: [0, 0],
        position: [0.0, 0.0, 0.0],
        radius: 1.0,
        previous: [0.0, 0.0, 0.0],
        trail_length: 0.0,
        velocity: [0.0; 3],
        age: 0.0,
        color: [1.0, 1.0, 1.0],
        alpha: 1.0,
        normal: [0.0, 0.0, 1.0],
        alpha2: 1.0,
        rotation: 0.0,
        roll_speed: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        sequence: 0,
        second_sequence: 0.0,
        lifetime: 1.0,
    };
    renderer.set_offscreen(plan.clone());
    renderer.set_offscreen_particles(vec![OffscreenParticleBatch {
        rows: vec![add_row],
        draws: vec![SpriteDraw {
            page: PageId::new(0),
            count: 1,
            blend: Blend::Additive,
            orientation: SpriteOrientation::Screen,
            uv: [0.0, 0.0, 1.0, 1.0],
            ..Default::default()
        }],
    }]);
    renderer.draw(camera(), &target).unwrap();
    let add_snap = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let left_px = &add_snap[4 * (8 * 16 + 2)..][..4];
    let right_px = &add_snap[4 * (8 * 16 + 13)..][..4];
    assert_eq!(
        left_px, &bg_px,
        "additive sprite black-RGB/non-zero-alpha region must not darken UI background"
    );
    assert!(
        right_px[0] > bg_px[0] + 80 && right_px[1] > bg_px[1] + 40 && right_px[2] >= bg_px[2],
        "additive glow center must brighten UI without darkening any channel: right={right_px:?} bg={bg_px:?}"
    );

    // Case C: Alpha-blended red sprite (alpha=0.5) composites cleanly without double-premultiplication.
    let mut alpha_row = add_row;
    alpha_row.color = [1.0, 0.0, 0.0];
    alpha_row.alpha = 0.5;
    renderer.set_offscreen(plan);
    renderer.set_offscreen_particles(vec![OffscreenParticleBatch {
        rows: vec![alpha_row],
        draws: vec![SpriteDraw {
            page: PageId::new(1),
            count: 1,
            blend: Blend::Alpha,
            orientation: SpriteOrientation::Screen,
            uv: [0.0, 0.0, 1.0, 1.0],
            ..Default::default()
        }],
    }]);
    renderer.draw(camera(), &target).unwrap();
    let alpha_snap = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let mid_px = &alpha_snap[4 * (8 * 16 + 8)..][..4];
    assert!(
        mid_px[0] > bg_px[0] + 40 && mid_px[2] < bg_px[2] - 40,
        "50% red alpha sprite should lift red and attenuate blue cleanly: mid={mid_px:?} bg={bg_px:?}"
    );
}

#[test]
fn global_lit_scroll_uv_applies_scroll_speed_alpha_mask_and_angle_power() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    // Page 0: 4x1 color map — left half red [255, 0, 0, 255], right half blue [0, 0, 255, 255].
    let color_bytes = [
        255u8, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255,
    ];
    let color_page = Page {
        size: [4, 1],
        display: [4, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &color_bytes,
    };
    // Page 1: 4x1 linear g_tScrollSpeed map — G=255 (speed 1.0), left A=0, right A=64.
    let scroll_bytes = [0u8, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 64, 0, 255, 0, 64];
    let scroll_page = Page {
        size: [4, 1],
        display: [4, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8Unorm,
        data: &scroll_bytes,
    };

    let scrolling_additive = Material {
        surface: Surface::Unlit,
        blend: Blend::Additive,
        scroll_mask: Some(Image {
            page: PageId::new(1),
            layer: 0,
        }),
        scroll_uv: [0.5, 0.0, 1.0, 0.0],
        ..Material::unlit(Image {
            page: PageId::new(0),
            layer: 0,
        })
    };
    let scrolling_opaque = Material {
        surface: Surface::Unlit,
        blend: Blend::Opaque,
        scroll_mask: Some(Image {
            page: PageId::new(1),
            layer: 0,
        }),
        scroll_uv: [0.5, 0.0, 2.0, 0.0],
        ..Material::unlit(Image {
            page: PageId::new(0),
            layer: 0,
        })
    };
    let scrolling_grazing = Material {
        surface: Surface::Unlit,
        blend: Blend::Additive,
        scroll_mask: Some(Image {
            page: PageId::new(1),
            layer: 0,
        }),
        scroll_uv: [0.0, 0.0, 1.0, 2.0],
        ..Material::unlit(Image {
            page: PageId::new(0),
            layer: 0,
        })
    };

    let mut verts = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    verts[0].uv = [0.0, 0.0];
    verts[1].uv = [1.0, 0.0];
    verts[2].uv = [1.0, 1.0];
    verts[3].uv = [0.0, 1.0];
    let mut grazing_verts = verts;
    for v in &mut grazing_verts {
        v.normal = [0.9, 0.0, 0.4359];
    }

    let parts_add = [Part {
        vertices: &verts,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let parts_opaque = [Part {
        vertices: &verts,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(1),
        near: 0,
        far: None,
    }];
    let parts_grazing = [Part {
        vertices: &grazing_verts,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(2),
        near: 0,
        far: None,
    }];
    let models = [
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &parts_add,
        },
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &parts_opaque,
        },
        Model {
            capacity: 1,
            bones: 1,
            faces: 0,
            parts: &parts_grazing,
        },
    ];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[color_page, scroll_page],
        materials: &[scrolling_additive, scrolling_opaque, scrolling_grazing],
        models: &models,
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let add_id = InstanceId {
        model: ModelId::new(0),
        slot: 0,
        generation: 1,
    };
    let opaque_id = InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation: 1,
    };
    let grazing_id = InstanceId {
        model: ModelId::new(2),
        slot: 0,
        generation: 1,
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(add_id, instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    // 1. At t = 0: left half (A=0) fades to 0; right half (u=0.75, A=64/255) renders soft blue.
    renderer
        .draw_at(camera(), GameTime::from_micros(0), &target)
        .unwrap();
    let add_t0 = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let left_t0 = &add_t0[4 * (8 * 16 + 4)..4 * (8 * 16 + 4) + 3];
    let right_t0 = &add_t0[4 * (8 * 16 + 12)..4 * (8 * 16 + 12) + 3];
    assert_eq!(
        left_t0,
        &[0, 0, 0],
        "F_SCROLL_UV translucent surface must fade to 0 where g_tScrollSpeed.a == 0"
    );
    assert!(
        right_t0[2] > 80 && right_t0[2] < 180 && right_t0[0] == 0,
        "at t=0 right half should sample soft blue from u=0.75, got {right_t0:?}"
    );

    // 2. At t = 1.0s with scroll_uv.x = 0.5 and G = 1.0: sample_uv shifts by +0.5 -> right half samples red!
    renderer
        .draw_at(camera(), GameTime::from_micros(1_000_000), &target)
        .unwrap();
    let add_t1 = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let left_t1 = &add_t1[4 * (8 * 16 + 4)..4 * (8 * 16 + 4) + 3];
    let right_t1 = &add_t1[4 * (8 * 16 + 12)..4 * (8 * 16 + 12) + 3];
    assert_eq!(
        left_t1,
        &[0, 0, 0],
        "g_tScrollSpeed.a mask stays un-scrolled at left half"
    );
    assert!(
        right_t1[0] > 80 && right_t1[0] < 180 && right_t1[2] == 0,
        "at t=1.0s UV scroll must shift right half from blue to red, got {right_t1:?}"
    );

    // 3. F_ALPHA_ANGLE_POWER (scroll_uv[3] = 2.0): grazing normal attenuates additive brightness vs head-on.
    apply(
        &mut renderer,
        1,
        &[
            Delta::Despawn(add_id),
            Delta::Spawn(grazing_id, instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer
        .draw_at(camera(), GameTime::from_micros(0), &target)
        .unwrap();
    let grazing_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let grazing_blue = grazing_px[4 * (8 * 16 + 12) + 2];
    assert!(
        grazing_blue > 0 && grazing_blue * 2 < right_t0[2],
        "non-zero F_ALPHA_ANGLE_POWER must attenuate grazing-angle alpha: grazing={grazing_blue} head_on={}",
        right_t0[2]
    );

    // 4. Opaque scrolling surface (like liquid_pour_00) must ignore g_tScrollSpeed.a == 0.
    apply(
        &mut renderer,
        2,
        &[
            Delta::Despawn(grazing_id),
            Delta::Spawn(opaque_id, instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer
        .draw_at(camera(), GameTime::from_micros(0), &target)
        .unwrap();
    let op_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert!(
        op_px[4 * (8 * 16 + 4)] > 200,
        "opaque F_SCROLL_UV surface must remain opaque even when g_tScrollSpeed.a == 0"
    );
}

#[test]
fn offscreen_scene_panel_additive_material_ignores_world_fog_of_war() {
    use gemdota2_render::{
        OffscreenPlan, OffscreenScenePanel, Overlay, OverlayPageId, Quad, QuadIndex,
    };

    let (_gpu, device, queue) = device_and_queue();
    let size = [32, 32];
    let config = gpu::config(size, Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let additive = Material {
        surface: Surface::Unlit,
        blend: Blend::Additive,
        ..Material::unlit(Image {
            page: PageId::new(0),
            layer: 0,
        })
    };
    let verts = [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(vertex);
    let parts = [Part {
        vertices: &verts,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let models = [Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts: &parts,
    }];
    let dummy_page = [255u8; 4];
    let overlay_pages = [
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::R8Unorm,
            data: &[255u8],
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_page,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_page,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_page,
        },
    ];
    let scene = Scene {
        epoch: Epoch::new(10),
        first_sequence: 0,
        pages: &[white()],
        materials: &[additive],
        models: &models,
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &overlay_pages,
            capacity: 4,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let off_id = InstanceId {
        model: ModelId::new(0),
        slot: 0,
        generation: 1,
    };
    let q6 = |px: i32| px * 64;
    let atlas = gemdota2_draw::SCENE_PANEL_ATLAS_SIZE;
    let quad = Quad {
        corners: [
            [0, 0],
            [q6(size[0] as i32), 0],
            [q6(size[0] as i32), q6(size[1] as i32)],
            [0, q6(size[1] as i32)],
        ],
        clip: [0, 0, q6(size[0] as i32), q6(size[1] as i32)],
        uv: [0.0, 0.0, 32.0 / atlas[0] as f32, 32.0 / atlas[1] as f32],
        tint: [1.0; 4],
        page: Some(OverlayPageId::SCENE_PORTRAIT),
        ..Quad::default()
    };
    let quads = [quad];
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(off_id, instance(0), &[Bone::IDENTITY]),
            Delta::Offscreen(off_id, true),
            Delta::Quads {
                first: QuadIndex::new(0),
                items: &quads,
            },
            fog(&[0]),
        ],
    )
    .unwrap();
    renderer.set_offscreen(OffscreenPlan {
        scene_atlas_size: None,
        blur: None,
        scene_panels: vec![OffscreenScenePanel {
            atlas_rect: [0, 0, 32, 32],
            view: camera(),
            instances: vec![off_id],
            static_slot_ranges: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 0.0],
            smooth_edges: true,
            effect: OffscreenParticleBatch::default(),
        }],
        particle_scenes: Vec::new(),
    });
    renderer.draw(camera(), &target).unwrap();
    let snap_fogged = pollster::block_on(renderer.snapshot(&output)).unwrap();

    // Offscreen-only instance must never appear in main or shadow passes.
    assert!(
        snap_fogged.draws.iter().all(|d| d.visible.is_empty()),
        "offscreen-only actor must be excluded from main and shadow draws"
    );

    // Now reveal main-world FoW to 255 and re-render: offscreen additive pixels must stay identical.
    apply(&mut renderer, 1, &[fog(&[255])]).unwrap();
    renderer.draw(camera(), &target).unwrap();
    let snap_lit = pollster::block_on(renderer.snapshot(&output)).unwrap();

    let center_fogged = snap_fogged.color[4 * (16 * 32 + 16)];
    assert!(
        center_fogged > 128,
        "offscreen additive panel must render brightly even when main world FoW == 0, got {center_fogged}"
    );
    assert_eq!(
        snap_fogged.color, snap_lit.color,
        "offscreen additive panel must be invariant to main-world FoW visibility"
    );
}

#[test]
fn sprite_orientation_world_z_lies_flat_above_floor_without_clipping() {
    use bytemuck::Zeroable;
    use gemdota2_render::particles::{Particle, SpriteDraw};
    use glam::Vec3;

    let (_gpu, device, queue) = device_and_queue();
    let size = [64, 64];
    let config = gpu::config(size, Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let epoch = Epoch::new(10);

    // Opaque green floor at z = 0 spanning [-4, 4] x [-4, 4].
    let floor_v = |x: i32, y: i32| Vertex {
        position: [x * UNIT, y * UNIT, 0],
        normal: [0., 0., 1.],
        tangent: [1., 0., 0., 1.],
        uv: [0.5; 2],
        joints: [0; 8],
        weights: [0; 8],
        blend: [1., 0., 0., 0.],
        softness: [0.5; 4],
        paint: [1.; 4],
        face: 0,
    };
    let vertices = [
        floor_v(-4, -4),
        floor_v(4, -4),
        floor_v(4, 4),
        floor_v(-4, 4),
    ];
    let part = Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    };
    let model = Model {
        capacity: 1,
        bones: 0,
        faces: 0,
        parts: &[part],
    };
    let mut floor_mat = unlit(0);
    floor_mat.tint = [0.0, 0.5, 0.0, 1.0];
    floor_mat.double_sided = true;
    let scene = Scene {
        first_sequence: 0,
        epoch,
        pages: &[white()],
        materials: &[floor_mat],
        models: &[model],
        fog_size: [1, 1],
        overlay: None,
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    apply(
        &mut renderer,
        0,
        &[
            fog(&[255]),
            Delta::Spawn(
                id(0, 1),
                Instance {
                    radius: 8,
                    ..instance(0)
                },
                &[],
            ),
        ],
    )
    .unwrap();

    // Tilted isometric perspective camera looking down at (0, 0, 0) from (0, -4, 4).
    let view_mat =
        glam::camera::rh::view::look_at_mat4(Vec3::new(0.0, -4.0, 4.0), Vec3::ZERO, Vec3::Z);
    let proj_mat =
        glam::camera::rh::proj::directx::perspective(45.0_f32.to_radians(), 1.0, 0.5, 50.0);
    let vp = (proj_mat * view_mat).to_cols_array_2d();
    let iso_view = View {
        view_projection: vp,
        light_projection: vp,
        eye: [0, -4 * UNIT, 4 * UNIT],
        fog_bounds: [-8.0, -8.0, 16.0, 16.0],
        ..camera()
    };

    // One bright red particle slightly above the floor (z = 0.05) with radius 1.5.
    let mut row = Particle::zeroed();
    row.id = [1, 0];
    row.position = [0.0, 0.0, 0.05];
    row.previous = [0.0, 0.0, 0.05];
    row.radius = 1.5;
    row.color = [1.0, 0.0, 0.0];
    row.alpha = 1.0;
    row.alpha2 = 1.0;
    row.normal = [0.0, 0.0, 1.0];

    let render_mode = |renderer: &mut Renderer, row: Particle, orientation: SpriteOrientation| {
        renderer
            .set_particles(
                epoch,
                &[row],
                &[SpriteDraw {
                    page: PageId::new(0),
                    count: 1,
                    blend: Blend::Alpha,
                    orientation,
                    uv: [0.0, 0.0, 1.0, 1.0],
                    ..Default::default()
                }],
            )
            .unwrap();
        renderer.draw(iso_view, &target).unwrap();
        pollster::block_on(renderer.snapshot(&output))
            .unwrap()
            .color
    };

    let red_pixels = |rgba: &[u8], y_range: std::ops::Range<usize>| -> usize {
        let mut count = 0;
        for y in y_range {
            for x in 0..64 {
                let px = &rgba[4 * (y * 64 + x)..][..4];
                if px[0] > 180 && px[1] < 60 {
                    count += 1;
                }
            }
        }
        count
    };

    let screen_img = render_mode(&mut renderer, row, SpriteOrientation::Screen);
    let world_z_img = render_mode(&mut renderer, row, SpriteOrientation::WorldZ);
    let normal_z_img = render_mode(&mut renderer, row, SpriteOrientation::ParticleNormal);
    let screen_z_img = render_mode(&mut renderer, row, SpriteOrientation::ScreenZ);

    let mut vertical_normal_row = row;
    vertical_normal_row.normal = [0.0, -1.0, 0.0];
    let normal_y_img = render_mode(
        &mut renderer,
        vertical_normal_row,
        SpriteOrientation::ParticleNormal,
    );
    let mut horizontal_axis_row = row;
    horizontal_axis_row.normal = [1.0, 0.0, 0.0];
    let screen_to_normal_x_img = render_mode(
        &mut renderer,
        horizontal_axis_row,
        SpriteOrientation::ScreenToNormal,
    );
    let normal_x_img = render_mode(
        &mut renderer,
        horizontal_axis_row,
        SpriteOrientation::ParticleNormal,
    );
    let screen_to_normal_z_img = render_mode(&mut renderer, row, SpriteOrientation::ScreenToNormal);

    // Under `Screen` (constant center depth), the lower half (y >= 34, closer to camera) clips behind the floor!
    let screen_upper = red_pixels(&screen_img, 4..30);
    let screen_lower = red_pixels(&screen_img, 36..60);
    assert!(
        screen_upper > 200 && screen_lower == 0,
        "Screen billboard at z=0.05 should clip its lower half behind the closer floor: upper={screen_upper} lower={screen_lower}"
    );

    // Under `WorldZ`, the quad stays flat at z=0.05 > 0.0 across both halves — ZERO floor clipping!
    let world_z_upper = red_pixels(&world_z_img, 4..30);
    let world_z_lower = red_pixels(&world_z_img, 36..60);
    assert!(
        world_z_upper > 150 && world_z_lower > 150,
        "WorldZ card must lie flat above floor on both upper and lower halves: upper={world_z_upper} lower={world_z_lower}"
    );

    // `ParticleNormal` with normal=(0,0,1) matches `WorldZ` bit-for-bit, while normal=(0,-1,0) stands upright.
    assert_eq!(
        normal_z_img, world_z_img,
        "ParticleNormal with normal=(0,0,1) must match WorldZ bit-for-bit"
    );
    assert_ne!(
        normal_y_img, world_z_img,
        "ParticleNormal with horizontal normal=(0,-1,0) must orient vertically"
    );
    // `ScreenZ` stands upright around world +Z, so its lower half dips below z=0 and clips.
    let screen_z_upper = red_pixels(&screen_z_img, 4..30);
    let screen_z_lower = red_pixels(&screen_z_img, 36..60);
    assert!(
        screen_z_upper > 100 && screen_z_lower < world_z_lower / 2,
        "ScreenZ upright billboard should stand vertically above floor and clip below z=0: upper={screen_z_upper} lower={screen_z_lower} world_z_lower={world_z_lower}"
    );
    // `ScreenToNormal` with normal=(0,0,1) stands in the plane of `ScreenZ` and keeps its width. The
    // stock `ScreenZ` narrows as one looks down on it: at 45 degrees to 0.71 of its width.
    let wide = red_pixels(&screen_to_normal_z_img, 4..30) as f32;
    let narrow = red_pixels(&screen_z_img, 4..30) as f32;
    assert!(
        (narrow / wide - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.05,
        "ScreenZ is as much narrower as one looks down on it: {narrow} of {wide}"
    );
    // With normal=(1,0,0) it rotates around +X to face the camera (broad visible area) instead of
    // turning edge-on like ParticleNormal.
    let stn_x_total = red_pixels(&screen_to_normal_x_img, 4..60);
    let pn_x_total = red_pixels(&normal_x_img, 4..60);
    assert!(
        stn_x_total > 200 && stn_x_total > pn_x_total * 2,
        "ScreenToNormal around horizontal axis=(1,0,0) must face the camera rather than edge-on: stn={stn_x_total} pn={pn_x_total}"
    );
}

/// The definition of an effect of four particles that nothing draws.
fn four_particles() -> std::sync::Arc<gemdota2_particles::bridge::SystemDefinition> {
    use gemdota2_particles::bridge::{self, AssetId, AssetKind, Decoded, Resources};
    struct SyntheticFx(heatel::particle::System);
    impl Resources for SyntheticFx {
        fn system(&self, _path: &str) -> Result<Decoded, String> {
            Ok(Decoded::from(self.0.clone()))
        }
        fn resolve(&self, _kind: AssetKind, _path: &str) -> Option<AssetId> {
            None
        }
    }

    let sys = heatel::particle::System::from_document(&heatel::kv3::Document {
        format: [0; 16],
        root: heatel::kv3::Object::from([
            ("m_nMaxParticles", heatel::kv3::Value::Int(16)),
            ("m_nInitialParticles", heatel::kv3::Value::Int(4)),
        ])
        .into(),
    })
    .expect("synthetic particle system");
    let effect =
        bridge::compile("synthetic.vpcf", &SyntheticFx(sys)).expect("compile synthetic system");
    effect.definition
}

/// An engine that is new, as after a device was lost, would have it begin once more, and nobody would
/// ever tell it to end.
#[test]
fn what_was_let_go_is_over_for_an_engine_that_never_knew_it() {
    use gemdota2_particles::{Action, ControlPoints, Cue, EffectId, GameTime as FxTime, Start};

    let (_gpu, device, queue) = device_and_queue();
    let rd = RenderDevice::new(device, queue);
    let definition = four_particles();
    let points = ControlPoints::default();
    let [known, strange, told] = [1, 2, 3].map(|id| EffectId::new(id).unwrap());
    let effect = |id, is_let_go| LiveEffectInput {
        start: Start {
            at: FxTime::from_micros(0),
            id,
            variation: 0,
            held: true,
        },
        definition: std::sync::Arc::clone(&definition),
        launch: None,
        points: &points,
        sprites: &[],
        is_let_go,
    };
    let mut engine = LiveParticleEngine::default();
    let mut finished = |micros, effects: &[LiveEffectInput<'_>], actions: &[_]| {
        let at = GameTime::from_micros(micros);
        let outcome = engine.dispatch(&rd, at, effects, actions, u64::MAX);
        outcome.expect("dispatch").finished
    };
    assert_eq!(finished(10_000, &[effect(known, false)], &[]), []);
    let all = [known, strange, told].map(|id| effect(id, true));
    let release = Cue {
        effect: told,
        action: Action::Release,
        at: FxTime::from_micros(20_000),
    };
    assert_eq!(
        finished(20_000, &all, &[release]),
        [strange],
        "one it has goes on to fade, and one that is told only now begins and fades"
    );
}

#[test]
fn particle_eval_pipeline_is_cached_on_render_device_and_particle_pools_respect_max_bytes() {
    use gemdota2_draw::{ParticleRow, SpriteDraw};
    use gemdota2_particles::{ControlPoints, EffectId, GameTime as FxTime, Start};
    use std::sync::Arc;

    let (_gpu, device, queue) = device_and_queue();
    let rd = RenderDevice::new(device.clone(), queue.clone());
    assert_eq!(rd.particle_eval_pipeline_compiles(), 0);

    let def = four_particles();
    let points = ControlPoints::default();
    let input = LiveEffectInput {
        start: Start {
            at: FxTime::from_micros(0),
            id: EffectId::new(1).unwrap(),
            variation: 0,
            held: false,
        },
        definition: Arc::clone(&def),
        launch: None,
        points: &points,
        sprites: &[],
        is_let_go: false,
    };

    // Two distinct LiveParticleEngines sharing one RenderDevice compile evaluate.wgsl ONCE.
    let mut engine_a = LiveParticleEngine::default();
    engine_a
        .dispatch(&rd, GameTime::from_micros(100_000), &[input], &[], u64::MAX)
        .unwrap();
    assert_eq!(rd.particle_eval_pipeline_compiles(), 1);
    assert!(engine_a.storage_bytes() > 0);

    let input_b = LiveEffectInput {
        start: Start {
            at: FxTime::from_micros(0),
            id: EffectId::new(2).unwrap(),
            variation: 0,
            held: false,
        },
        definition: Arc::clone(&def),
        launch: None,
        points: &points,
        sprites: &[],
        is_let_go: false,
    };
    let mut engine_b = LiveParticleEngine::default();
    engine_b
        .dispatch(
            &rd,
            GameTime::from_micros(100_000),
            &[input_b],
            &[],
            u64::MAX,
        )
        .unwrap();
    assert_eq!(
        rd.particle_eval_pipeline_compiles(),
        1,
        "second LiveParticleEngine on same RenderDevice must reuse cached evaluate.wgsl pipeline"
    );

    // Budget enforcement on LiveParticleEngine: tiny ceiling rejects initial allocation cleanly.
    let mut tight_engine = LiveParticleEngine::default();
    let input_tight = LiveEffectInput {
        start: Start {
            at: FxTime::from_micros(0),
            id: EffectId::new(3).unwrap(),
            variation: 0,
            held: false,
        },
        definition: def,
        launch: None,
        points: &points,
        sprites: &[],
        is_let_go: false,
    };
    assert_eq!(
        tight_engine
            .dispatch(
                &rd,
                GameTime::from_micros(100_000),
                &[input_tight],
                &[],
                1024
            )
            .err(),
        Some(Error::Limit("GPU particle storage"))
    );

    // Budget enforcement & resident_bytes accounting on OffscreenParticlePool + external evaluator bytes.
    let size = [16, 16];
    let base_cfg = gpu::config(size, Batching::Direct);
    let output = gpu::output(&device, base_cfg);
    let target = output.create_view(&Default::default());
    let epoch = Epoch::new(10);
    let atlas_data = [255u8; 1];
    let dummy_rgba = [0u8; 4];
    let overlay_pages = [
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::R8Unorm,
            data: &atlas_data,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_rgba,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_rgba,
        },
    ];
    let scene = Scene {
        first_sequence: 0,
        epoch,
        pages: &[white()],
        materials: &[],
        models: &[],
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &overlay_pages,
            capacity: 4,
        }),
    };
    let probe = Renderer::new(&device, &queue, base_cfg, &scene).unwrap();
    let baseline = probe.resident_bytes();
    // Allow just enough headroom for one 64-particle pool (~10 KiB) + one 32 B slot, not a 1024-particle pool.
    let tight_cfg = Config {
        max_bytes: baseline + 32 * 1024,
        ..base_cfg
    };
    let mut renderer = Renderer::new(&device, &queue, tight_cfg, &scene).unwrap();
    let plan = OffscreenPlan {
        scene_atlas_size: None,
        blur: None,
        scene_panels: Vec::new(),
        particle_scenes: vec![OffscreenParticleScene {
            atlas_rect: [0, 0, 16, 16],
            view: camera(),
            clear_color: [0.0; 4],
        }],
    };
    let make_row = || ParticleRow {
        id: [1, 0],
        parent: [0, 0],
        position: [0.0, 0.0, 0.5],
        radius: 0.25,
        previous: [0.0, 0.0, 0.5],
        trail_length: 0.0,
        velocity: [0.0; 3],
        age: 0.0,
        color: [1.0, 0.0, 0.0],
        alpha: 1.0,
        normal: [0.0, 0.0, 1.0],
        alpha2: 1.0,
        rotation: 0.0,
        roll_speed: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        sequence: 0,
        second_sequence: 0.0,
        lifetime: 1.0,
    };
    renderer.set_offscreen(plan.clone());
    renderer.set_offscreen_particles(vec![OffscreenParticleBatch {
        rows: vec![make_row()],
        draws: vec![SpriteDraw {
            page: PageId::new(0),
            count: 1,
            blend: Blend::Alpha,
            orientation: SpriteOrientation::Screen,
            uv: [0.0, 0.0, 1.0, 1.0],
            ..Default::default()
        }],
    }]);
    renderer.draw(camera(), &target).unwrap();
    let after_small = renderer.resident_bytes();
    assert!(
        after_small > baseline,
        "OffscreenParticlePool buffers must be charged to resident_bytes (before={baseline}, after={after_small})"
    );
    // Charging external evaluator bytes past max_bytes must fail cleanly.
    assert_eq!(
        renderer.set_external_particle_bytes(64 * 1024),
        Err(Error::Limit("GPU particle storage"))
    );
    // Growing OffscreenParticlePool beyond max_bytes must skip ONLY the over-budget panel,
    // increment particle_budget_drops, keep resident_bytes within max_bytes, and still render the frame!
    renderer.set_offscreen(plan.clone());
    renderer.set_offscreen_particles(vec![OffscreenParticleBatch {
        rows: vec![make_row(); 1024],
        draws: vec![SpriteDraw {
            page: PageId::new(0),
            count: 1024,
            blend: Blend::Alpha,
            orientation: SpriteOrientation::Screen,
            uv: [0.0, 0.0, 1.0, 1.0],
            ..Default::default()
        }],
    }]);
    renderer
        .draw(camera(), &target)
        .expect("over-budget offscreen particle panel must drop cleanly without losing the frame");
    assert_eq!(renderer.particle_budget_drops(), 1);
    assert!(
        renderer.resident_bytes() <= renderer.max_bytes(),
        "resident_bytes {} must never exceed max_bytes {}",
        renderer.resident_bytes(),
        renderer.max_bytes()
    );
    // Subsequent affordable batch renders cleanly without additional budget drops.
    renderer.set_offscreen(plan);
    renderer.set_offscreen_particles(vec![OffscreenParticleBatch {
        rows: vec![make_row()],
        draws: vec![SpriteDraw {
            page: PageId::new(0),
            count: 1,
            blend: Blend::Alpha,
            orientation: SpriteOrientation::Screen,
            uv: [0.0, 0.0, 1.0, 1.0],
            ..Default::default()
        }],
    }]);
    renderer
        .draw(camera(), &target)
        .expect("recovery frame after particle budget drop must render cleanly");
    assert_eq!(renderer.particle_budget_drops(), 1);
}

#[test]
fn transparent_scene_portrait_preserves_single_alpha_without_double_premultiplication() {
    use gemdota2_draw::SCENE_PANEL_ATLAS_SIZE;

    let (_gpu, device, queue) = device_and_queue();
    let size = [32, 32];
    let config = gpu::config(size, Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let epoch = Epoch::new(10);

    // Small translucent red quad covering only the center quarter of the portrait (`[-0.5, 0.5]`),
    // leaving a transparent margin around it.
    let v = |x: i32, y: i32| Vertex {
        position: [x * (UNIT / 2), y * (UNIT / 2), UNIT / 2],
        normal: [0., 0., 1.],
        tangent: [1., 0., 0., 1.],
        uv: [0.5; 2],
        joints: [0; 8],
        weights: [0; 8],
        blend: [1., 0., 0., 0.],
        softness: [0.5; 4],
        paint: [1.; 4],
        face: 0,
    };
    let vertices = [v(-1, -1), v(1, -1), v(1, 1), v(-1, 1)];
    let part = Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    };
    let model = Model {
        capacity: 1,
        bones: 0,
        faces: 0,
        parts: &[part],
    };
    let mut mat = unlit(0);
    mat.blend = Blend::Alpha;
    mat.tint = [1.0, 0.0, 0.0, 0.5];
    mat.double_sided = true;

    let atlas_data = [255u8; 1];
    let dummy_rgba = [0u8; 4];
    let overlay_pages = [
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::R8Unorm,
            data: &atlas_data,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_rgba,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_rgba,
        },
    ];
    let scene = Scene {
        first_sequence: 0,
        epoch,
        pages: &[white()],
        materials: &[mat],
        models: &[model],
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &overlay_pages,
            capacity: 4,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let q6 = |px: i32| px * 64;
    let corners = [
        [0, 0],
        [q6(size[0] as i32), 0],
        [q6(size[0] as i32), q6(size[1] as i32)],
        [0, q6(size[1] as i32)],
    ];
    let clip = [0, 0, q6(size[0] as i32), q6(size[1] as i32)];
    let atlas = SCENE_PANEL_ATLAS_SIZE;
    let bg_quad = Quad {
        corners,
        clip,
        uv: [0.0, 0.0, 1.0, 1.0],
        tint: [0.0, 0.0, 1.0, 1.0],
        mask: true,
        ..Quad::default()
    };
    let portrait_quad = Quad {
        corners,
        clip,
        uv: [0.0, 0.0, 32.0 / atlas[0] as f32, 32.0 / atlas[1] as f32],
        tint: [1.0; 4],
        filters: [1.0, 1.0, 1.4],
        page: Some(OverlayPageId::SCENE_PORTRAIT),
        ..Quad::default()
    };
    let off_id = id(0, 1);
    apply(
        &mut renderer,
        0,
        &[
            fog(&[255]),
            Delta::Spawn(off_id, instance(0), &[]),
            Delta::Offscreen(off_id, true),
            Delta::Quads {
                first: QuadIndex::new(0),
                items: &[bg_quad, portrait_quad],
            },
        ],
    )
    .unwrap();
    renderer.set_offscreen(OffscreenPlan {
        scene_atlas_size: None,
        blur: None,
        scene_panels: vec![OffscreenScenePanel {
            atlas_rect: [0, 0, 32, 32],
            view: camera(),
            instances: vec![off_id],
            static_slot_ranges: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 0.0],
            smooth_edges: true,
            effect: OffscreenParticleBatch::default(),
        }],
        particle_scenes: Vec::new(),
    });
    renderer.draw(camera(), &target).unwrap();
    let snap = pollster::block_on(renderer.snapshot(&output)).unwrap();

    // Margin pixel (2, 2) is transparent in SCENE_PORTRAIT: must remain pure blue even with contrast=1.4!
    let margin = &snap.color[4 * (2 * 32 + 2)..][..4];
    assert_eq!(
        margin,
        &[0, 0, 255, 255],
        "transparent SCENE_PORTRAIT margin must not glow under contrast filter, got {margin:?}"
    );
    // Center pixel (16, 16) composites 50%-alpha red (with contrast=1.4 around mid=0.25) over solid
    // blue in linear-blended Rgba8UnormSrgb: linear blue = 0.5 => sRGB 188 (double-premul alpha^2
    // would give blue ~224 / red ~137), contrasted premul red => sRGB ~213.
    let center = &snap.color[4 * (16 * 32 + 16)..][..4];
    assert!(
        (208..=218).contains(&center[0]) && (185..=191).contains(&center[2]),
        "50%-alpha transparent SCENE_PORTRAIT must composite with single alpha (~213 red / ~188 blue in sRGB), not alpha^2: got {center:?}"
    );
}

/// The 32 x 32 pixels of a portrait with nothing but a backdrop.
fn draw_backdrop(pages: &[Page<'_>], background: OffscreenPortraitBg) -> Vec<u8> {
    use gemdota2_draw::SCENE_PANEL_ATLAS_SIZE;

    let (_gpu, device, queue) = device_and_queue();
    let size = [32, 32];
    let config = gpu::config(size, Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let glyphs = Page {
        format: PageFormat::R8Unorm,
        data: &[255],
        ..white()
    };
    let scene = Scene {
        first_sequence: 0,
        epoch: Epoch::new(10),
        pages,
        materials: &[unlit(0)],
        models: &[],
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &[glyphs, white(), white()],
            capacity: 1,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let side = 32 * 64;
    let portrait = Quad {
        corners: [[0, 0], [side, 0], [side, side], [0, side]],
        clip: [0, 0, side, side],
        uv: {
            let [width, height] = SCENE_PANEL_ATLAS_SIZE.map(|side| 32.0 / side as f32);
            [0.0, 0.0, width, height]
        },
        tint: [1.0; 4],
        page: Some(OverlayPageId::SCENE_PORTRAIT),
        ..Quad::default()
    };
    let quads = Delta::Quads {
        first: QuadIndex::new(0),
        items: &[portrait],
    };
    apply(&mut renderer, 0, &[fog(&[255]), quads]).unwrap();
    renderer.set_offscreen(OffscreenPlan {
        scene_panels: vec![OffscreenScenePanel {
            atlas_rect: [0, 0, 32, 32],
            view: View {
                exposure: 1.5,
                ..camera()
            },
            instances: Vec::new(),
            static_slot_ranges: Vec::new(),
            clear_color: [0.0; 4],
            smooth_edges: true,
            effect: OffscreenParticleBatch::default(),
        }],
        ..OffscreenPlan::default()
    });
    renderer.set_offscreen_backgrounds(vec![Some(background)]);
    renderer.draw(camera(), &target).unwrap();
    pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color
}

fn backdrop_layer(page: u32) -> OffscreenBackdropLayer {
    OffscreenBackdropLayer {
        page: PageId::new(page),
        ycocg: false,
        scale: [1.0; 2],
        offset: [0.0; 2],
    }
}

#[test]
fn a_backdrop_blends_its_tints_over_two_triangles_from_the_bottom_left_corner_on() {
    let background = OffscreenPortraitBg {
        layer: backdrop_layer(0),
        second: None,
        tints: [[1.0, 0.5, 0.0], [0.0, 1.0, 0.5], [0.5, 0.0, 1.0], [1.0; 3]],
        intensity: 1.0,
    };
    let picture = draw_backdrop(&[white()], background);

    // Worked out by hand from the tints in linear light. Blended between all four corners, the
    // middle would be a grey of 196 and more.
    let expected = [
        ("bottom left", [0, 31], [254, 127, 34]),
        ("top left", [0, 0], [38, 252, 130]),
        ("top right", [31, 0], [131, 11, 253]),
        ("bottom right", [31, 31], [254, 252, 253]),
        ("above the middle", [15, 15], [202, 103, 186]),
        ("below the middle", [16, 16], [206, 103, 190]),
        ("in the upper triangle", [8, 8], [154, 192, 163]),
        ("in the lower triangle", [24, 24], [233, 201, 227]),
    ];
    for (place, [x, y], expected) in expected {
        let drawn = &picture[4 * (y * 32 + x)..][..3];
        let is_near = drawn.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2);
        assert!(is_near, "{place}: {drawn:?} is not {expected:?}");
    }
}

#[test]
fn the_second_texture_of_a_backdrop_darkens_the_first_where_its_scale_and_offset_put_it() {
    // Half as bright as white in linear light.
    let grey = Page {
        data: &[188, 188, 188, 255],
        ..white()
    };
    // Its left half is orange and its right half black.
    let halves = Page {
        size: [4, 1],
        display: [4, 1],
        data: &[
            255, 188, 0, 255, 255, 188, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255,
        ],
        ..white()
    };
    // The middle of each quarter of the width.
    let row = |scale, offset| {
        let picture = draw_backdrop(
            &[grey, halves],
            OffscreenPortraitBg {
                layer: backdrop_layer(0),
                second: Some(OffscreenBackdropLayer {
                    scale,
                    offset,
                    ..backdrop_layer(1)
                }),
                tints: [[1.0; 3]; 4],
                intensity: 1.0,
            },
        );
        [4, 12, 20, 28].map(|x| {
            let pixel = &picture[4 * (16 * 32 + x)..][..3];
            [pixel[0], pixel[1], pixel[2]]
        })
    };
    let is_near = |drawn: [u8; 3], expected: [u8; 3]| {
        drawn.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 3)
    };
    // Half and a quarter of the light.
    let (orange, black) = ([188, 137, 0], [0; 3]);
    let twice = row([2.0, 1.0], [0.0; 2]);
    for (drawn, expected) in twice.into_iter().zip([orange, black, orange, black]) {
        assert!(is_near(drawn, expected), "twice as small: {twice:?}");
    }
    let moved = row([2.0, 1.0], [0.5, 0.0]);
    for (drawn, expected) in moved.into_iter().zip([black, orange, black, orange]) {
        assert!(is_near(drawn, expected), "moved by half of it: {moved:?}");
    }
}

/// The red of every pixel of a scene panel which shows a white body with a slanted edge on black.
fn draw_slanted_body(smooth_edges: bool) -> Vec<u8> {
    use gemdota2_draw::SCENE_PANEL_ATLAS_SIZE;

    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([32, 32], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let glyphs = Page {
        format: PageFormat::R8Unorm,
        data: &[255],
        ..white()
    };
    let vertices = [[-1, -1], [1, -1], [1, 0]].map(vertex);
    let parts = [Part {
        vertices: &vertices,
        indices: &[0, 1, 2],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    }];
    let scene = Scene {
        first_sequence: 0,
        epoch: Epoch::new(10),
        pages: &[white()],
        materials: &[unlit(0)],
        models: &[static_model(&parts)],
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &[glyphs, white(), white()],
            capacity: 1,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let side = 32 * 64;
    let [width, height] = SCENE_PANEL_ATLAS_SIZE.map(|side| 32.0 / side as f32);
    let portrait = Quad {
        corners: [[0, 0], [side, 0], [side, side], [0, side]],
        clip: [0, 0, side, side],
        uv: [0.0, 0.0, width, height],
        tint: [1.0; 4],
        page: Some(OverlayPageId::SCENE_PORTRAIT),
        ..Quad::default()
    };
    let body = id(0, 1);
    let changes = [
        fog(&[255]),
        Delta::Spawn(body, instance(0), &[Bone::IDENTITY]),
        Delta::Offscreen(body, true),
        Delta::Quads {
            first: QuadIndex::new(0),
            items: &[portrait],
        },
    ];
    apply(&mut renderer, 0, &changes).unwrap();
    renderer.set_offscreen(OffscreenPlan {
        scene_panels: vec![OffscreenScenePanel {
            atlas_rect: [0, 0, 32, 32],
            view: camera(),
            instances: vec![body],
            static_slot_ranges: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
            smooth_edges,
            effect: OffscreenParticleBatch::default(),
        }],
        ..OffscreenPlan::default()
    });
    renderer.draw(camera(), &target).unwrap();
    let picture = pollster::block_on(renderer.snapshot(&output)).unwrap();
    picture.color.chunks(4).map(|pixel| pixel[0]).collect()
}

#[test]
fn a_scene_panel_smooths_the_edges_of_its_bodies_only_where_it_is_asked_to() {
    let [hard, smooth] = [false, true].map(draw_slanted_body);
    let white = *hard.iter().max().unwrap();
    assert!(white > 200, "the body is drawn: {white}");
    let between = |picture: &[u8]| {
        let grey = picture.iter().filter(|red| (1..white).contains(red));
        grey.count()
    };
    assert_eq!(between(&hard), 0, "hard edges have two colours only");
    // The edge crosses the 32 columns of the panel.
    let softened = between(&smooth);
    assert!(softened >= 32, "{softened} pixels along the edge are mixed");
    // Away from the edge nothing changes.
    let moved = hard.iter().zip(&smooth).filter(|(a, b)| a != b);
    assert_eq!(moved.count(), softened);
}

#[test]
fn opaque_faded_scene_portrait_contrast_preserves_midpoint_from_base_alpha() {
    use gemdota2_draw::SCENE_PANEL_ATLAS_SIZE;

    let (_gpu, device, queue) = device_and_queue();
    let size = [32, 32];
    let config = gpu::config(size, Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let epoch = Epoch::new(10);

    let v = |x: i32, y: i32| Vertex {
        position: [x * UNIT, y * UNIT, UNIT / 2],
        normal: [0., 0., 1.],
        tangent: [1., 0., 0., 1.],
        uv: [0.5; 2],
        joints: [0; 8],
        weights: [0; 8],
        blend: [1., 0., 0., 0.],
        softness: [0.5; 4],
        paint: [1.; 4],
        face: 0,
    };
    let vertices = [v(-1, -1), v(1, -1), v(1, 1), v(-1, 1)];
    let part = Part {
        vertices: &vertices,
        indices: &[0, 1, 2, 0, 2, 3],
        material: MaterialId::new(0),
        near: 0,
        far: None,
    };
    let model = Model {
        capacity: 1,
        bones: 0,
        faces: 0,
        parts: &[part],
    };
    // Opaque mid-dark gray (below 0.5 linear) so contrast=1.4 pulls brightness DOWN around mid=0.5,
    // whereas buggy `0.5 * color.a` at tint.a=0.5 would collapse mid to 0.25 and brighten the portrait.
    let mut mat = unlit(0);
    mat.tint = [0.25, 0.25, 0.25, 1.0];
    mat.double_sided = true;

    let atlas_data = [255u8; 1];
    let dummy_rgba = [0u8; 4];
    let overlay_pages = [
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::R8Unorm,
            data: &atlas_data,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_rgba,
        },
        Page {
            size: [1, 1],
            display: [1, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &dummy_rgba,
        },
    ];
    let scene = Scene {
        first_sequence: 0,
        epoch,
        pages: &[white()],
        materials: &[mat],
        models: &[model],
        fog_size: [1, 1],
        overlay: Some(Overlay {
            pages: &overlay_pages,
            capacity: 4,
        }),
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let q6 = |px: i32| px * 64;
    let corners = [
        [0, 0],
        [q6(size[0] as i32), 0],
        [q6(size[0] as i32), q6(size[1] as i32)],
        [0, q6(size[1] as i32)],
    ];
    let clip = [0, 0, q6(size[0] as i32), q6(size[1] as i32)];
    let atlas = SCENE_PANEL_ATLAS_SIZE;
    let bg_quad = Quad {
        corners,
        clip,
        uv: [0.0, 0.0, 1.0, 1.0],
        tint: [0.0, 0.0, 0.0, 1.0],
        mask: true,
        ..Quad::default()
    };
    let off_id = id(0, 1);
    let mut render_with_tint_alpha = |seq: u64, tint_a: f32| -> [u8; 4] {
        let portrait_quad = Quad {
            corners,
            clip,
            uv: [0.0, 0.0, 32.0 / atlas[0] as f32, 32.0 / atlas[1] as f32],
            tint: [1.0, 1.0, 1.0, tint_a],
            filters: [1.0, 1.0, 1.4],
            page: Some(OverlayPageId::SCENE_PORTRAIT),
            ..Quad::default()
        };
        let mut deltas = Vec::new();
        if seq == 0 {
            deltas.push(fog(&[255]));
            deltas.push(Delta::Spawn(off_id, instance(0), &[]));
            deltas.push(Delta::Offscreen(off_id, true));
        }
        let items = [bg_quad, portrait_quad];
        deltas.push(Delta::Quads {
            first: QuadIndex::new(0),
            items: &items,
        });
        apply(&mut renderer, seq, &deltas).unwrap();
        renderer.set_offscreen(OffscreenPlan {
            scene_atlas_size: None,
            blur: None,
            scene_panels: vec![OffscreenScenePanel {
                atlas_rect: [0, 0, 32, 32],
                view: camera(),
                instances: vec![off_id],
                static_slot_ranges: Vec::new(),
                clear_color: [0.0, 0.0, 0.0, 0.0],
                smooth_edges: true,
                effect: OffscreenParticleBatch::default(),
            }],
            particle_scenes: Vec::new(),
        });
        renderer.draw(camera(), &target).unwrap();
        let snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
        snap.color[4 * (16 * 32 + 16)..][..4].try_into().unwrap()
    };

    let unfaded = render_with_tint_alpha(0, 1.0);
    let faded = render_with_tint_alpha(1, 0.5);
    // In linear-blended Rgba8UnormSrgb over black, 50% fade of an opaque portrait must halve the
    // LINEAR channel value: sRGB_to_linear(unfaded) * 0.5 -> linear_to_sRGB (~73 for unfaded=102).
    // Buggy `mid = 0.5 * color.a` collapses mid to 0.25 at tint.a=0.5, brightening faded to ~99!
    let srgb_to_linear = |v: u8| -> f32 {
        let s = f32::from(v) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            libm::powf((s + 0.055) / 1.055, 2.4)
        }
    };
    let linear_to_srgb = |l: f32| -> u8 {
        let s = if l <= 0.0031308 {
            l * 12.92
        } else {
            1.055 * libm::powf(l, 1.0 / 2.4) - 0.055
        };
        (s.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    let expected_faded = linear_to_srgb(srgb_to_linear(unfaded[0]) * 0.5);
    assert!(
        faded[0].abs_diff(expected_faded) <= 1,
        "faded opaque portrait contrast must keep mid=0.5*base_color.a (unfaded={unfaded:?}, faded={faded:?}, expected~{expected_faded})"
    );
}

pub(crate) fn flat_quad(x0: f32, x1: f32, y0: f32, y1: f32, z: f32) -> [Vertex; 4] {
    let q = |v: f32| (v * UNIT as f32).round() as i32;
    let mk = |x: f32, y: f32| Vertex {
        position: [q(x), q(y), q(z)],
        normal: [0.0, 0.0, 1.0],
        tangent: [1.0, 0.0, 0.0, 1.0],
        uv: [0.5, 0.5],
        joints: [0; 8],
        weights: [4096; 8],
        blend: [1.0, 0.0, 0.0, 0.0],
        softness: [0.5; 4],
        paint: [1.0; 4],
        face: 0,
    };
    [mk(x0, y0), mk(x1, y0), mk(x1, y1), mk(x0, y1)]
}

const QUAD_INDICES: [u32; 6] = [0, 1, 2, 0, 2, 3];

fn pixel_page(format: PageFormat, data: &'static [u8]) -> Page<'static> {
    Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format,
        data,
    }
}

fn flat_normal_page() -> Page<'static> {
    pixel_page(PageFormat::Rgba8Unorm, &[128, 128, 255, 128])
}

pub(crate) fn quad_part<'a>(material: u32, vertices: &'a [Vertex]) -> [Part<'a>; 1] {
    [Part {
        material: MaterialId::new(material),
        vertices,
        indices: &QUAD_INDICES,
        near: 0,
        far: None,
    }]
}

fn static_model<'a>(parts: &'a [Part<'a>]) -> Model<'a> {
    Model {
        capacity: 1,
        bones: 1,
        faces: 0,
        parts,
    }
}

fn simple_scene<'a>(
    pages: &'a [Page<'a>],
    materials: &'a [Material],
    models: &'a [Model<'a>],
) -> Scene<'a> {
    Scene {
        first_sequence: 0,
        epoch: Epoch::new(10),
        pages,
        materials,
        models,
        fog_size: [1, 1],
        overlay: None,
    }
}

fn base_water() -> Water {
    Water {
        shade_fog: false,
        shadow_factor: 0.0,
        time_scale: 0.0,
        flow_exponent: 1.0,
        world_scale: 1.0,
        reflection_tint: [1.0, 1.0, 1.0],
        glint: [0.0, 0.0, -1.0, 1.0],
        normal_scale: 500.0,
        interval: 1.0,
        scroll: 0.0,
        bump: 0.0,
        noise_scale: 0.001,
        noise_strength: 0.0,
        reflectance: 0.0,
        reflection: [0.0; 4],
        refraction: [1.0, 1.0, 1.0, 0.0],
        fog: [0.0, 0.0, 0.0, 1000.0],
        fresnel: false,
        force_fog_override: false,
        fog_override_min: 0.0,
        fog_override_max: 0.0,
    }
}

fn water_material(page: u32, water: Water) -> Material {
    let img = Image {
        page: PageId::new(page),
        layer: 0,
    };
    Material {
        surface: Surface::Water,
        blend: Blend::Opaque,
        casts_shadow: false,
        color: img,
        normal: Some((img, NormalPacking::AlphaGreen)),
        masks: [Some(img), None],
        water: Some(water),
        ..unlit(0)
    }
}

fn uv_vertex(x: i32, y: i32, uv: [f32; 2]) -> Vertex {
    Vertex {
        position: [x * UNIT, y * UNIT, 0],
        normal: [0.0, 0.0, 1.0],
        tangent: [1.0, 0.0, 0.0, 1.0],
        uv,
        joints: [0; 8],
        weights: [0; 8],
        blend: [0.0, 0.0, 0.0, 0.0],
        softness: [0.5; 4],
        paint: [1.0; 4],
        face: 0,
    }
}

#[test]
fn water_riverbed_and_dry_bank_share_single_fow_ratio_without_double_fow() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let pages = [white(), flat_normal_page()];
    let bed_mat = Material {
        surface: Surface::GlobalLit,
        tint: [0.8, 0.6, 0.4, 1.0],
        ..unlit(0)
    };
    let water_mat = water_material(
        1,
        Water {
            reflection_tint: [0.0; 3],
            ..base_water()
        },
    );
    let bed_verts = flat_quad(-1.0, 1.0, -1.0, 1.0, 0.6);
    let water_verts = flat_quad(-1.0, 0.0, -1.0, 1.0, 0.4);
    let p0 = quad_part(0, &bed_verts);
    let p1 = quad_part(1, &water_verts);
    let models = [static_model(&p0), static_model(&p1)];
    let materials = [bed_mat, water_mat];
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let bed_id = InstanceId {
        model: ModelId::new(0),
        slot: 0,
        generation: 1,
    };
    let water_id = InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation: 1,
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(bed_id, instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(water_id, instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    let mut view = camera();
    view.fog_light = 1.0 / 2.7;
    view.environment = Some(Environment {
        veil_tint: [0.02, 0.04, 0.08],
        fog_start: 100.0,
        fog_end: 200.0,
        fog_exponent: 2.0,
        ..Environment::default()
    });
    renderer.draw(view, &target).unwrap();
    let lit_snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let lit_water = &lit_snap.color[4 * (8 * 16 + 4)..][..3];
    let lit_bank = &lit_snap.color[4 * (8 * 16 + 12)..][..3];
    assert!(
        lit_water
            .iter()
            .zip(lit_bank)
            .all(|(a, b)| a.abs_diff(*b) <= 1),
        "clear water and dry bank must match when visible: water={lit_water:?} bank={lit_bank:?}"
    );

    apply(&mut renderer, 1, &[fog(&[0])]).unwrap();
    renderer.draw(view, &target).unwrap();
    let fow_snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let fow_water = &fow_snap.color[4 * (8 * 16 + 4)..][..3];
    let fow_bank = &fow_snap.color[4 * (8 * 16 + 12)..][..3];
    assert!(
        fow_water[0] + 20 < lit_water[0],
        "FoW must darken riverbed: lit={lit_water:?} fow={fow_water:?}"
    );
    assert!(
        fow_water
            .iter()
            .zip(fow_bank)
            .all(|(a, b)| a.abs_diff(*b) <= 1),
        "riverbed under water must have identical single FoW ratio as adjacent dry bank (zero double-FoW): water={fow_water:?} bank={fow_bank:?}"
    );
}

/// Build 7029 takes the water's finished colour for the colour of its surface when it lights it: a
/// missile casts a pool of its light on the river it flies over.
#[test]
fn a_point_light_brightens_the_water_below_it_by_the_waters_own_colour() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let pages = [white(), flat_normal_page()];
    let [bed, water] = [0.2, 0.4].map(|z| flat_quad(-1.0, 1.0, -1.0, 1.0, z));
    let [bed, water] = [quad_part(0, &bed), quad_part(1, &water)];
    let models = [static_model(&bed), static_model(&water)];
    let mut from_above = camera();
    from_above.eye = [0, 0, 1000 * UNIT];
    from_above.view_projection[2][2] = -0.5;
    from_above.view_projection[3][2] = 0.5;
    let shown = |[r, g, b]: [f32; 3], light: Option<([f32; 3], f32)>| {
        let murky = Water {
            reflection_tint: [0.0; 3],
            fog: [r, g, b, 1e-3],
            ..base_water()
        };
        let materials = [unlit(0), water_material(1, murky)];
        let scene = simple_scene(&pages, &materials, &models);
        let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
        let [bed, water] = [0, 1].map(|model| InstanceId {
            model: ModelId::new(model),
            slot: 0,
            generation: 1,
        });
        let changes = [
            Delta::Spawn(bed, instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(water, instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ];
        apply(&mut renderer, 0, &changes).unwrap();
        let lights: Vec<_> = light
            .into_iter()
            .map(|(color, z)| PointLightDraw {
                id: 0,
                origin: [0.0, 0.0, z],
                color,
                radius: 10.0,
                start_falloff: 0.5,
            })
            .collect();
        renderer.set_point_lights(&lights).unwrap();
        renderer.draw(from_above, &target).unwrap();
        let picture = pollster::block_on(renderer.snapshot(&output)).unwrap();
        let middle = 4 * (8 * 16 + 8);
        [0, 1, 2].map(|channel| picture.color[middle + channel])
    };
    let red = [1.5, 0.0, 0.0];
    let grey = [0.2; 3];
    let [over, under] = [0.9, -0.1].map(|z| shown(grey, Some((red, z))));
    let [unlit, expected] = [grey, [0.5, 0.2, 0.2]].map(|color| shown(color, None));
    assert!(expected[0] > unlit[0] + 40, "{expected:?}, {unlit:?}");
    assert!(
        over.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1),
        "lit {over:?}, expected {expected:?}"
    );
    assert_eq!(under, unlit);
}

/// A match loads behind the screen still shown: its models are in the tables before any is drawn.
#[test]
fn models_admitted_behind_a_held_screen_leave_its_picture_and_the_tables_whole() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let quad = flat_quad(-0.5, 0.5, -0.5, 0.5, 0.5);
    let quad = quad_part(0, &quad);
    let models = [static_model(&quad)];
    let pages = [white()];
    let materials = [unlit(0)];
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let held = [
        Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]),
        fog(&[255]),
    ];
    apply(&mut renderer, 0, &held).unwrap();
    let shown = |renderer: &mut Renderer| {
        renderer.draw(camera(), &target).unwrap();
        pollster::block_on(renderer.snapshot(&output)).unwrap()
    };
    let before = shown(&mut renderer);

    let crowd = Model {
        capacity: 64,
        bones: 100,
        faces: 0,
        parts: &quad,
    };
    let key = ResidencyKey::from_tagged(b"test.mdl", b"crowd");
    renderer.admit_model(key, &crowd).unwrap();
    renderer.sync_slots().unwrap();
    let after = shown(&mut renderer);

    assert!(before.color.iter().any(|&channel| channel > 200));
    assert_eq!(after.color, before.color);
    assert_eq!(after.palettes.len(), before.palettes.len() + 64 * 100);
    assert_eq!(after.palettes[0], before.palettes[0]);
}

#[test]
fn night_height_fog_uses_exclusion_circle_and_patterned_mist() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([32, 8], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let pages = [
        white(),
        pixel_page(PageFormat::Rgba8Unorm, &[128, 128, 128, 255]),
        pixel_page(PageFormat::Rgba8Unorm, &[0, 0, 0, 255]),
    ];
    let mat = Material {
        surface: Surface::GlobalLit,
        tint: [0.15, 0.15, 0.15, 1.0],
        ..unlit(0)
    };
    // Left edge (x in [-2400,-1200], z=0), center inside 1024 exclusion circle (x in [-1200,1200], z=0),
    // and right high cliff edge (x in [1200,2400], z=480).
    let low_verts = flat_quad(-2400.0, 1200.0, -200.0, 200.0, 0.0);
    let high_verts = flat_quad(1200.0, 2400.0, -200.0, 200.0, 480.0);
    let p0 = quad_part(0, &low_verts);
    let p1 = quad_part(0, &high_verts);
    let models = [static_model(&p0), static_model(&p1)];
    let materials = [mat];
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    renderer
        .set_world_atmosphere_textures(Some(PageId::new(1)), None, None, None, None)
        .unwrap();
    let wide_inst = Instance {
        radius: 4000,
        ..instance(0)
    };
    let low_id = InstanceId {
        model: ModelId::new(0),
        slot: 0,
        generation: 1,
    };
    let high_id = InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation: 1,
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(low_id, wide_inst, &[Bone::IDENTITY]),
            Delta::Spawn(high_id, wide_inst, &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();

    // Ortho mapping x in [-2400,2400] -> [-1,1], y in [-200,200] -> [-1,1], z in [-100,900] -> [1,0].
    let ortho = [
        [1.0 / 2400.0, 0.0, 0.0, 0.0],
        [0.0, 1.0 / 200.0, 0.0, 0.0],
        [0.0, 0.0, -0.001, 0.0],
        [0.0, 0.0, 0.9, 1.0],
    ];
    let mut view = camera();
    view.view_projection = ortho;
    view.light_projection = ortho;
    view.eye = [0, 0, 800 * UNIT];
    view.fog_bounds = [-2400.0, -2400.0, 4800.0, 4800.0];
    // Real authored maps/dota night parameters: density=0.10, max_z=512, falloff=0.125, excl_inner=1024.
    view.environment = Some(Environment {
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        fog_exponent: 2.0,
        height_fog_color: [0.16, 0.34, 0.74],
        height_fog_density: 0.0,
        height_fog_max_z: 512.0,
        height_fog_falloff: 0.125,
        height_fog_exclusion_inner_radius: 1024.0,
        height_fog_exclusion_height_bias: 128.0,
        height_fog_scale: [1024.0, 1024.0],
        ..Environment::default()
    });
    let sample_at = |buf: &[u8], x: usize| {
        [
            buf[4 * (4 * 32 + x)],
            buf[4 * (4 * 32 + x) + 1],
            buf[4 * (4 * 32 + x) + 2],
        ]
    };
    renderer.draw(view, &target).unwrap();
    let dry = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let dry_left = sample_at(&dry.color, 2); // x ≈ -2025, dist ≈ 2177
    let dry_center = sample_at(&dry.color, 16); // x ≈ 75, dist ≈ 804 (< 1024 exclusion!)
    let dry_right = sample_at(&dry.color, 29); // x ≈ +2025, z=480, dist ≈ 2050
    assert_eq!(
        dry_left, dry_right,
        "without height fog both Z planes match"
    );

    view.environment.as_mut().unwrap().height_fog_density = 0.10;
    renderer.draw(view, &target).unwrap();
    let foggy = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let fog_left = sample_at(&foggy.color, 2);
    let fog_center = sample_at(&foggy.color, 16);
    let fog_right = sample_at(&foggy.color, 29);
    assert_eq!(
        fog_center, dry_center,
        "1024-unit exclusion circle must keep screen center fog-free: center={fog_center:?} dry={dry_center:?}"
    );
    assert!(
        fog_left[2] > dry_left[2] + 60 && fog_left[2] > fog_left[0] + 40,
        "real authored density=0.10 must add blue mist outside exclusion circle: edge={fog_left:?} dry={dry_left:?}"
    );
    assert!(
        fog_left[2] > fog_right[2] + 30,
        "low-Z river edge must accumulate more blue height fog than high-Z cliff edge: low={fog_left:?} high={fog_right:?}"
    );

    // Zeroing height_fog_texture0 clears edge mist completely, verifying texture-modulated mist.
    renderer
        .set_world_atmosphere_textures(Some(PageId::new(2)), None, None, None, None)
        .unwrap();
    renderer.draw(view, &target).unwrap();
    let masked = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(
        sample_at(&masked.color, 2),
        dry_left,
        "height_fog_texture0 == 0 must suppress edge mist"
    );
}

#[test]
fn camera_distance_beyond_1200_offsets_distance_fog_to_preserve_ground_contrast() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 8], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let pages = [white()];
    let mat = Material {
        surface: Surface::GlobalLit,
        tint: [0.8, 0.0, 0.0, 1.0],
        ..unlit(0)
    };
    let verts = flat_quad(-100.0, 100.0, -100.0, 100.0, 0.0);
    let p0 = quad_part(0, &verts);
    let models = [static_model(&p0)];
    let materials = [mat];
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();

    let ortho = [
        [0.01, 0.0, 0.0, 0.0],
        [0.0, 0.01, 0.0, 0.0],
        [0.0, 0.0, -0.001, 0.0],
        [0.0, 0.0, 0.5, 1.0],
    ];
    let mut view = camera();
    view.view_projection = ortho;
    view.light_projection = ortho;
    view.fog_bounds = [-100.0, -100.0, 200.0, 200.0];
    let base_env = Environment {
        distance_fog: [0.0, 0.0, 1.0],
        fog_start: 1250.0,
        fog_end: 2250.0,
        fog_exponent: 2.0,
        fog_max_density: 1.0,
        camera_distance: 1200.0,
        ..Environment::default()
    };

    // 1. Default 1200 camera distance -> distance=1200 < fog_start=1250 -> zero blue fog.
    view.eye = [0, 0, 1200 * UNIT];
    view.environment = Some(base_env);
    renderer.draw(view, &target).unwrap();
    let near_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[0..3]
        .to_vec();
    assert!(
        near_px[0] > 180 && near_px[2] == 0,
        "at stock 1200 camera distance ground must remain fog-free red: {near_px:?}"
    );

    // 2. Zoomed out to 2000 WITHOUT camera_distance offset -> heavy blue fog.
    view.eye = [0, 0, 2000 * UNIT];
    renderer.draw(view, &target).unwrap();
    let unoffset_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[0..3]
        .to_vec();
    assert!(
        unoffset_px[2] > 100 && unoffset_px[0] < near_px[0],
        "without camera_distance offset, distance=2000 must inject blue fog: {unoffset_px:?}"
    );

    // 3. Zoomed out to 2000 WITH camera_distance=2000 -> offset=800 shifts fog_start to 2050 -> fog-free red!
    view.environment = Some(Environment {
        camera_distance: 2000.0,
        ..base_env
    });
    renderer.draw(view, &target).unwrap();
    let offset_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[0..3]
        .to_vec();
    assert_eq!(
        offset_px, near_px,
        "camera_distance=2000 must offset fog range and preserve exact ground contrast"
    );

    // 4. fog_max_density caps maximum fog blend even far past fog_end.
    view.eye = [0, 0, 4000 * UNIT];
    view.environment = Some(Environment {
        fog_max_density: 0.25,
        camera_distance: 1200.0,
        ..base_env
    });
    renderer.draw(view, &target).unwrap();
    let capped_px = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[0..3]
        .to_vec();
    assert!(
        capped_px[0] > 120 && capped_px[2] > 60 && capped_px[2] < 200,
        "fog_max_density=0.25 must cap fog blend instead of reaching 100% blue: {capped_px:?}"
    );
}

#[test]
fn pre_fog_bloom_srgb_lut_and_particle_overbright_work_deterministically() {
    let (_gpu, device, queue) = device_and_queue();
    let mut config = gpu::config([32, 32], Batching::Direct);
    config.max_bytes = 512 << 20;
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let pages = [
        white(),
        pixel_page(PageFormat::Rgba8Unorm, &[0, 255, 255, 255]),
    ];
    let plain_mat = Material {
        surface: Surface::GlobalLit,
        tint: [1.0, 0.8, 0.2, 1.0],
        ..unlit(0)
    };
    let glow_mat = Material {
        surface: Surface::GlobalLit,
        tint: [1.0, 0.8, 0.2, 1.0],
        specular_bloom: 1.0,
        masks: [
            None,
            Some(Image {
                page: PageId::new(1),
                layer: 0,
            }),
        ],
        ..unlit(0)
    };
    let dark_floor_mat = Material {
        surface: Surface::GlobalLit,
        tint: [0.0, 0.0, 0.0, 1.0],
        ..unlit(0)
    };
    // Small bright square at center covering ~8x8 pixels of the 32x32 viewport, plus a dark backdrop.
    let verts = flat_quad(-0.25, 0.25, -0.25, 0.25, 0.5);
    let backdrop = flat_quad(-1.0, 1.0, -1.0, 1.0, 0.8);
    let p0 = quad_part(0, &verts);
    let p1 = quad_part(1, &verts);
    let p2 = quad_part(2, &backdrop);
    let models = [static_model(&p0), static_model(&p1), static_model(&p2)];
    let materials = [plain_mat, glow_mat, dark_floor_mat];
    let epoch = Epoch::new(10);
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let mid = |m: u32| InstanceId {
        model: ModelId::new(m),
        slot: 0,
        generation: 1,
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(mid(0), instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(mid(2), instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();

    // 1. Plain sunlit stone (no bloom_mask / specular_bloom) must emit ZERO bloom even at sun=8.0.
    let mut view = camera();
    view.sun = [8.0, 8.0, 8.0];
    view.environment = Some(Environment {
        fog_start: 100.0,
        fog_end: 200.0,
        fog_exponent: 2.0,
        bloom_scale: 20.0,
        color_lut_enabled: false,
        ..Environment::default()
    });
    renderer.draw(view, &target).unwrap();
    let plain_stone = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let halo_idx = 4 * (16 * 32 + 9); // pixel just outside center square (x=9 vs square x=12..20)
    assert_eq!(
        &plain_stone.color[halo_idx..halo_idx + 3],
        &[0, 0, 0],
        "plain sunlit stone without bloom_mask must never bloom"
    );

    // 2. Authored glowing GlobalLit (self_illum + bloom_mask) casts a pre-fog warm bloom halo.
    apply(
        &mut renderer,
        1,
        &[
            Delta::Despawn(mid(0)),
            Delta::Spawn(mid(1), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    view.environment.as_mut().unwrap().bloom_scale = 0.0;
    renderer.draw(view, &target).unwrap();
    let no_bloom = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(
        &no_bloom.color[halo_idx..halo_idx + 3],
        &[0, 0, 0],
        "bloom_scale == 0 must suppress bloom halo"
    );

    view.environment.as_mut().unwrap().bloom_scale = 20.0;
    renderer.draw(view, &target).unwrap();
    let with_bloom = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert!(
        with_bloom.color[halo_idx] > 10 && with_bloom.color[halo_idx + 1] > 8,
        "authored glowing material must cast warm bloom halo: {:?}",
        &with_bloom.color[halo_idx..halo_idx + 4]
    );

    // 3. Pre-fog bloom order: opaque distance fog extinguishes the bloom halo rather than sitting behind it.
    let mut fogged_view = view;
    fogged_view.environment = Some(Environment {
        distance_fog: [0.0, 0.0, 0.0],
        fog_start: 0.0,
        fog_end: 0.01,
        fog_exponent: 1.0,
        fog_max_density: 1.0,
        bloom_scale: 20.0,
        ..Environment::default()
    });
    renderer.draw(fogged_view, &target).unwrap();
    let fogged_bloom = pollster::block_on(renderer.snapshot(&output)).unwrap();
    assert_eq!(
        &fogged_bloom.color[halo_idx..halo_idx + 3],
        &[0, 0, 0],
        "pre-fog bloom must be attenuated by opaque distance fog"
    );

    // 4. Identity 16^3 3D LUT preserves dark tones in exact sRGB space (no gamma-2.2 crush).
    apply(
        &mut renderer,
        2,
        &[
            Delta::Despawn(mid(1)),
            Delta::Despawn(mid(2)),
            Delta::Spawn(
                InstanceId {
                    model: ModelId::new(0),
                    slot: 0,
                    generation: 2,
                },
                instance(0),
                &[Bone::IDENTITY],
            ),
        ],
    )
    .unwrap();
    let mut id_lut = vec![0u8; 16 * 16 * 16 * 4];
    for b in 0..16usize {
        for g in 0..16usize {
            for r in 0..16usize {
                let off = ((b * 16 + g) * 16 + r) * 4;
                id_lut[off] = ((r * 255 + 7) / 15) as u8;
                id_lut[off + 1] = ((g * 255 + 7) / 15) as u8;
                id_lut[off + 2] = ((b * 255 + 7) / 15) as u8;
                id_lut[off + 3] = 255;
            }
        }
    }
    renderer.set_world_color_lut(&id_lut).unwrap();
    view.sun = [0.08, 0.08, 0.08];
    view.environment.as_mut().unwrap().bloom_scale = 0.0;
    view.environment.as_mut().unwrap().color_lut_enabled = false;
    renderer.draw(view, &target).unwrap();
    let dark_raw = pollster::block_on(renderer.snapshot(&output)).unwrap();
    view.environment.as_mut().unwrap().color_lut_enabled = true;
    renderer.draw(view, &target).unwrap();
    let dark_lut = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let center_idx = 4 * (16 * 32 + 16);
    assert!(
        dark_raw.color[center_idx..center_idx + 3]
            .iter()
            .zip(&dark_lut.color[center_idx..center_idx + 3])
            .all(|(a, b)| a.abs_diff(*b) <= 1),
        "identity sRGB 3D LUT must preserve dark linear tones without dark crush: raw={:?} lut={:?}",
        &dark_raw.color[center_idx..center_idx + 3],
        &dark_lut.color[center_idx..center_idx + 3]
    );

    // 5. Non-identity 16^3 3D LUT deterministically swaps R<->B when enabled.
    let mut lut = vec![0u8; 16 * 16 * 16 * 4];
    for b in 0..16usize {
        for g in 0..16usize {
            for r in 0..16usize {
                let off = ((b * 16 + g) * 16 + r) * 4;
                lut[off] = ((b * 255 + 7) / 15) as u8;
                lut[off + 1] = ((g * 255 + 7) / 15) as u8;
                lut[off + 2] = ((r * 255 + 7) / 15) as u8;
                lut[off + 3] = 255;
            }
        }
    }
    renderer.set_world_color_lut(&lut).unwrap();
    view.sun = [0.6, 0.6, 0.6];
    view.environment.as_mut().unwrap().color_lut_enabled = false;
    renderer.draw(view, &target).unwrap();
    let ungraded = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let px_raw = &ungraded.color[center_idx..center_idx + 3];
    assert!(
        px_raw[0] > px_raw[2] + 40,
        "ungraded warm quad should have R >> B: {px_raw:?}"
    );

    view.environment.as_mut().unwrap().color_lut_enabled = true;
    renderer.draw(view, &target).unwrap();
    let graded = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let px_lut = &graded.color[center_idx..center_idx + 3];
    assert!(
        px_lut[2] > px_lut[0] + 40,
        "R<->B 3D LUT must swap warm quad to B >> R: raw={px_raw:?} lut={px_lut:?}"
    );

    // 6. Particle overbright, radius_scale, and alpha_scale affect live sprite rendering.
    apply(
        &mut renderer,
        3,
        &[Delta::Despawn(InstanceId {
            model: ModelId::new(0),
            slot: 0,
            generation: 2,
        })],
    )
    .unwrap();
    view.environment = None;
    let mut row: particles::Particle = bytemuck::Zeroable::zeroed();
    row.id = [1, 0];
    row.position = [0.0, 0.0, 0.25];
    row.previous = [0.0, 0.0, 0.25];
    row.radius = 0.15;
    row.color = [0.25, 0.0, 0.0];
    row.alpha = 0.5;
    row.alpha2 = 1.0;
    renderer
        .set_particles(
            epoch,
            &[row],
            &[SpriteDraw {
                page: PageId::new(0),
                count: 1,
                blend: Blend::Alpha,
                orientation: SpriteOrientation::Screen,
                uv: [0.0, 0.0, 1.0, 1.0],
                overbright: 1.0,
                radius_scale: 1.0,
                alpha_scale: 1.0,
                ..SpriteDraw::default()
            }],
        )
        .unwrap();
    renderer.draw(view, &target).unwrap();
    let base_p = pollster::block_on(renderer.snapshot(&output)).unwrap();

    renderer
        .set_particles(
            epoch,
            &[row],
            &[SpriteDraw {
                page: PageId::new(0),
                count: 1,
                blend: Blend::Alpha,
                orientation: SpriteOrientation::Screen,
                uv: [0.0, 0.0, 1.0, 1.0],
                overbright: 4.0,
                radius_scale: 2.0,
                alpha_scale: 2.0,
                ..SpriteDraw::default()
            }],
        )
        .unwrap();
    renderer.draw(view, &target).unwrap();
    let boosted_p = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let red_count = |img: &[u8]| img.as_chunks::<4>().0.iter().filter(|p| p[0] > 20).count();
    assert!(
        boosted_p.color[center_idx] > base_p.color[center_idx] + 40
            && red_count(&boosted_p.color) > red_count(&base_p.color) * 2,
        "overbright/radius_scale/alpha_scale must brighten & enlarge sprite: base_r={} boosted_r={} base_px={} boosted_px={}",
        base_p.color[center_idx],
        boosted_p.color[center_idx],
        red_count(&base_p.color),
        red_count(&boosted_p.color)
    );
}

#[test]
fn planar_water_reflection_shows_mirrored_scene_and_skybox_without_pink_sky_tint_leak() {
    for batching in [Batching::Direct, Batching::Indirect] {
        check_planar_water_reflection(batching);
    }
}

fn check_planar_water_reflection(batching: Batching) {
    use glam::Vec3;

    let (_gpu, device, queue) = device_and_queue();
    let mut config = gpu::config([32, 32], batching);
    config.max_bytes = 512 << 20;
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let pages = [white(), flat_normal_page()];
    // Material 0: bright red riverbed BELOW water (z = -60) — must be clipped out of reflection!
    let bed_mat = Material {
        surface: Surface::GlobalLit,
        tint: [1.0, 0.0, 0.0, 1.0],
        ..unlit(0)
    };
    // Material 1: bright green overhanging tree canopy ABOVE water (z = +80, left side only).
    let canopy_mat = Material {
        surface: Surface::GlobalLit,
        tint: [0.0, 0.9, 0.0, 1.0],
        double_sided: true,
        ..unlit(0)
    };
    // Material 2: planar-reflecting water at z = 0 (opaque water fog = black so reflection dominates).
    let water_mat = water_material(
        1,
        Water {
            shade_fog: true,
            reflectance: 1.0,
            reflection: [0.0, 0.0, 0.0, 0.2],
            refraction: [0.0, 0.0, 0.0, 0.0],
            fog: [0.0, 0.0, 0.0, 35.0],
            ..base_water()
        },
    );

    let bed_verts = flat_quad(-300.0, 300.0, -300.0, 300.0, -60.0);
    // Vertical green riverbank wall/cliff strictly ABOVE water (z in [0, 120]) on the LEFT half
    // (x in [-160, -10], y = 40), facing the camera (-Y) so both direct and mirrored views are sunlit.
    let wall_vertex = |x: f32, z: f32| {
        let q = |v: f32| (v * UNIT as f32).round() as i32;
        Vertex {
            position: [q(x), q(40.0), q(z)],
            normal: [0.0, -1.0, 0.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            uv: [0.5, 0.5],
            joints: [0; 8],
            weights: [4096; 8],
            blend: [1.0, 0.0, 0.0, 0.0],
            softness: [0.5; 4],
            paint: [1.0; 4],
            face: 0,
        }
    };
    let canopy_verts = [
        wall_vertex(-160.0, 0.0),
        wall_vertex(-10.0, 0.0),
        wall_vertex(-10.0, 120.0),
        wall_vertex(-160.0, 120.0),
    ];
    let water_verts = flat_quad(-300.0, 300.0, -300.0, 300.0, 0.0);
    let p0 = quad_part(0, &bed_verts);
    let p1 = quad_part(1, &canopy_verts);
    let p2 = quad_part(2, &water_verts);
    let models = [static_model(&p0), static_model(&p1), static_model(&p2)];
    let materials = [bed_mat, canopy_mat, water_mat];
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    // Non-uniform 6-face sky cubemap: +X/+Y/+Z faces are blue sky, -Z is dark ground.
    let sky_bytes: [u8; 6 * 4] = [
        40, 120, 240, 255, // +X
        40, 120, 240, 255, // -X
        40, 140, 250, 255, // +Y (horizon north)
        40, 120, 240, 255, // -Y
        20, 90, 255, 255, // +Z (sky zenith)
        5, 5, 5, 255, // -Z (ground nadir)
    ];
    let sky_page = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 6,
        mips: 1,
        format: PageFormat::Rgba8UnormSrgb,
        data: &sky_bytes,
    };
    renderer.set_world_sky_cubemap(None, &sky_page).unwrap();

    let mid = |m: u32| InstanceId {
        model: ModelId::new(m),
        slot: 0,
        generation: 1,
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(mid(0), instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(mid(1), instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(mid(2), instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();

    let view_mat = glam::camera::rh::view::look_at_mat4(
        Vec3::new(0.0, -300.0, 240.0),
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::Z,
    );
    let proj_mat =
        glam::camera::rh::proj::directx::perspective(45.0_f32.to_radians(), 1.0, 10.0, 2000.0);
    let vp = (proj_mat * view_mat).to_cols_array_2d();
    let mut view = camera();
    view.view_projection = vp;
    view.light_projection = vp;
    view.eye = [0, -300 * UNIT, 240 * UNIT];
    view.light_direction = [0.0, -0.6, 0.8];
    view.fog_bounds = [-300.0, -300.0, 600.0, 600.0];
    view.sun = [1.0, 1.0, 1.0];
    let base_env = Environment {
        sky_tint: [1.0, 1.0, 1.0],
        distance_fog: [0.9, 0.9, 0.9],
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        fog_exponent: 2.0,
        water_z: 0.0,
        ..Environment::default()
    };
    view.environment = Some(base_env);
    renderer.draw(view, &target).unwrap();
    let neutral = pollster::block_on(renderer.snapshot(&output)).unwrap();

    // Sample lower half of image (rows 18..28, strictly on water below the wall's direct projection).
    // Pick the strongest interior mirrored-wall pixel (maximizing G - max(R, B)) to avoid half-res
    // reflection bilinear edge mixing with the surrounding skybox.
    let mut reflected_green_coords: Option<(usize, usize, [u8; 3], i32)> = None;
    let mut reflected_sky_coords: Option<(usize, usize, [u8; 3])> = None;
    for y in 18..28 {
        for x in 2..14 {
            let p = &neutral.color[4 * (y * 32 + x)..][..3];
            let score = i32::from(p[1]) - i32::from(p[0].max(p[2]));
            if score > 40 && reflected_green_coords.is_none_or(|(_, _, _, best)| score > best) {
                reflected_green_coords = Some((x, y, [p[0], p[1], p[2]], score));
            }
        }
        for x in 18..30 {
            let p = &neutral.color[4 * (y * 32 + x)..][..3];
            if p[2] > p[0].saturating_add(40) && p[2] > p[1].saturating_add(20) {
                reflected_sky_coords = Some((x, y, [p[0], p[1], p[2]]));
            }
        }
    }
    let (gx, gy, g_px, _) = reflected_green_coords
        .expect("left river must reflect green overhanging canopy silhouette above water_z=0");
    let (_sx, _sy, s_px) = reflected_sky_coords.expect("right river must reflect blue sky cubemap");
    assert_eq!(
        g_px[0], 0,
        "submerged red riverbed (z=-60 < water_z) must be clipped out of reflection: {g_px:?}"
    );
    assert!(
        s_px[0] < 80,
        "open-sky reflection must not leak submerged red riverbed: {s_px:?}"
    );

    // Switching sky_tint to Dire pink [1.0, 0.2, 0.2] must NOT tint the mirrored green canopy silhouette!
    view.environment = Some(Environment {
        sky_tint: [1.0, 0.2, 0.2],
        ..base_env
    });
    renderer.draw(view, &target).unwrap();
    let dire_tinted = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let g_dire = &dire_tinted.color[4 * (gy * 32 + gx)..][..3];
    assert!(
        g_dire.iter().zip(g_px).all(|(a, b)| a.abs_diff(b) <= 1),
        "mirrored scene reflection must not track Dire sky_tint (no bogus water*sky_tint): neutral={g_px:?} dire={g_dire:?}"
    );
}

#[test]
fn a_model_hidden_from_the_mirror_stands_above_water_that_does_not_show_it() {
    use glam::Vec3;

    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([32, 32], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let green = Material {
        tint: [0.0, 1.0, 0.0, 1.0],
        double_sided: true,
        ..unlit(0)
    };
    let mirror = water_material(
        1,
        Water {
            reflectance: 1.0,
            reflection: [0.0, 0.0, 0.0, 0.2],
            refraction: [0.0; 4],
            fog: [0.0, 0.0, 0.0, 35.0],
            ..base_water()
        },
    );
    let water = flat_quad(-300.0, 300.0, -300.0, 300.0, 0.0);
    let water = quad_part(1, &water);
    let wall = flat_quad(-160.0, 160.0, 0.0, 120.0, 0.0).map(|vertex| {
        let [x, height, depth] = vertex.position;
        Vertex {
            position: [x, depth, height],
            ..vertex
        }
    });
    let wall = quad_part(0, &wall);
    let (pages, materials) = ([white(), flat_normal_page()], [green, mirror]);
    let models = [static_model(&water)];
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let key = ResidencyKey::from_tagged(b"test.mdl", b"wall");
    let (wall, _) = renderer.admit_model(key, &static_model(&wall)).unwrap();
    renderer.prepare().unwrap();
    let wall = InstanceId {
        model: wall,
        ..id(0, 1)
    };
    let wide = Instance {
        radius: 500,
        ..instance(0)
    };
    let held = [
        Delta::Spawn(id(0, 1), wide, &[Bone::IDENTITY]),
        Delta::Spawn(wall, wide, &[Bone::IDENTITY]),
        fog(&[255]),
    ];
    apply(&mut renderer, 0, &held).unwrap();

    let lens =
        glam::camera::rh::proj::directx::perspective(45.0_f32.to_radians(), 1.0, 10.0, 2000.0);
    let eye = Vec3::new(0.0, -300.0, 240.0);
    let mut view = camera();
    view.view_projection =
        (lens * glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Z)).to_cols_array_2d();
    view.eye = [0, -300 * UNIT, 240 * UNIT];
    view.environment = Some(Environment::default());
    // The wall stands across the middle, its image on the water starts right below.
    let green_above_and_on_the_water = |renderer: &mut Renderer| {
        renderer.draw(view, &target).unwrap();
        let shown = pollster::block_on(renderer.snapshot(&output)).unwrap();
        let (pixels, _) = shown.color.as_chunks::<4>();
        let green = |half: &[[u8; 4]]| {
            let green =
                |&&[red, green, blue, _]: &&[u8; 4]| green > red.max(blue).saturating_add(40);
            half.iter().filter(green).count()
        };
        let (above, on_the_water) = pixels.split_at(pixels.len() / 2);
        (green(above), green(on_the_water))
    };
    let (above, on_the_water) = green_above_and_on_the_water(&mut renderer);
    assert!(above > 0);
    assert!(on_the_water > 0);

    renderer.hide_from_mirror(key);
    renderer.prepare().unwrap();

    assert_eq!(green_above_and_on_the_water(&mut renderer), (above, 0));
}

#[test]
fn water_fresnel_force_fog_unshadowed_glint_and_distortion_signs_match_7029() {
    use glam::Vec3;

    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    // Page 2: AlphaGreen normal tilted +X (a=255 -> x=+1, g=128 -> y=0) + flow +X (r=255, g=128).
    let tilted_x = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::Rgba8Unorm,
        data: &[255, 128, 255, 255],
    };
    let pages = [white(), flat_normal_page(), tilted_x];
    let bed_mat = Material {
        surface: Surface::GlobalLit,
        tint: [0.9, 0.9, 0.9, 1.0],
        ..unlit(0)
    };
    let red_mat = Material {
        surface: Surface::GlobalLit,
        tint: [0.9, 0.0, 0.0, 1.0],
        casts_shadow: true,
        ..unlit(0)
    };
    let blue_mat = Material {
        surface: Surface::GlobalLit,
        tint: [0.0, 0.0, 0.9, 1.0],
        ..unlit(0)
    };
    let make_water_mat = |fresnel: bool, force_override: bool, override_val: f32| {
        water_material(
            1,
            Water {
                glint: [0.0, -0.98, -0.2, 1.0],
                reflectance: 0.15,
                fog: [0.0, 0.0, 0.0, 100.0],
                fresnel,
                force_fog_override: force_override,
                fog_override_min: override_val,
                fog_override_max: override_val,
                ..base_water()
            },
        )
    };
    // Material 4: shaded glint water aligned with grazing reflect(v, n) ≈ (0, -0.98, -0.2).
    let glint_water_mat = water_material(
        1,
        Water {
            shade_fog: true,
            glint: [0.0, -0.98, -0.2, 2.0],
            reflectance: 0.0,
            reflection: [0.8, 0.8, 0.8, 0.0],
            refraction: [0.0, 0.0, 0.0, 0.0],
            fog: [0.0, 0.0, 0.0, 100.0],
            force_fog_override: true,
            fog_override_min: 1.0,
            fog_override_max: 1.0,
            ..base_water()
        },
    );
    // Material 5/6: tilted +X normal water testing refraction (-N.x) and reflection (+N.x) signs.
    let refract_distort_mat = water_material(
        2,
        Water {
            bump: 0.6,
            reflectance: 0.0,
            refraction: [1.0, 1.0, 1.0, 0.12],
            fog: [0.0, 0.0, 0.0, 1000.0],
            force_fog_override: true,
            fog_override_min: 0.25,
            fog_override_max: 0.25,
            ..base_water()
        },
    );
    let reflect_distort_mat = water_material(
        2,
        Water {
            bump: 0.6,
            reflectance: 1.0,
            reflection: [0.0, 0.0, 0.0, 0.12],
            refraction: [0.0, 0.0, 0.0, 0.0],
            fog: [0.0, 0.0, 0.0, 10.0],
            force_fog_override: true,
            fog_override_min: 1.0,
            fog_override_max: 1.0,
            ..base_water()
        },
    );
    let bed_verts = flat_quad(-300.0, 300.0, -300.0, 300.0, -1.0);
    let water_verts = flat_quad(-300.0, 300.0, -300.0, 300.0, 0.0);
    let left_bed_verts = flat_quad(-300.0, 0.0, -300.0, 300.0, -10.0);
    let right_bed_verts = flat_quad(0.0, 300.0, -300.0, 300.0, -10.0);
    let left_wall_verts = flat_quad(-300.0, 0.0, -300.0, 300.0, 40.0);
    let right_wall_verts = flat_quad(0.0, 300.0, -300.0, 300.0, 40.0);
    let materials = [
        bed_mat,                           // 0
        make_water_mat(false, false, 0.0), // 1
        make_water_mat(false, true, 0.6),  // 2
        make_water_mat(true, true, 0.6),   // 3
        glint_water_mat,                   // 4
        refract_distort_mat,               // 5
        reflect_distort_mat,               // 6
        red_mat,                           // 7
        blue_mat,                          // 8
    ];
    let p0 = quad_part(0, &bed_verts);
    let p1 = quad_part(1, &water_verts);
    let p2 = quad_part(2, &water_verts);
    let p3 = quad_part(3, &water_verts);
    let p4 = quad_part(4, &water_verts);
    let p5 = quad_part(5, &water_verts);
    let p6 = quad_part(6, &water_verts);
    let p7 = [
        quad_part(7, &left_bed_verts)[0],
        quad_part(8, &right_bed_verts)[0],
    ];
    let p8 = [
        quad_part(7, &left_wall_verts)[0],
        quad_part(8, &right_wall_verts)[0],
    ];
    let models = [
        static_model(&p0),
        static_model(&p1),
        static_model(&p2),
        static_model(&p3),
        static_model(&p4),
        static_model(&p5),
        static_model(&p6),
        static_model(&p7),
        static_model(&p8),
    ];
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    // Bright cyan skybox cubemap so Fresnel reflection boost is unmistakable at grazing angle!
    let cyan_sky = [0u8, 220, 255, 255].repeat(6);
    renderer
        .set_world_sky_cubemap(
            None,
            &Page {
                size: [1, 1],
                display: [1, 1],
                layers: 6,
                mips: 1,
                format: PageFormat::Rgba8UnormSrgb,
                data: &cyan_sky,
            },
        )
        .unwrap();

    // Grazing camera angle: dot(N, V) ≈ 0.2 -> Schlick Fresnel ≈ 0.43 vs flat F_FRESNEL=0 reflectance 0.15!
    let view_mat = glam::camera::rh::view::look_at_mat4(
        Vec3::new(0.0, -250.0, 50.0),
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::Z,
    );
    let proj_mat =
        glam::camera::rh::proj::directx::perspective(45.0_f32.to_radians(), 1.0, 5.0, 1000.0);
    let vp = (proj_mat * view_mat).to_cols_array_2d();
    let mut view = camera();
    view.view_projection = vp;
    view.light_projection = vp;
    view.eye = [0, -250 * UNIT, 50 * UNIT];
    view.fog_bounds = [-300.0, -300.0, 600.0, 600.0];
    view.environment = Some(Environment {
        sky_tint: [1.0, 1.0, 1.0],
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        fog_exponent: 2.0,
        water_z: 0.0,
        ..Environment::default()
    });

    let wide = Instance {
        radius: 600,
        ..instance(0)
    };
    let mid = |m: u32| InstanceId {
        model: ModelId::new(m),
        slot: 0,
        generation: 1,
    };
    let center = 4 * (8 * 16 + 8);
    // 1. Shallow water WITHOUT F_FORCE_FOG_OVERRIDE -> bright white bed shows through.
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(mid(0), wide, &[Bone::IDENTITY]),
            Delta::Spawn(mid(1), wide, &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    renderer.draw(view, &target).unwrap();
    let shallow = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[center..center + 3]
        .to_vec();

    // 2. Shallow water WITH F_FORCE_FOG_OVERRIDE=0.6 (F_FRESNEL=0) -> darker body + 0.15 cyan reflection.
    apply(
        &mut renderer,
        1,
        &[
            Delta::Despawn(mid(1)),
            Delta::Spawn(mid(2), wide, &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(view, &target).unwrap();
    let override_no_fresnel = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[center..center + 3]
        .to_vec();

    // 3. Same WITH F_FRESNEL=1 -> stronger grazing cyan reflection (higher B/G, lower red body).
    apply(
        &mut renderer,
        2,
        &[
            Delta::Despawn(mid(2)),
            Delta::Spawn(mid(3), wide, &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    renderer.draw(view, &target).unwrap();
    let override_fresnel = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[center..center + 3]
        .to_vec();

    assert!(
        shallow[0] > override_no_fresnel[0] + 40,
        "F_FORCE_FOG_OVERRIDE=0.6 must darken shallow water bed toward water_fog: shallow={shallow:?} override={override_no_fresnel:?}"
    );
    assert!(
        override_fresnel[2] > override_no_fresnel[2] + 10
            && override_fresnel[0] + 20 < override_no_fresnel[0],
        "F_FRESNEL=1 at grazing angle must boost cyan sky reflection and attenuate body vs F_FRESNEL=0: no_fresnel={override_no_fresnel:?} fresnel={override_fresnel:?}"
    );

    // 4. Water glint multiplies by sun color when specular_independence=0, stays independent at 1,
    //    and is NOT shadowed by overhead casters (stock water binds no shadow map).
    apply(
        &mut renderer,
        3,
        &[
            Delta::Despawn(mid(3)),
            Delta::Spawn(mid(4), wide, &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    let mut glint_view = view;
    glint_view.light_direction = [0.0, 0.0, 1.0];
    glint_view.light_projection =
        (glam::camera::rh::proj::directx::orthographic(-300.0, 300.0, -300.0, 300.0, 1.0, 400.0)
            * glam::camera::rh::view::look_at_mat4(
                Vec3::new(0.0, 0.0, 200.0),
                Vec3::ZERO,
                Vec3::Y,
            ))
        .to_cols_array_2d();
    glint_view.sun = [1.0, 0.0, 0.0];
    glint_view.environment = Some(Environment {
        specular: [1.0, 1.0, 1.0],
        specular_independence: 0.0,
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        water_z: 0.0,
        ..Environment::default()
    });
    renderer.draw(glint_view, &target).unwrap();
    let glint_red = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[center..center + 3]
        .to_vec();

    // Spawn overhead shadow-casting quad directly between sun and water -> glint must stay identical!
    apply(
        &mut renderer,
        4,
        &[Delta::Spawn(
            mid(8),
            Instance {
                from: Transform {
                    origin: [0, 0, 120 * UNIT],
                    ..Transform::IDENTITY
                },
                to: Transform {
                    origin: [0, 0, 120 * UNIT],
                    ..Transform::IDENTITY
                },
                radius: 600,
                tint: [1.0; 4],
                cut: None,
            },
            &[Bone::IDENTITY],
        )],
    )
    .unwrap();
    renderer.draw(glint_view, &target).unwrap();
    let glint_red_under_caster = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[center..center + 3]
        .to_vec();
    assert!(
        glint_red[0] > 140 && glint_red[2] == 0,
        "specular_independence=0 must multiply water glint by red sun: {glint_red:?}"
    );
    assert_eq!(
        glint_red, glint_red_under_caster,
        "stock water glint must not be shadowed by overhead shadow casters"
    );

    glint_view
        .environment
        .as_mut()
        .unwrap()
        .specular_independence = 1.0;
    renderer.draw(glint_view, &target).unwrap();
    let glint_indep = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[center..center + 3]
        .to_vec();
    assert!(
        glint_indep[0] > 140 && glint_indep[2] > 140,
        "specular_independence=1 must keep white water glint independent of red sun: {glint_indep:?}"
    );

    // 5. Stock distortion signs: +X water normal shifts refraction left (st - N.x*k -> red)
    //    and reflection right (st + N.x*k -> blue) across the x=0 center seam!
    apply(
        &mut renderer,
        5,
        &[
            Delta::Despawn(mid(0)),
            Delta::Despawn(mid(4)),
            Delta::Despawn(mid(8)),
            Delta::Spawn(mid(7), wide, &[Bone::IDENTITY]),
            Delta::Spawn(mid(5), wide, &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    let topdown_vp =
        (glam::camera::rh::proj::directx::orthographic(-200.0, 200.0, -200.0, 200.0, 1.0, 400.0)
            * glam::camera::rh::view::look_at_mat4(
                Vec3::new(0.0, 0.0, 200.0),
                Vec3::ZERO,
                Vec3::Y,
            ))
        .to_cols_array_2d();
    let mut dist_view = camera();
    dist_view.view_projection = topdown_vp;
    dist_view.light_projection = topdown_vp;
    dist_view.eye = [0, 0, 200 * UNIT];
    dist_view.fog_bounds = [-300.0, -300.0, 600.0, 600.0];
    dist_view.sun = [1.0, 1.0, 1.0];
    dist_view.environment = Some(Environment {
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        water_z: 0.0,
        ..Environment::default()
    });
    renderer.draw(dist_view, &target).unwrap();
    let refract_seam = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[center..center + 3]
        .to_vec();
    assert!(
        refract_seam[0] > refract_seam[2] + 80,
        "refraction with +X normal must sample st.x - N.x*k (left red half): {refract_seam:?}"
    );

    // For reflection, replace the split bed with the split blue/red sky cubemap:
    // +X cubemap face = blue, -X = red; actually even simpler: spawn a split wall at z=+40 and
    // look from below at a tilted perspective, or use a split cubemap where left (-X) is red and right (+X) is blue!
    let split_sky_bytes: [u8; 6 * 4] = [
        0, 0, 255, 255, // +X (right) = blue
        255, 0, 0, 255, // -X (left) = red
        128, 128, 128, 255, 128, 128, 128, 255, 128, 128, 128, 255, 128, 128, 128, 255,
    ];
    renderer
        .set_world_sky_cubemap(
            None,
            &Page {
                size: [1, 1],
                display: [1, 1],
                layers: 6,
                mips: 1,
                format: PageFormat::Rgba8UnormSrgb,
                data: &split_sky_bytes,
            },
        )
        .unwrap();
    apply(
        &mut renderer,
        6,
        &[
            Delta::Despawn(mid(5)),
            Delta::Despawn(mid(7)),
            Delta::Spawn(mid(6), wide, &[Bone::IDENTITY]),
            Delta::Spawn(
                InstanceId {
                    model: ModelId::new(8),
                    slot: 0,
                    generation: 2,
                },
                Instance {
                    from: Transform {
                        origin: [0, 120 * UNIT, 0],
                        ..Transform::IDENTITY
                    },
                    to: Transform {
                        origin: [0, 120 * UNIT, 0],
                        ..Transform::IDENTITY
                    },
                    radius: 600,
                    tint: [1.0; 4],
                    cut: None,
                },
                &[Bone::IDENTITY],
            ),
        ],
    )
    .unwrap();
    let refl_vp =
        (glam::camera::rh::proj::directx::perspective(45.0_f32.to_radians(), 1.0, 5.0, 1000.0)
            * glam::camera::rh::view::look_at_mat4(
                Vec3::new(0.0, -200.0, 160.0),
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::Z,
            ))
        .to_cols_array_2d();
    dist_view.view_projection = refl_vp;
    dist_view.eye = [0, -200 * UNIT, 160 * UNIT];
    renderer.draw(dist_view, &target).unwrap();
    let reflect_seam = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color[center..center + 3]
        .to_vec();
    assert!(
        reflect_seam[2] > reflect_seam[0] + 60,
        "reflection with +X normal must sample st.x + N.x*k (right blue half): {reflect_seam:?}"
    );
}

#[test]
fn multiblend_terrain_specular_and_worldspace_uvs_respond_to_specular_maps() {
    use glam::Vec3;
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    // 2x2 stripe texture: left half red, right half blue, to verify F_WORLDSPACE_UVS pivot shift.
    let stripe_bytes = [
        255u8, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0, 255, 0, 0, 255, 255,
    ];
    let pages = [
        pixel_page(PageFormat::Rgba8UnormSrgb, &[60, 60, 60, 255]),
        pixel_page(PageFormat::Rgba8UnormSrgb, &[0, 0, 0, 255]),
        pixel_page(PageFormat::Rgba8UnormSrgb, &[255, 0, 0, 255]),
        Page {
            size: [2, 2],
            display: [2, 2],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8UnormSrgb,
            data: &stripe_bytes,
        },
        pixel_page(PageFormat::Rgba8Unorm, &[220, 128, 220, 255]),
    ];
    let make_layer = |color_page: u32, spec_page: Option<u32>, scale: f32| Layer {
        color: Image {
            page: PageId::new(color_page),
            layer: 0,
        },
        ycocg: false,
        scale,
        rotation_degrees: 0.0,
        tint: [1.0; 3],
        secondary: [1.0; 3],
        normal: None,
        specular: spec_page.map(|p| Image {
            page: PageId::new(p),
            layer: 0,
        }),
        offset: [0.0; 2],
        scroll: [0.0; 2],
    };
    let make_mb = |color_page: u32, spec_page: u32, worldspace_uvs: bool, scale: f32| Material {
        surface: Surface::MultiBlend,
        specular: [1.5, 1.5, 1.5],
        exponent: 0.0, // falls back to Environment::specular_power (28.0)
        worldspace_uvs,
        terrain: Some([
            make_layer(color_page, Some(spec_page), scale),
            make_layer(color_page, Some(spec_page), scale),
            make_layer(color_page, Some(spec_page), scale),
            make_layer(color_page, Some(spec_page), scale),
        ]),
        ..Material::unlit(Image {
            page: PageId::new(color_page),
            layer: 0,
        })
    };
    let make_quad = |x0: i32, x1: i32| -> [Vertex; 4] {
        [
            uv_vertex(x0, -100, [0.4, 0.4]),
            uv_vertex(x1, -100, [0.4, 0.4]),
            uv_vertex(x1, 100, [0.4, 0.4]),
            uv_vertex(x0, 100, [0.4, 0.4]),
        ]
    };
    let left_verts = make_quad(-100, 0);
    let mut right_verts = make_quad(0, 100);
    // Rotate UVs and flip tangent on the right tile to prove F_WORLDSPACE_UVS=1 is seamless
    // across rotated Hammer tiles (no UV or tangent seam).
    for v in &mut right_verts {
        v.uv = [0.9, 0.9];
        v.tangent = [0.0, 1.0, 0.0, 1.0];
    }
    let mut ws_normal_mat = make_mb(0, 1, true, 1.0);
    for layer in ws_normal_mat.terrain.as_mut().unwrap() {
        layer.normal = Some((
            Image {
                page: PageId::new(4),
                layer: 0,
            },
            NormalPacking::Rg,
        ));
    }
    let materials = [
        make_mb(0, 1, false, 1.0), // 0: spec = 0 (sRGB)
        make_mb(0, 2, false, 1.0), // 1: spec = 1 (sRGB)
        make_mb(3, 1, true, 1.0),  // 2: F_WORLDSPACE_UVS=1 triplanar world projection
        ws_normal_mat,             // 3: F_WORLDSPACE_UVS=1 world-axis triplanar tangent basis
    ];
    let p0 = quad_part(0, &left_verts);
    let p1 = quad_part(1, &right_verts);
    let p2 = quad_part(2, &left_verts);
    let p3 = quad_part(2, &right_verts);
    let p4 = quad_part(3, &left_verts);
    let p5 = quad_part(3, &right_verts);
    let models = [
        static_model(&p0),
        static_model(&p1),
        static_model(&p2),
        static_model(&p3),
        static_model(&p4),
        static_model(&p5),
    ];
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let mut view = camera();
    view.view_projection =
        (glam::camera::rh::proj::directx::orthographic(-100.0, 100.0, -100.0, 100.0, 1.0, 400.0)
            * glam::camera::rh::view::look_at_mat4(
                Vec3::new(0.0, 0.0, 200.0),
                Vec3::ZERO,
                Vec3::Y,
            ))
        .to_cols_array_2d();
    view.eye = [0, 0, 200 * UNIT];
    view.light_direction = [0.0, 0.0, 1.0];
    view.sun = [0.15, 0.15, 0.15];
    view.ambient = [0.05, 0.05, 0.05];
    view.environment = Some(Environment {
        specular: [2.0, 2.0, 2.0],
        specular_direction: [0.0, 0.0, 1.0],
        specular_power: 28.0,
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        ..Environment::default()
    });
    let mid = |m: u32| InstanceId {
        model: ModelId::new(m),
        slot: 0,
        generation: 1,
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(mid(0), instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(mid(1), instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    renderer.draw(view, &target).unwrap();
    let snap = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let left_px = &snap[4 * (8 * 16 + 4)..][..3];
    let right_px = &snap[4 * (8 * 16 + 12)..][..3];
    assert!(
        right_px[0] > left_px[0] + 80,
        "multiblend g_tSpecular0 must produce bright specular lobe on right quad: left={left_px:?} right={right_px:?}"
    );

    // F_WORLDSPACE_UVS=1 projects from world.xy / 128 ignoring per-tile mesh UVs (left x=-50 ->
    // fract(-50/128)=0.61 blue, right x=+50 -> fract(50/128)=0.39 red) and uses world-axis
    // triplanar tangent bases so rotated adjacent tiles match seamlessly across the seam.
    apply(
        &mut renderer,
        1,
        &[
            Delta::Despawn(mid(0)),
            Delta::Despawn(mid(1)),
            Delta::Spawn(mid(2), instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(mid(3), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    view.sun = [1.0, 1.0, 1.0];
    renderer.draw(view, &target).unwrap();
    let uv_snap = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let left_ws = &uv_snap[4 * (8 * 16 + 4)..][..3];
    let right_ws = &uv_snap[4 * (8 * 16 + 12)..][..3];
    assert_ne!(
        left_ws, right_ws,
        "F_WORLDSPACE_UVS=1 must project stripes from world.xy instead of constant mesh UVs: left={left_ws:?} right={right_ws:?}"
    );

    // Adjacent tiles with opposite mesh tangents must produce identical lit color across x=0 seam.
    apply(
        &mut renderer,
        2,
        &[
            Delta::Despawn(mid(2)),
            Delta::Despawn(mid(3)),
            Delta::Spawn(mid(4), instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(mid(5), instance(0), &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    view.light_direction = [0.7, 0.2, 0.68];
    renderer.draw(view, &target).unwrap();
    let seam_snap = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    let seam_left = &seam_snap[4 * (8 * 16 + 7)..][..3];
    let seam_right = &seam_snap[4 * (8 * 16 + 8)..][..3];
    assert_eq!(
        seam_left, seam_right,
        "F_WORLDSPACE_UVS=1 must use world-axis triplanar tangents with zero seam across rotated tiles: left={seam_left:?} right={seam_right:?}"
    );
}

#[test]
fn cloud_shadows_local_point_lights_and_game_micros_motion_work_deterministically() {
    use glam::Vec3;
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([32, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    // 4x1 cloud shadow texture: first 2 texels dark (25), last 2 bright (255).
    let cloud_bytes = [
        25u8, 25, 25, 255, 25, 25, 25, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    ];
    let pages = [
        pixel_page(PageFormat::Rgba8UnormSrgb, &[140, 140, 140, 255]),
        Page {
            size: [4, 1],
            display: [4, 1],
            layers: 1,
            mips: 1,
            format: PageFormat::Rgba8Unorm,
            data: &cloud_bytes,
        },
    ];
    let floor_mat = Material {
        surface: Surface::GlobalLit,
        ..Material::unlit(Image {
            page: PageId::new(0),
            layer: 0,
        })
    };
    let verts = [
        uv_vertex(-200, -100, [0.0, 0.0]),
        uv_vertex(200, -100, [1.0, 0.0]),
        uv_vertex(200, 100, [1.0, 1.0]),
        uv_vertex(-200, 100, [0.0, 1.0]),
    ];
    let p0 = quad_part(0, &verts);
    let models = [static_model(&p0)];
    let mut renderer = Renderer::new(
        &device,
        &queue,
        config,
        &simple_scene(&pages, &[floor_mat], &models),
    )
    .unwrap();
    renderer
        .set_world_cloud_texture(Some(PageId::new(1)))
        .unwrap();

    let id = InstanceId {
        model: ModelId::new(0),
        slot: 0,
        generation: 1,
    };
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(id, instance(0), &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();

    let mut view = camera();
    view.view_projection =
        (glam::camera::rh::proj::directx::orthographic(-200.0, 200.0, -100.0, 100.0, 1.0, 400.0)
            * glam::camera::rh::view::look_at_mat4(
                Vec3::new(0.0, 0.0, 200.0),
                Vec3::ZERO,
                Vec3::Y,
            ))
        .to_cols_array_2d();
    view.eye = [0, 0, 200 * UNIT];
    view.light_direction = [0.0, 0.0, 1.0];
    view.sun = [1.6, 1.6, 1.6];
    view.ambient = [0.02, 0.02, 0.02];
    view.environment = Some(Environment {
        cloud_scale: 400.0,
        cloud1_dir_speed: [1.0, 0.0, 200.0],
        cloud2_dir_speed: [1.0, 0.0, 200.0],
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        ..Environment::default()
    });

    // Cloud shadow at t=0 vs t=1.0s (half period = 200u shift on 400u scale): dark/bright halves swap!
    renderer
        .draw_at(view, GameTime::from_micros(0), &target)
        .unwrap();
    let t0 = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    renderer
        .draw_at(view, GameTime::from_micros(1_000_000), &target)
        .unwrap();
    let t1 = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    renderer
        .draw_at(view, GameTime::from_micros(0), &target)
        .unwrap();
    let t0_repeat = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;
    assert_eq!(
        t0, t0_repeat,
        "cloud shadow animation must be bit-exact on repeat"
    );
    let px = |buf: &[u8], x: usize| buf[4 * (8 * 32 + x)];
    assert!(
        px(&t0, 8) > px(&t0, 24) + 60,
        "cloud shadow band should darken right half at t=0: left={} right={}",
        px(&t0, 8),
        px(&t0, 24)
    );
    assert!(
        px(&t1, 24) > px(&t1, 8) + 60,
        "advancing GameTime must scroll cloud shadow across world: left={} right={}",
        px(&t1, 8),
        px(&t1, 24)
    );

    // Local point light under dim night ambient: warm localized glow inside radius, zero outside.
    view.sun = [0.02, 0.02, 0.02];
    view.environment = Some(Environment {
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        ..Environment::default()
    });
    renderer.set_point_lights(&[]).unwrap();
    renderer.draw(view, &target).unwrap();
    let no_pl = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;

    renderer
        .set_point_lights(&[PointLightDraw {
            id: 42,
            origin: [-100.0, 0.0, 24.0],
            radius: 90.0,
            color: [3.0, 0.35, 0.25],
            start_falloff: 0.5,
        }])
        .unwrap();
    renderer.draw(view, &target).unwrap();
    let with_pl = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;

    let near_off = 4 * (8 * 32 + 8); // world x ≈ -100
    let far_off = 4 * (8 * 32 + 28); // world x ≈ +150 (> radius 90)
    assert!(
        with_pl[near_off] > no_pl[near_off] + 60 && with_pl[near_off] > with_pl[near_off + 2] + 50,
        "local point light must produce warm glow under brazier: before={:?} after={:?}",
        &no_pl[near_off..near_off + 3],
        &with_pl[near_off..near_off + 3]
    );
    assert_eq!(
        &with_pl[far_off..far_off + 3],
        &no_pl[far_off..far_off + 3],
        "pixels outside point light radius must receive zero light"
    );
}

#[test]
fn hero_unscaled_rim_detail_cubemap_global_lit_modspec_overlay_and_crystal_match_7029() {
    use glam::Vec3;
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let pages = [
        pixel_page(PageFormat::Rgba8UnormSrgb, &[128, 128, 128, 255]),
        pixel_page(PageFormat::Rgba8UnormSrgb, &[0, 255, 0, 255]),
        pixel_page(PageFormat::Rgba8UnormSrgb, &[128, 128, 128, 64]),
    ];
    let mut renderer =
        Renderer::new(&device, &queue, config, &simple_scene(&pages, &[], &[])).unwrap();

    // Admit two distinct cubemaps: exterior orange [255, 80, 0] and interior blue [0, 80, 255].
    let ext_cube_bytes = [255u8, 80, 0, 255].repeat(6);
    let int_cube_bytes = [0u8, 80, 255, 255].repeat(6);
    let ext_cube = renderer
        .admit_cube_page(
            ResidencyKey::from_tagged(b"test.cube.ext", b"1"),
            None,
            &Page {
                size: [1, 1],
                display: [1, 1],
                layers: 6,
                mips: 1,
                format: PageFormat::Rgba8UnormSrgb,
                data: &ext_cube_bytes,
            },
        )
        .unwrap();
    let int_cube = renderer
        .admit_cube_page(
            ResidencyKey::from_tagged(b"test.cube.int", b"1"),
            None,
            &Page {
                size: [1, 1],
                display: [1, 1],
                layers: 6,
                mips: 1,
                format: PageFormat::Rgba8UnormSrgb,
                data: &int_cube_bytes,
            },
        )
        .unwrap();

    let quad = [
        uv_vertex(-100, -100, [0.0, 0.0]),
        uv_vertex(100, -100, [1.0, 0.0]),
        uv_vertex(100, 100, [1.0, 1.0]),
        uv_vertex(-100, 100, [0.0, 1.0]),
    ];
    let indices = [0u32, 1, 2, 0, 2, 3];
    let page_mat = |p: u32| {
        Material::unlit(Image {
            page: PageId::new(p),
            layer: 0,
        })
    };

    // 1. Hero unscaled ambient_color1 rim tint + F_DETAIL + F_SPECULAR_CUBE_MAP.
    let hero_rim = renderer
        .admit_material(
            ResidencyKey::from_tagged(b"test.mat", b"hero_rim"),
            Material {
                surface: Surface::Hero,
                rim: [2.0, 2.0, 2.0],
                rim_floor: 1.0,
                specular_scale: 0.0,
                ..page_mat(0)
            },
        )
        .unwrap();
    let hero_detail_cube = renderer
        .admit_material(
            ResidencyKey::from_tagged(b"test.mat", b"hero_dc"),
            Material {
                surface: Surface::Hero,
                specular: [1.0, 1.0, 1.0],
                specular_scale: 0.0,
                detail: Some(Image {
                    page: PageId::new(1),
                    layer: 0,
                }),
                detail_params: [1.0, 1.0, 1.0, 1.0],
                detail_offset_rot_mode: [0.0, 0.0, 0.0, 3.0], // blend mode
                detail_tint: [1.0, 1.0, 1.0],
                cube_map_exterior: Some(ext_cube),
                env_params: [1.0, 1.0, 0.0, 0.0],
                ..page_mat(0)
            },
        )
        .unwrap();
    // 2. GlobalLit F_MODULATE_SPECULAR_BY_ALPHA: off vs on.
    let gl_spec_plain = renderer
        .admit_material(
            ResidencyKey::from_tagged(b"test.mat", b"gl_plain"),
            Material {
                surface: Surface::GlobalLit,
                blend: Blend::Alpha,
                specular: [2.0, 2.0, 2.0],
                exponent: 0.0,
                modulate_specular_by_alpha: false,
                ..page_mat(2)
            },
        )
        .unwrap();
    let gl_spec_mod = renderer
        .admit_material(
            ResidencyKey::from_tagged(b"test.mat", b"gl_mod"),
            Material {
                surface: Surface::GlobalLit,
                blend: Blend::Alpha,
                specular: [2.0, 2.0, 2.0],
                exponent: 0.0,
                modulate_specular_by_alpha: true,
                ..page_mat(2)
            },
        )
        .unwrap();
    // 3. Crystal with separate exterior (orange) & interior (blue) cubemaps.
    let crystal_mat = renderer
        .admit_material(
            ResidencyKey::from_tagged(b"test.mat", b"crystal"),
            Material {
                surface: Surface::Crystal,
                tint: [1.0, 1.0, 1.0, 0.66],
                specular: [0.0, 0.0, 0.0],
                cube_map_exterior: Some(ext_cube),
                cube_map_interior: Some(int_cube),
                env_params: [1.5, 1.5, 2.1, 0.0],
                ..page_mat(0)
            },
        )
        .unwrap();

    let mut admit_quad_model = |tag: &[u8], mat: MaterialId| {
        renderer
            .admit_model(
                ResidencyKey::from_tagged(b"test.mdl", tag),
                &Model {
                    capacity: 1,
                    bones: 1,
                    faces: 0,
                    parts: &[Part {
                        material: mat,
                        vertices: &quad,
                        indices: &indices,
                        near: 0,
                        far: None,
                    }],
                },
            )
            .unwrap()
            .0
    };
    let m_hero_rim = admit_quad_model(b"hero_rim", hero_rim);
    let m_hero_dc = admit_quad_model(b"hero_dc", hero_detail_cube);
    let m_gl_plain = admit_quad_model(b"gl_plain", gl_spec_plain);
    let m_gl_mod = admit_quad_model(b"gl_mod", gl_spec_mod);
    let m_crystal = admit_quad_model(b"crystal", crystal_mat);
    renderer.prepare().unwrap();

    let grazing_vp =
        (glam::camera::rh::proj::directx::perspective(45.0_f32.to_radians(), 1.0, 5.0, 1000.0)
            * glam::camera::rh::view::look_at_mat4(
                Vec3::new(0.0, -250.0, 45.0),
                Vec3::ZERO,
                Vec3::Z,
            ))
        .to_cols_array_2d();
    let headon_vp =
        (glam::camera::rh::proj::directx::orthographic(-100.0, 100.0, -100.0, 100.0, 1.0, 400.0)
            * glam::camera::rh::view::look_at_mat4(
                Vec3::new(0.0, 0.0, 200.0),
                Vec3::ZERO,
                Vec3::Y,
            ))
        .to_cols_array_2d();

    let mut seq = 0u64;
    let center = 4 * (8 * 16 + 8);
    let mut render_one = |model: ModelId, view: View| -> [u8; 3] {
        let id = InstanceId {
            model,
            slot: 0,
            generation: (seq + 1) as u32,
        };
        apply(
            &mut renderer,
            seq,
            &[
                Delta::Spawn(id, instance(0), &[Bone::IDENTITY]),
                fog(&[255]),
            ],
        )
        .unwrap();
        seq += 1;
        renderer.draw(view, &target).unwrap();
        let px = pollster::block_on(renderer.snapshot(&output))
            .unwrap()
            .color;
        apply(&mut renderer, seq, &[Delta::Despawn(id)]).unwrap();
        seq += 1;
        [px[center], px[center + 1], px[center + 2]]
    };

    // Hero unscaled ambient_color1 rim tint: blue unscaled ambient tints grazing rim blue.
    let mut v_rim = camera();
    v_rim.view_projection = grazing_vp;
    v_rim.eye = [0, -250 * UNIT, 45 * UNIT];
    v_rim.sun = [0.0, 0.0, 0.0];
    v_rim.ambient = [0.0, 0.0, 0.0];
    v_rim.environment = Some(Environment {
        ambient_unscaled: [0.1, 0.3, 1.0],
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        ..Environment::default()
    });
    let rim_px = render_one(m_hero_rim, v_rim);
    assert!(
        rim_px[2] > rim_px[0] + 60,
        "hero rim light must be tinted by unscaled ambient_color1: rim_px={rim_px:?}"
    );

    // Hero F_DETAIL (green) + F_SPECULAR_CUBE_MAP (orange): green diffuse + orange env reflection.
    let mut v_dc = camera();
    v_dc.view_projection = headon_vp;
    v_dc.eye = [0, 0, 200 * UNIT];
    v_dc.light_direction = [0.0, 0.0, 1.0];
    v_dc.sun = [1.0, 1.0, 1.0];
    v_dc.ambient = [0.0, 0.0, 0.0];
    let dc_px = render_one(m_hero_dc, v_dc);
    assert!(
        dc_px[1] > 140 && dc_px[0] > 100 && dc_px[2] < 40,
        "hero F_DETAIL green + orange F_SPECULAR_CUBE_MAP must lift G and R while keeping B low: dc_px={dc_px:?}"
    );

    // GlobalLit F_MODULATE_SPECULAR_BY_ALPHA: alpha=0.25 reduces specular on gl_mod vs gl_plain.
    let mut v_gl = v_dc;
    v_gl.sun = [0.05, 0.05, 0.05];
    v_gl.environment = Some(Environment {
        specular: [2.0, 2.0, 2.0],
        specular_direction: [0.0, 0.0, 1.0],
        specular_power: 28.0,
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        ..Environment::default()
    });
    let gl_plain_px = render_one(m_gl_plain, v_gl);
    let gl_mod_px = render_one(m_gl_mod, v_gl);
    assert!(
        gl_plain_px[0] > gl_mod_px[0] + 20,
        "F_MODULATE_SPECULAR_BY_ALPHA must attenuate specular by base alpha: plain={gl_plain_px:?} mod={gl_mod_px:?}"
    );

    // Crystal: head-on is interior-cubemap blue; grazing Fresnel shifts toward exterior orange!
    let mut v_cryst_head = v_dc;
    v_cryst_head.sun = [0.0, 0.0, 0.0];
    let cryst_head = render_one(m_crystal, v_cryst_head);
    let mut v_cryst_graze = v_rim;
    v_cryst_graze.environment = Some(Environment {
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        ..Environment::default()
    });
    let cryst_graze = render_one(m_crystal, v_cryst_graze);
    assert!(
        cryst_head[2] > cryst_head[0] + 50 && cryst_graze[0] > cryst_head[0] + 40,
        "crystal must show blue interior head-on and Fresnel exterior orange at grazing angle: head={cryst_head:?} graze={cryst_graze:?}"
    );
}

/// A `hero` surface of one colour under a green detail texture, lit head-on by `sun`.
fn detailed_surface(base: [u8; 3], mode: f32, strength: f32, sun: f32) -> [u8; 3] {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 8], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let [red, green, blue] = base;
    let base = [red, green, blue, 255];
    let pages = [
        Page {
            data: &base,
            ..pixel_page(PageFormat::Rgba8UnormSrgb, &[])
        },
        pixel_page(PageFormat::Rgba8UnormSrgb, &[0, 188, 0, 255]),
    ];
    let materials = [Material {
        surface: Surface::Hero,
        specular_scale: 0.0,
        detail: Some(Image {
            page: PageId::new(1),
            layer: 0,
        }),
        detail_params: [strength, 1.0, 1.0, 1.0],
        detail_offset_rot_mode: [0.0, 0.0, 0.0, mode],
        ..unlit(0)
    }];
    let quad = flat_quad(-1.0, 1.0, -1.0, 1.0, 0.5);
    let part = quad_part(0, &quad);
    let models = [static_model(&part)];
    let scene = simple_scene(&pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let spawn = Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]);
    apply(&mut renderer, 0, &[spawn, fog(&[255])]).unwrap();
    let view = View {
        sun: [sun; 3],
        ..camera()
    };
    renderer.draw(view, &target).unwrap();
    let picture = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let center = 4 * (4 * 8 + 4);
    [0, 1, 2].map(|channel| picture.color[center + channel])
}

/// Build 7029 names `hero.vfx`'s detail modes None, Add, Add Self Illum and Mod2X.
#[test]
fn hero_detail_adds_glows_or_doubles_as_its_mode_names_it() {
    const GREY: [u8; 3] = [128; 3];
    // Half of 188 over 128 is 182 of light added, and 92 and 128 of light doubled.
    for (mode, painted) in [(1.0, [128, 182, 128]), (3.0, [92, 128, 92])] {
        let detailed = detailed_surface(GREY, mode, 0.5, 1.0);
        let plain = detailed_surface(painted, mode, 0.0, 1.0);
        let close = detailed.iter().zip(plain).all(|(a, b)| a.abs_diff(b) <= 2);
        assert!(close, "mode {mode} shades {detailed:?}, not {plain:?}");
    }
    // Only the mode that glows shows without the sun.
    assert_eq!(detailed_surface(GREY, 1.0, 0.5, 0.0), [0; 3]);
    let [red, green, _] = detailed_surface(GREY, 2.0, 0.5, 0.0);
    assert!(green > red + 40, "glows {red} red and {green} green");
}

#[test]
fn specular_independence_zero_vs_one_matches_7029() {
    use glam::Vec3;
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 8], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let pages = [
        pixel_page(PageFormat::Rgba8UnormSrgb, &[20, 20, 20, 255]),
        pixel_page(PageFormat::Rgba8Unorm, &[255, 0, 0, 255]),
    ];
    let mat = Material {
        surface: Surface::GlobalLit,
        specular: [1.5, 1.5, 1.5],
        exponent: 8.0,
        masks: [
            None,
            Some(Image {
                page: PageId::new(1),
                layer: 0,
            }),
        ],
        ..unlit(0)
    };
    let quad = flat_quad(-100.0, 100.0, -100.0, 100.0, 0.0);
    let p0 = quad_part(0, &quad);
    let models = [static_model(&p0)];
    let mut renderer = Renderer::new(
        &device,
        &queue,
        config,
        &simple_scene(&pages, &[mat], &models),
    )
    .unwrap();
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(
                id(0, 1),
                Instance {
                    radius: 300,
                    ..instance(0)
                },
                &[Bone::IDENTITY],
            ),
            fog(&[255]),
        ],
    )
    .unwrap();

    let mut view = camera();
    view.view_projection =
        (glam::camera::rh::proj::directx::orthographic(-100.0, 100.0, -100.0, 100.0, 1.0, 400.0)
            * glam::camera::rh::view::look_at_mat4(
                Vec3::new(0.0, 0.0, 200.0),
                Vec3::ZERO,
                Vec3::Y,
            ))
        .to_cols_array_2d();
    view.eye = [0, 0, 200 * UNIT];
    view.light_direction = [0.0, 0.0, 1.0];
    // Pure blue ambient, zero sun: specular_independence=0 adds spec to albedo before ambient (blue highlight!),
    // while specular_independence=1 adds spec*sun_scale independently (white highlight!).
    view.sun = [0.0, 0.0, 0.0];
    view.ambient = [0.0, 0.0, 1.0];
    let base_env = Environment {
        ambient_direction: [0.0, 0.0, 1.0],
        shade: [0.0; 3],
        ground: [0.0; 3],
        specular: [1.0, 1.0, 1.0],
        specular_direction: [0.0, 0.0, 1.0],
        specular_power: 8.0,
        sun_scale: 2.0,
        fog_start: 10_000.0,
        fog_end: 20_000.0,
        ..Environment::default()
    };
    view.environment = Some(Environment {
        specular_independence: 0.0,
        ..base_env
    });
    renderer.draw(view, &target).unwrap();
    let dep = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;

    view.environment = Some(Environment {
        specular_independence: 1.0,
        ..base_env
    });
    renderer.draw(view, &target).unwrap();
    let indep = pollster::block_on(renderer.snapshot(&output))
        .unwrap()
        .color;

    assert!(
        dep[2] > 150 && dep[0] < 30,
        "specular_independence=0 must multiply white specular by blue ambient: {:?}",
        &dep[0..3]
    );
    assert!(
        indep[0] > 180 && indep[1] > 180 && indep[2] > 180,
        "specular_independence=1 must add white specular*sun_scale independently of ambient: {:?}",
        &indep[0..3]
    );
}

/// A surface seen straight on that no sun nor sky lights, only a highlight from behind the viewer.
fn highlighted(pages: &[Page<'_>], material: Material, corners: &[Vertex]) -> [u8; 3] {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 8], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let part = quad_part(0, corners);
    let materials = [material];
    let models = [static_model(&part)];
    let scene = simple_scene(pages, &materials, &models);
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    let spawn = Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]);
    apply(&mut renderer, 0, &[spawn, fog(&[255])]).unwrap();
    let view = View {
        sun: [0.0; 3],
        ambient: [0.0; 3],
        environment: Some(Environment {
            ambient_direction: [0.0, 0.0, 1.0],
            shade: [0.0; 3],
            ground: [0.0; 3],
            specular: [1.0; 3],
            specular_direction: [0.0, 0.0, 1.0],
            specular_power: 1.0,
            specular_independence: 1.0,
            sun_scale: 2.0,
            fog_start: 10_000.0,
            fog_end: 20_000.0,
            ..Environment::default()
        }),
        ..camera()
    };
    renderer.draw(view, &target).unwrap();
    let picture = pollster::block_on(renderer.snapshot(&output)).unwrap();
    let center = 4 * (4 * 8 + 4);
    [0, 1, 2].map(|channel| picture.color[center + channel])
}

/// Build 7029 has what shines of a blade of grass in the green of its map. In that of any other
/// surface it is what glows, and what shines is in red.
#[test]
fn grass_shines_by_the_green_of_its_map_and_does_not_glow_by_it() {
    let shaded = |map: &'static [u8], shines_by_green, specular| {
        let pages = [
            pixel_page(PageFormat::Rgba8UnormSrgb, &[180, 180, 180, 255]),
            pixel_page(PageFormat::Rgba8Unorm, map),
        ];
        let map = Image {
            page: PageId::new(1),
            layer: 0,
        };
        let material = Material {
            surface: Surface::GlobalLit,
            specular: [specular; 3],
            masks: [None, Some(map)],
            shines_by_green,
            ..unlit(0)
        };
        let quad = flat_quad(-1.0, 1.0, -1.0, 1.0, 0.5);
        highlighted(&pages, material, &quad)
    };
    let (red, green): (&[u8], &[u8]) = (&[255, 0, 0, 255], &[0, 255, 0, 255]);
    assert_eq!(shaded(green, true, 0.0), [0; 3]);
    assert!(shaded(green, true, 1.0)[0] > 150);
    assert_eq!(shaded(red, true, 1.0), [0; 3]);
    assert!(shaded(green, false, 0.0)[0] > 150);
}

/// The first level of the texture is white and the second black, and the size it is drawn at is
/// halfway between the two.
#[test]
fn a_texture_may_be_drawn_with_a_sharper_level_than_fits() {
    const LEVELS: [u8; 20] = {
        let mut texels = [0; 20];
        let mut byte = 0;
        while byte < 20 {
            texels[byte] = if byte < 16 || byte % 4 == 3 { 255 } else { 0 };
            byte += 1;
        }
        texels
    };
    let page = Page {
        size: [2, 2],
        display: [2, 2],
        layers: 1,
        mips: 2,
        format: PageFormat::Rgba8UnormSrgb,
        data: &LEVELS,
    };
    let drawn = |mip_scale| {
        let mut quad = flat_quad(-1.0, 1.0, -1.0, 1.0, 0.5);
        // As many texels as pixels, times the square root of two.
        let side = 4.0 * std::f32::consts::SQRT_2;
        let corners = [[0.0, 0.0], [side, 0.0], [side, side], [0.0, side]];
        for (vertex, uv) in quad.iter_mut().zip(corners) {
            vertex.uv = uv;
        }
        let material = Material {
            mip_scale,
            ..unlit(0)
        };
        highlighted(&[page], material, &quad)
    };
    let [between, ..] = drawn(1.0);
    assert!((180..=196).contains(&between), "{between}");
    assert_eq!(drawn(std::f32::consts::FRAC_1_SQRT_2), [255; 3]);
}

#[test]
fn map_without_water_runs_zero_water_or_reflection_passes() {
    use glam::Vec3;
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([16, 16], Batching::Direct);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());

    let pages = [white(), flat_normal_page()];
    let dry_mat = Material {
        surface: Surface::GlobalLit,
        ..unlit(0)
    };
    let w_mat = water_material(1, base_water());
    let dry_quad = flat_quad(-50.0, 50.0, -50.0, 50.0, 0.0);
    let water_quad = flat_quad(-50.0, 50.0, -50.0, 50.0, 0.0);
    let p_dry = quad_part(0, &dry_quad);
    let p_water = quad_part(1, &water_quad);
    let dry_model = [static_model(&p_dry)];
    let mut dry_only = Renderer::new(
        &device,
        &queue,
        config,
        &simple_scene(&pages, &[dry_mat], &dry_model),
    )
    .unwrap();
    let wide = Instance {
        radius: 100,
        ..instance(0)
    };
    apply(
        &mut dry_only,
        0,
        &[Delta::Spawn(id(0, 1), wide, &[Bone::IDENTITY]), fog(&[255])],
    )
    .unwrap();

    let vp =
        (glam::camera::rh::proj::directx::perspective(45.0_f32.to_radians(), 1.0, 5.0, 1000.0)
            * glam::camera::rh::view::look_at_mat4(
                Vec3::new(0.0, -200.0, 120.0),
                Vec3::ZERO,
                Vec3::Z,
            ))
        .to_cols_array_2d();
    let mut view = camera();
    view.view_projection = vp;
    view.light_projection = vp;
    view.eye = [0, -200 * UNIT, 120 * UNIT];
    let dry_stats = dry_only.draw(view, &target).unwrap();
    // 1 opaque + 1 atmosphere + 1 composite = 3 draws (zero reflection/water).
    assert_eq!(dry_stats.draws, 3);

    // Scene WITH water: off-frustum water runs zero reflection/water passes; visible water adds both.
    let with_water_models = [static_model(&p_dry), static_model(&p_water)];
    let mut with_water = Renderer::new(
        &device,
        &queue,
        config,
        &simple_scene(&pages, &[dry_mat, w_mat], &with_water_models),
    )
    .unwrap();
    let water_id = InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation: 1,
    };
    let behind_camera = Instance {
        from: Transform {
            origin: [0, -1000 * UNIT, 0],
            ..Transform::IDENTITY
        },
        to: Transform {
            origin: [0, -1000 * UNIT, 0],
            ..Transform::IDENTITY
        },
        radius: 60,
        tint: [1.0; 4],
        cut: None,
    };
    apply(
        &mut with_water,
        0,
        &[
            Delta::Spawn(id(0, 1), wide, &[Bone::IDENTITY]),
            Delta::Spawn(water_id, behind_camera, &[Bone::IDENTITY]),
            fog(&[255]),
        ],
    )
    .unwrap();
    let offscreen_water_stats = with_water.draw(view, &target).unwrap();
    assert_eq!(
        offscreen_water_stats.draws, dry_stats.draws,
        "off-frustum water must skip both reflection and water passes"
    );

    let water_id_vis = InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation: 2,
    };
    apply(
        &mut with_water,
        1,
        &[
            Delta::Despawn(water_id),
            Delta::Spawn(water_id_vis, wide, &[Bone::IDENTITY]),
        ],
    )
    .unwrap();
    let visible_water_stats = with_water.draw(view, &target).unwrap();
    assert!(
        visible_water_stats.draws > dry_stats.draws,
        "visible water must execute reflection and water passes (dry={} visible={})",
        dry_stats.draws,
        visible_water_stats.draws
    );
}

#[test]
fn a_bucket_without_an_instance_in_view_takes_no_draw_call_in_either_batching_mode() {
    let (_gpu, device, queue) = device_and_queue();
    let pages = [white(), flat_normal_page()];
    let material = Material {
        surface: Surface::GlobalLit,
        ..unlit(0)
    };
    let quad = flat_quad(-1.0, 1.0, -1.0, 1.0, 0.0);
    let part = quad_part(0, &quad);
    let models = [static_model(&part), static_model(&part)];
    let second = |generation| InstanceId {
        model: ModelId::new(1),
        slot: 0,
        generation,
    };
    let away = Transform {
        origin: [5000 * UNIT, 0, 0],
        ..Transform::IDENTITY
    };
    let hidden = Instance {
        from: away,
        to: away,
        ..instance(0)
    };
    let draw_both = |batching| {
        let config = gpu::config([16, 16], batching);
        let output = gpu::output(&device, config);
        let target = output.create_view(&Default::default());
        let materials = [material];
        let scene = simple_scene(&pages, &materials, &models);
        let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
        let color = |renderer: &Renderer| {
            pollster::block_on(renderer.snapshot(&output))
                .unwrap()
                .color
        };
        let spawn = [
            Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(second(1), hidden, &[Bone::IDENTITY]),
            fog(&[255]),
        ];
        apply(&mut renderer, 0, &spawn).unwrap();
        let outside = renderer.draw(camera(), &target).unwrap().draws;
        let before = color(&renderer);
        // An unchanged view keeps the last cull and has to skip the same bucket again.
        let idle = renderer.draw(camera(), &target).unwrap().draws;
        let enter = [
            Delta::Despawn(second(1)),
            Delta::Spawn(second(2), instance(0), &[Bone::IDENTITY]),
        ];
        apply(&mut renderer, 1, &enter).unwrap();
        let inside = renderer.draw(camera(), &target).unwrap().draws;
        ([outside, idle, inside], before)
    };
    let (direct, direct_color) = draw_both(Batching::Direct);
    let (indirect, indirect_color) = draw_both(Batching::Indirect);
    assert_eq!(indirect, direct);
    assert_eq!(direct, [direct[0], direct[0], direct[0] + 1]);
    assert_eq!(indirect_color, direct_color);
}

#[test]
fn bloom_and_reflection_targets_resize_cleanly_at_1080p_and_4k() {
    let (_gpu, device, queue) = device_and_queue();
    let mut config = gpu::config([32, 32], Batching::Direct);
    config.max_bytes = 512 << 20;
    let pages = [
        white(),
        flat_normal_page(),
        pixel_page(PageFormat::Rgba8Unorm, &[0, 255, 255, 255]),
    ];
    let glow_mat = Material {
        surface: Surface::GlobalLit,
        specular_bloom: 1.0,
        masks: [
            None,
            Some(Image {
                page: PageId::new(2),
                layer: 0,
            }),
        ],
        ..unlit(0)
    };
    let w_mat = water_material(1, base_water());
    let quad = flat_quad(-1.0, 1.0, -1.0, 1.0, 0.5);
    let p0 = quad_part(0, &quad);
    let p1 = quad_part(1, &quad);
    let models = [static_model(&p0), static_model(&p1)];
    let mut renderer = Renderer::new(
        &device,
        &queue,
        config,
        &simple_scene(&pages, &[glow_mat, w_mat], &models),
    )
    .unwrap();
    apply(
        &mut renderer,
        0,
        &[
            Delta::Spawn(id(0, 1), instance(0), &[Bone::IDENTITY]),
            Delta::Spawn(
                InstanceId {
                    model: ModelId::new(1),
                    slot: 0,
                    generation: 1,
                },
                instance(0),
                &[Bone::IDENTITY],
            ),
            fog(&[255]),
        ],
    )
    .unwrap();
    let mut view = camera();
    view.environment = Some(Environment {
        bloom_scale: 4.0,
        fog_start: 100.0,
        fog_end: 200.0,
        ..Environment::default()
    });
    for size in [[1920, 1080], [3840, 2158]] {
        renderer.resize(size).unwrap();
        assert_eq!(renderer.size(), size);
        let resized_cfg = gpu::config(size, Batching::Direct);
        let out = gpu::output(&device, resized_cfg);
        let target = out.create_view(&Default::default());
        let stats = renderer.draw(view, &target).unwrap();
        assert!(
            stats.draws >= 6,
            "water + bloom + atmosphere + composite must run at {size:?}"
        );
    }
}

#[test]
fn set_point_lights_rejects_above_64_with_draw_budget() {
    let (_gpu, device, queue) = device_and_queue();
    let config = gpu::config([8, 8], Batching::Direct);
    let mut renderer =
        Renderer::new(&device, &queue, config, &simple_scene(&[], &[], &[])).unwrap();
    let lights: Vec<PointLightDraw> = (0..=(MAX_VISIBLE_POINT_LIGHTS as u32))
        .map(|id| PointLightDraw {
            id,
            origin: [0.0, 0.0, 128.0],
            radius: 300.0,
            color: [1.0, 0.5, 0.2],
            start_falloff: 0.5,
        })
        .collect();
    assert_eq!(
        renderer.set_point_lights(&lights),
        Err(Error::DrawBudget("visible point lights"))
    );
    assert!(
        renderer
            .set_point_lights(&lights[..MAX_VISIBLE_POINT_LIGHTS])
            .is_ok()
    );
}
