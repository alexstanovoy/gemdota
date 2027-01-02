use dotaoss_proto::{AbilityId, EntityId, EventKind, Team, Vec2, WorldView};
use gemdota_engine::api::{Clock, EffectStream, TickRate};
use gemdota_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota_particles::{
    self as fx,
    gpu::compute::{Evaluator, Launch},
};
use gemdota_testkit::{Expected, Manual, expect, particles::install};

#[path = "../../../gemdota_particles/tests/support/device.rs"]
pub(super) mod device;

fn adapter() -> wgpu::Adapter {
    gemdota_present::gpu::headless_adapter().expect("headless adapter")
}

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
    let limits = wgpu::Limits {
        max_storage_buffers_per_shader_stage: 5,
        ..Default::default()
    };
    let ctx = super::device::own_device("e2e-effects-5-storage", limits, false);
    let (device, queue) = (ctx.device.clone(), ctx.queue.clone());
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
    use gemdota_client::{Client, effects::EffectStage};
    use gemdota_engine::api::{Duration, TerrainGrid};
    use gemdota_feed::Match;
    use gemdota_testkit::Server;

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
            gemdota_client::effects::EffectHydrationScope::default(),
            &mut gemdota_client::hydrate::Hydrated::default(),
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

#[test]
fn flagbearer_creeps_spawn_banner_and_ring_vfx_for_both_sides_and_all_tiers() {
    use dotaoss_proto::{Fixed, HeroId, MatchClock, SlotId, Tick, Ticks, UnitKind, UnitTemplateId};
    use gemdota_client::{
        Client,
        cast::{ActorPoses, Cast},
        effects::{
            EffectHydrationScope, EffectStage, EffectSyncContext, MapView, SelectionRingInputs,
        },
        fog::FogGrid,
        hydrate::Hydrated,
    };
    use gemdota_engine::api::{Duration, GameTime, TerrainGrid};
    use gemdota_feed::Match;
    use gemdota_particles::CpIndex;
    use gemdota_testkit::Server;
    use std::collections::{BTreeMap, BTreeSet};

    let templates = [
        (
            "npc_dota_creep_goodguys_flagbearer",
            Team::Radiant,
            "particles/props/creep_banners/radiant_creep_banner.vpcf",
            "particles/props/creep_banners/radiant_creep_banner_ring.vpcf",
        ),
        (
            "npc_dota_creep_goodguys_flagbearer_upgraded",
            Team::Radiant,
            "particles/props/creep_banners/radiant_creep_banner.vpcf",
            "particles/props/creep_banners/radiant_creep_banner_ring.vpcf",
        ),
        (
            "npc_dota_creep_goodguys_flagbearer_upgraded_mega",
            Team::Radiant,
            "particles/props/creep_banners/radiant_creep_banner.vpcf",
            "particles/props/creep_banners/radiant_creep_banner_ring.vpcf",
        ),
        (
            "npc_dota_creep_badguys_flagbearer",
            Team::Dire,
            "particles/props/creep_banners/dire_creep_banner.vpcf",
            "particles/props/creep_banners/dire_creep_banner_ring.vpcf",
        ),
        (
            "npc_dota_creep_badguys_flagbearer_upgraded",
            Team::Dire,
            "particles/props/creep_banners/dire_creep_banner.vpcf",
            "particles/props/creep_banners/dire_creep_banner_ring.vpcf",
        ),
        (
            "npc_dota_creep_badguys_flagbearer_upgraded_mega",
            Team::Dire,
            "particles/props/creep_banners/dire_creep_banner.vpcf",
            "particles/props/creep_banners/dire_creep_banner_ring.vpcf",
        ),
    ];

    let native = super::deterministic_capture::native_harness();
    let mut options = gemdota_cooker::CookOptions::for_map(
        gemdota_testkit::resolve_dota_dir(),
        gemdota_cooker::MapChoice::Demo,
        gemdota_cooker::HeroSelection::List(Vec::new()),
    );
    options.tier = native.asset_tier();
    options.include_world = false;
    options.include_hud = false;
    options.include_audio = false;
    options.include_all_units = false;
    options.extra_templates = templates
        .iter()
        .map(|&(name, _, _, _)| name.to_owned())
        .collect();
    let pack_dir = super::pack_cache::ensure_dual_pack(&options);
    let now = Clock::new(Manual::default()).now().unwrap();
    let mut client = Client::new(Match::network(), now, [640, 360]);
    native
        .mount_pack_cached(&mut client, now, &pack_dir)
        .expect("mount flagbearer pack");

    let mut hydrated = Hydrated::default();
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
            EffectHydrationScope::default(),
            &mut hydrated,
        );
    }

    let (base_unit, players) = {
        let server = Server::demo();
        let [mut radiant, _dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        let snap = radiant.frame().snapshot().clone();
        let unit = snap
            .units
            .iter()
            .find(|u| u.team == Team::Radiant && u.kind == UnitKind::Hero)
            .expect("base unit")
            .clone();
        (unit, snap.players)
    };

    let units: Vec<_> = templates
        .iter()
        .enumerate()
        .map(|(idx, &(key, team, _, _))| {
            let mut u = base_unit.clone();
            u.id = EntityId::new(9400 + idx as u32, 1);
            u.kind = UnitKind::CreepFlagbearer;
            u.team = team;
            u.owner = None;
            u.hero = None;
            u.template = UnitTemplateId::of_key(key);
            u.pos = Vec2::from_ints(-250 + (idx as i32) * 100, 0);
            u
        })
        .collect();

    let rate = TickRate::new(30).unwrap();
    let mut world = start_live_seat(rate, Team::Radiant, 1, now);
    let t1 = now.after(Duration::from_nanos(100_000_000)).unwrap();
    let view = WorldView {
        tick: Tick::new(1),
        clock: MatchClock {
            game: 60 * 30,
            day: Ticks::new(1),
            ..Default::default()
        },
        viewer: Some(Team::Radiant),
        players,
        units: units.clone(),
        ..Default::default()
    };
    let terrain = TerrainGrid::flat(Fixed::from_int(128));
    ingest_tick(&mut world, t1, view, Vec::new(), |ctx| {
        stage.observe_tick(&terrain, &ctx);
    })
    .expect("ingest flagbearer tick");

    let frame = world.sample(t1).expect("sampled flagbearer frame");
    let mut cast = Cast::default();
    cast.sync_rigs(&mut hydrated, client.session().app(), &frame);
    let combat_meta = BTreeMap::new();
    let _ = cast.stage_actors(&frame, &terrain, &combat_meta, &mut |_| {});

    let fog = FogGrid::new(4);
    let game_micros = frame.game_time().micros();
    let poses = ActorPoses::new(&cast, GameTime::from_micros(game_micros));
    let _ = stage.sync_frame(EffectSyncContext {
        frame: Some(&frame),
        terrain: &terrain,
        game_micros,
        selection: SelectionRingInputs {
            seat: Some(SlotId::of::<0>()),
            viewer_team: Some(Team::Radiant),
            primary_unit: None,
            selected_units: &[],
            hovered_unit: None,
            combat_meta: &combat_meta,
        },
        cast_range: None,
        cast_aims: Vec::new(),
        poses: &poses,
        cues: Vec::new(),
        markers: Vec::new(),
        world_props: Vec::new(),
        view: MapView {
            focus: Vec2::ZERO,
            fog: &fog,
            bounds: None,
        },
        falls: Vec::new(),
        pings: Vec::new(),
    });

    let mut banner_count = 0usize;
    let mut ring_count = 0usize;
    let mut banner_has_model_renderer = true;
    let mut banner_above_feet = true;
    let mut ring_at_ground = true;
    let mut seen_systems: BTreeSet<String> = BTreeSet::new();
    for eff in stage.live_effects() {
        let path = &*eff.tree.definition.path;
        seen_systems.insert(path.to_owned());
        let cp0 = eff.points[CpIndex::ORIGIN].pos;
        if path.ends_with("_creep_banner.vpcf") {
            banner_count += 1;
            banner_has_model_renderer &= !eff.tree.models.is_empty();
            banner_above_feet &= cp0.z > 128.0;
        } else if path.ends_with("_creep_banner_ring.vpcf") {
            ring_count += 1;
            ring_at_ground &= (cp0.z - 128.0).abs() < 1.0;
        }
    }

    let expected_systems: BTreeSet<String> = [
        "particles/props/creep_banners/radiant_creep_banner.vpcf",
        "particles/props/creep_banners/radiant_creep_banner_ring.vpcf",
        "particles/props/creep_banners/dire_creep_banner.vpcf",
        "particles/props/creep_banners/dire_creep_banner_ring.vpcf",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    expect(
        (
            banner_count,
            ring_count,
            banner_has_model_renderer,
            banner_above_feet,
            ring_at_ground,
            expected_systems.is_subset(&seen_systems),
        ),
        Expected::contract(
            "all 6 Radiant & Dire flagbearer creep templates emit both their banner particle on attach_banner (with banner 3D model) and ground ring particle at origin",
            (6, 6, true, true, true, true),
        ),
    );
}
