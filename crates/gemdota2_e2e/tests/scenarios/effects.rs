use bota_proto::{AbilityId, EntityId, EventKind, Team, Vec2, WorldView};
use gemdota2_engine::api::{Clock, EffectStream, TickRate};
use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota2_particles::{
    self as fx,
    gpu::compute::{Evaluator, Launch},
};
use gemdota2_testkit::{Expected, Manual, expect, particles::install};

#[path = "../../../gemdota2_particles/tests/support/device.rs"]
pub(super) mod device;

#[test]
fn a_signed_pregame_release_survives_the_horn_on_cpu_and_compute() {
    let now = Clock::new(Manual::default()).now().unwrap();
    let mut world = start_live_seat(TickRate::synthetic(20).unwrap(), Team::Radiant, 3, now);
    let actor = EntityId {
        idx: 12,
        generation: 4,
    };
    let events = vec![
        EventKind::LevelUp {
            unit: actor,
            level: 6,
        },
        EventKind::AbilityCast {
            caster: actor,
            ability: AbilityId::CHRONOSPHERE,
            point: Some(Vec2::from_ints(-512, 256)),
            target: None,
            facing: None,
            level: Some(1),
            audience: None,
        },
    ];
    let mut effects = EffectStream::default();
    let mut release = None;
    let view = WorldView {
        tick: 1,
        viewer: Some(Team::Radiant),
        ..Default::default()
    };
    ingest_tick(&mut world, now, view, events, |context| {
        let cast = context.casts().next().unwrap();
        let start = effects
            .start(cast.fact(), cast.caster(), 1, true)
            .unwrap()
            .unwrap();
        release = Some((start, cast.point().unwrap(), cast.fact().occurrence().id()));
    })
    .unwrap();
    let (start, point, key) = release.unwrap();
    expect(
        (start.at.micros(), key),
        Expected::contract(
            "two ticks before horn, second edge on tick one",
            (-100_000, (1u64 << 32) | 1),
        ),
    );

    // Same explicit fixture inputs on each path. Signed positions exercise
    // the noise lattice. No fabricated control point enters the live engine.
    let archive = install();
    let tree = fx::bridge::compile(&archive.hero("faceless_void_chronosphere"), archive).unwrap();
    let mut points = fx::ControlPoints::default();
    points.set_transform(
        fx::CpIndex::ORIGIN,
        fx::Vec3::new(point.x.to_f32(), point.y.to_f32(), 0.),
        fx::Quat::IDENTITY,
    );
    points.set_transform(
        fx::CpIndex::new(1).unwrap(),
        fx::Vec3::splat(300.),
        fx::Quat::IDENTITY,
    );
    let mut cpu = fx::CpuParticleSim::new(tree.definition.clone(), start, &points);
    let (device, queue) = device::device();
    let mut compute = Evaluator::new(
        &device,
        &queue,
        &[Launch {
            definition: tree.definition,
            start,
            points: &points,
        }],
    )
    .unwrap();
    let mut expected = fx::gpu::State::default();
    let mut live = false;
    for micros in [-100_000, -53_000, -1, 0, 0, 10_000, 100_000, 200_000] {
        let at = fx::GameTime::from_micros(micros);
        cpu.advance(at, &points).unwrap();
        expected.capture(cpu.root());
        let stats = compute
            .dispatch(at, std::slice::from_ref(&points), &[], None)
            .unwrap();
        live |= stats.device_rows > 0;
        let bytes: &[u8] = bytemuck::cast_slice(&expected.particles);
        let read = device::read(
            &device,
            &queue,
            compute.output(),
            u64::from(stats.rows) * 128,
        );
        let mismatch = bytes.iter().zip(&read).position(|(a, b)| a != b);
        expect(
            (micros, read.len(), mismatch),
            Expected::self_check(
                "all live attributes agree across the signed clock boundary",
                (micros, bytes.len(), None),
            ),
        );
    }
    expect(
        live,
        Expected::contract("at least one drawable update on device", true),
    );
}

#[test]
fn the_channel_evaluator_declines_a_five_storage_buffer_device_before_allocating() {
    use fx::gpu::compute::Error;
    let (device, queue) = pollster::block_on(async {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = instance.request_adapter(&Default::default()).await.unwrap();
        adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_limits: wgpu::Limits {
                    max_storage_buffers_per_shader_stage: 5,
                    ..Default::default()
                },
                ..Default::default()
            })
            .await
            .unwrap()
    });
    expect(
        Evaluator::new(&device, &queue, &[]).err(),
        Expected::contract(
            "the sixth storage buffer preserves pre-fade alpha across dispatches",
            Some(Error::InsufficientBindings),
        ),
    );
}
