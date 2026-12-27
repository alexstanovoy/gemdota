use dotaoss_proto::{AbilityId, EntityId, EventKind, Team, Vec2, WorldView};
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
    let _gpu = super::gpu_permit();
    let now = Clock::new(Manual::default()).now().unwrap();
    let mut world = start_live_seat(TickRate::new(20).unwrap(), Team::Radiant, 3, now);
    let actor = EntityId::new(12, 4);
    let events = vec![
        EventKind::LevelUp {
            unit: actor,
            level: 6,
        },
        EventKind::AbilityCast {
            caster: actor,
            ability: AbilityId::CHRONOSPHERE,
            point: Some(Vec2::from_ints(-512, 256)),
            aim_end: None,
            target: None,
            facing: None,
            level: Some(1),
            audience: None,
        },
    ];
    let mut effects = EffectStream::default();
    let mut release = None;
    let view = WorldView {
        tick: dotaoss_proto::Tick::new(1),
        clock: dotaoss_proto::MatchClock {
            game: -2,
            day: dotaoss_proto::Ticks::new(1),
            ..Default::default()
        },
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
    let _gpu = super::gpu_permit();
    use fx::gpu::compute::Error;
    let ctx = pollster::block_on(gemdota2_present::gpu::request_headless_with_limits(
        Some("e2e-effects-5-storage"),
        wgpu::Limits {
            max_storage_buffers_per_shader_stage: 5,
            ..Default::default()
        },
        false,
    ))
    .unwrap();
    let (device, queue) = (ctx.device, ctx.queue);
    expect(
        Evaluator::new(&device, &queue, &[]).err(),
        Expected::contract(
            "the sixth storage buffer preserves pre-fade alpha across dispatches",
            Some(Error::InsufficientBindings),
        ),
    );
}

#[test]
fn effect_stage_stays_bounded_across_many_one_shot_casts_and_retirements() {
    use dotaoss_proto::{HeroId, UnitKind};
    use gemdota2_client::{Client, effects::EffectStage};
    use gemdota2_engine::api::{Duration, TerrainGrid};
    use gemdota2_feed::Match;
    use gemdota2_testkit::Server;

    let native = super::deterministic_capture::native_harness();
    let fx = super::deterministic_capture::fixture(native);
    let now = Clock::new(Manual::default()).now().unwrap();
    let mut client = Client::new(Match::network(), now, [640, 360]);
    native
        .mount_pack_cached(&mut client, now, &fx.pack_dir)
        .expect("mount cached pack");

    let mut stage = EffectStage::default();
    {
        let app = client.session().app();
        let pack = app.pack().expect("pack mounted");
        let assets = app.assets().expect("assets mounted");
        let desc = app.match_descriptor().expect("match descriptor mounted");
        stage.hydrate_scoped(
            pack,
            assets,
            desc,
            gemdota2_client::effects::EffectHydrationScope::default(),
            &mut gemdota2_client::hydrate::Hydrated::default(),
        );
    }

    let actor_unit = {
        let server = Server::demo();
        let [mut radiant, _dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        radiant
            .frame()
            .snapshot()
            .units
            .iter()
            .find(|u| u.team == Team::Radiant && u.kind == UnitKind::Hero)
            .expect("radiant Axe unit")
            .clone()
    };
    let actor = actor_unit.id;

    let rate = TickRate::new(30).unwrap();
    let mut world = start_live_seat(rate, Team::Radiant, 1, now);
    let terrain = TerrainGrid::default();
    let tick_ns = 1_000_000_000_u64 / 30;
    let mut max_active = 0usize;

    for tick in 1..=100_u32 {
        let at = now
            .after(Duration::from_nanos(u64::from(tick) * tick_ns))
            .unwrap();
        let view = WorldView {
            tick: dotaoss_proto::Tick::new(tick),
            clock: dotaoss_proto::MatchClock {
                game: tick as i32 - 1,
                day: dotaoss_proto::Ticks::new(tick),
                ..Default::default()
            },
            viewer: Some(Team::Radiant),
            units: vec![actor_unit.clone()],
            ..Default::default()
        };
        let events = vec![EventKind::AbilityCast {
            caster: actor,
            ability: AbilityId::BERSERKERS_CALL,
            point: None,
            aim_end: None,
            target: None,
            facing: None,
            level: Some(1),
            audience: None,
        }];
        ingest_tick(&mut world, at, view, events, |ctx| {
            stage.observe_tick(&terrain, &ctx);
        })
        .expect("ingest synthetic cast tick");
        max_active = max_active.max(stage.active_effect_count());
    }

    let remaining_ids: Vec<_> = stage.live_effects().map(|e| e.start.id).collect();
    let active_before_retire = stage.active_effect_count();
    let evicted = stage.evicted_effects();
    stage.retire_effects(&remaining_ids);
    let active_after_retire = stage.active_effect_count();

    expect(
        (
            stage.def_count() > 0,
            max_active <= 48,
            active_before_retire <= 48,
            evicted >= 52,
            active_after_retire,
        ),
        Expected::contract(
            "EffectStage stays strictly <= 48 across 100 casts and drops to 0 when retired",
            (true, true, true, true, 0),
        ),
    );
}
