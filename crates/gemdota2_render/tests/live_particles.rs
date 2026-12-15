#![cfg(all(
    feature = "deterministic-render",
    feature = "snapshot",
    not(target_arch = "wasm32")
))]

#[path = "support/gpu.rs"]
mod gpu;
use gemdota2_particles::{
    self as fx,
    bridge::{self, Decoded, Resources},
    gpu::compute::{Evaluator, Launch},
};
use gemdota2_render::{
    particles::{LiveParticles, LiveSprite, SpriteDraw},
    *,
};
use heatel::{DirSource, Resource, Vpk};

struct Archive(DirSource, Vpk);
impl Resources for Archive {
    fn system(&self, path: &str) -> Result<Decoded, String> {
        let bytes = self
            .1
            .read_file(&self.0, &format!("{path}_c"))
            .map_err(|e| e.to_string())?;
        Decoded::read(&Resource::parse(&bytes).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    }
    fn resolve(&self, _: bridge::AssetKind, path: &str) -> Option<bridge::AssetId> {
        bridge::AssetId::new(self.1.get(&format!("{path}_c"))?.crc())
    }
    fn sequence_frames(&self, path: &str) -> Option<Vec<u32>> {
        let bytes = self.1.read_file(&self.0, &format!("{path}_c")).ok()?;
        Some(
            heatel::Texture::parse(&bytes)
                .ok()?
                .sheet()?
                .sequences
                .iter()
                .map(|s| s.frames.len() as u32)
                .collect(),
        )
    }
}

#[test]
fn evaluated_spell_spans_survive_both_buffer_swaps_and_match_all_cpu_words() {
    let source = DirSource::new(std::env::var_os("DOTA_DIR").unwrap());
    let vpk = Vpk::open(&source, "pak01_dir.vpk").unwrap();
    let archive = Archive(source, vpk);
    let path = archive
        .1
        .entries()
        .map(|e| e.path())
        .find(|p| p.ends_with("/faceless_void_chronosphere.vpcf_c"))
        .unwrap();
    let tree = bridge::compile(path.trim_end_matches("_c"), &archive).unwrap();
    let mut points = fx::ControlPoints::default();
    points.set_transform(fx::CpIndex::ORIGIN, fx::Vec3::ZERO, fx::Quat::IDENTITY);
    points.set_transform(
        fx::CpIndex::new(1).unwrap(),
        fx::Vec3::splat(300.),
        fx::Quat::IDENTITY,
    );
    let start = fx::Start {
        at: fx::GameTime::from_micros(0),
        id: fx::EffectId::new(7).unwrap(),
        variation: 0,
        held: true,
    };
    let (device, queue) = pollster::block_on(gpu::device());
    let mut evaluator = Evaluator::new(
        &device,
        &queue,
        &[Launch {
            definition: tree.definition.clone(),
            start,
            points: &points,
        }],
    )
    .unwrap();
    let mut cpu = fx::CpuParticleSim::new(tree.definition, start, &points);
    let mut reference = fx::gpu::State::default();
    let config = gpu::config([16, 16], Batching::Indirect);
    let output = gpu::output(&device, config);
    let target = output.create_view(&Default::default());
    let epoch = Epoch::new(5);
    let page = Page {
        size: [1, 1],
        display: [1, 1],
        format: PageFormat::Rgba8UnormSrgb,
        layers: 1,
        mips: 1,
        data: &[255; 4],
    };
    let scene = Scene {
        epoch,
        first_sequence: 0,
        pages: &[page],
        materials: &[],
        models: &[],
        overlay: None,
        fog_size: [1, 1],
    };
    let mut renderer = Renderer::new(&device, &queue, config, &scene).unwrap();
    renderer
        .apply(Batch {
            epoch,
            sequence: 0,
            changes: &[Delta::Fog {
                origin: [0; 2],
                size: [1; 2],
                visibility: &[255],
            }],
        })
        .unwrap();
    let identity = glam::Mat4::IDENTITY.to_cols_array_2d();
    let view = View {
        environment: None,
        sample: Sample::END,
        view_projection: identity,
        light_projection: identity,
        eye: [0, 0, 65536],
        light_direction: [0., 0., 1.],
        sun: [1.; 3],
        ambient: [0.; 3],
        fog_bounds: [-1., -1., 2., 2.],
        fog_light: 0.,
        exposure: 1.,
    };
    let mut checked = 0;
    for micros in [0, 16666, 33333, 50000] {
        let t = fx::GameTime::from_micros(micros);
        cpu.advance(t, &points).unwrap();
        reference.capture(cpu.root());
        evaluator
            .dispatch(t, std::slice::from_ref(&points), &[], None)
            .unwrap();
        let mut sprites = Vec::new();
        let mut expected = Vec::new();
        // Analytic one-texel probe of every drawable device span, in reverse
        // order to catch accidental copies of the whole output buffer.
        for span in evaluator
            .spans()
            .iter()
            .rev()
            .filter(|s| s.drawable && s.device && s.count != 0)
        {
            let node = reference.systems[span.system as usize];
            assert_eq!((span.first, span.count), (node.first_particle, node.live));
            expected.extend_from_slice(
                &reference.particles[span.first as usize..(span.first + span.count) as usize],
            );
            sprites.push(LiveSprite {
                effect: span.effect,
                system: span.system,
                draw: SpriteDraw {
                    page: PageId::new(0),
                    count: span.count,
                    blend: Blend::Alpha,
                    orientation: SpriteOrientation::Screen,
                    uv: [0., 0., 1., 1.],
                    ..Default::default()
                },
            });
        }
        if sprites.is_empty() {
            continue;
        }
        let live = LiveParticles {
            epoch,
            evaluator: &evaluator,
            sprites: &sprites,
        };
        renderer
            .draw_evaluated(view, GameTime::from_micros(micros), &target, live)
            .unwrap();
        let image = pollster::block_on(renderer.snapshot(&output)).unwrap();
        assert!(
            image.particle_rows == bytemuck::cast_slice::<_, u8>(&expected),
            "row bytes changed at {micros}"
        );
        assert_eq!(image.particles.len(), expected.len());
        assert_eq!(
            renderer.draw(view, &target),
            Err(Error::Invalid("current particle spans required"))
        );
        checked += image.particle_rows.len();
    }
    assert!(checked > 0);
    println!("matched {checked} bytes across drawable GPU spans");
}
