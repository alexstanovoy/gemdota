//! End-to-end ability closure (animation, CPs, audio, child particles, Vulkan
//! rendering + HUD overlay), concealment / fog-of-war transitions, and
//! overlapping effect/cast lifetimes.
use super::{appearance::ActorPack, audio::local_call, device::verify_actor, ui};
use dotaoss_proto::{
    AbilityId, AbilitySlot, EntityId, HeroId, SlotId, Target, Team, Vec2, WorldView,
};
use gemdota2_anim as anim;
use gemdota2_audio as sound;
use gemdota2_engine::api::{
    Action, Clock, EffectStream, Input, OverlayCut, Panorama, TickRate, ability_key,
};
use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota2_particles::{
    self as fx,
    gpu::compute::{Evaluator, Launch},
};
use gemdota2_render::{
    self as gpu, Batch, Batching, Config, Delta, Epoch, GameTime, Instance, InstanceId, ModelId,
    Overlay, Page, PageId, Projection, Renderer, Sample, Scene, View,
    panorama::Publication,
    particles::{LiveParticles, LiveSprite, SpriteDraw},
};
use gemdota2_testkit::{Client, Expected, Install, Manual, Server, expect};

use super::effects::device as fx_device;

const LOCAL: SlotId = SlotId::of::<0>();
const SPELL: AbilityId = AbilityId::BERSERKERS_CALL;

#[test]
fn complete_ability_closes_animation_cps_sound_child_particles_and_vulkan_render() {
    let _gpu = super::gpu_permit();
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let frame = player.frame();
    let templates = [LOCAL, SlotId::of::<1>()]
        .map(|seat| frame.hero(seat).unwrap().observation().template.unwrap());
    ActorPack::cook(templates).deliver(&mut player);

    let actor = player.frame().hero(LOCAL).unwrap().observation().id;
    let stamp = player.frame().presented();
    player.act(Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }

    // Mount stock HUD, bind to the live frame, and cast slot 0.
    let at = player.now();
    let visible_abilities = player
        .frame()
        .hero(LOCAL)
        .unwrap()
        .observation()
        .abilities
        .len();
    let mut hud = ui::bar(visible_abilities);
    super::bind_hud(&mut hud, at, player.app()).unwrap();
    let stamp = player.frame().presented();
    player.act(Input::Play(
        stamp,
        Action::Cast(AbilitySlot::of::<0>(), Target::None),
    ));

    let rate = player.app().rate().unwrap();
    let hz = u64::from(rate.per_second());
    let (mut track, catalog, media, _follow, _name) = local_call(actor, rate);
    let mut effects = EffectStream::default();
    let mut windup_verified = false;
    let mut release = None;

    for _ in 0..rate.per_second() {
        Client::step_observing(&mut player, &mut other, |context| {
            track
                .commits(context, sound::Audience::Player(0), 0, |_| None)
                .unwrap();
            for cast in context
                .casts()
                .filter(|c| c.caster() == actor && c.ability() == SPELL)
            {
                let start = effects
                    .begin(cast.fact(), actor, 1, Some(2_000_000), true)
                    .unwrap()
                    .unwrap();
                release = Some((cast.fact().tick().index(), start));
            }
        });
        let now = player.now();
        let frame = player.app().sample(now).unwrap();
        if !windup_verified
            && let Some(windup) = frame.windup(actor)
            && windup.age.micros() > 0
        {
            let hero = frame.hero(LOCAL).unwrap();
            let art = player.app().appearance(&hero).unwrap();
            let graph =
                anim::SequenceGraph::read(&heatel::Resource::parse(&art.source.bytes).unwrap())
                    .unwrap();
            let install = Install::open();
            let script = |path| {
                heatel::keyvalues::parse_kv(
                    heatel::keyvalues::text(&install.read(path).unwrap()).unwrap(),
                )
                .unwrap()
            };
            let data = script("scripts/npc/npc_abilities.txt");
            let file = script("scripts/npc/heroes/npc_dota_hero_axe.txt");
            let unit_kv = file
                .get("DOTAHeroes")
                .unwrap()
                .get("npc_dota_hero_axe")
                .unwrap();
            let mut book =
                anim::CastBindings::new(&graph, anim::GestureSlots::new(0, 1, 2).unwrap());
            book.bind(
                ability_key(SPELL),
                data.get("DOTAAbilities").unwrap(),
                unit_kv,
                "axe_berserkers_call",
            )
            .unwrap();
            let binding = hero.cast_binding(&book).unwrap();
            let anim::ActivityLink::Model(activity) = binding.cast else {
                panic!("missing authored activity");
            };
            let clip = graph.variants(activity).unwrap()[0].sequence;
            let inputs = anim::PoseInputs::new(&graph);
            let cycle = windup
                .age
                .cycle(graph.duration(clip, &inputs).unwrap(), false);
            let mut sampler = anim::PoseSampler::new(&graph);
            sampler
                .layer(clip, cycle, anim::Weight::ONE, &inputs)
                .unwrap();
            verify_actor(player.app(), &frame, &graph, sampler.local());
            windup_verified = true;
        }
        if release.is_some() {
            break;
        }
    }

    expect(
        windup_verified,
        Expected::contract("authorized cast windup drives skinned vertices", true),
    );
    let (release_tick, start) = release.expect("authorized Berserker's Call release");

    // Verify authorized sound PCM at exact release onset.
    let onset = sound::Sample(u64::from(release_tick - 1) * 48_000 / hz);
    super::audio::verify_pcm(&mut track, &catalog, &media, onset);

    // Resolve authorized CP0 from the currently visible caster (never from stale state).
    let now = player.now();
    let frame = player.app().sample(now).unwrap();
    let origin = EffectStream::authorized_origin(&frame, actor).expect("visible caster origin");
    let archive = gemdota2_testkit::particles::install();
    let path = archive.hero("axe_beserkers_call_owner");
    let program = fx::bridge::compile(&path, archive).unwrap();
    expect(
        !program.definition.children.is_empty(),
        Expected::contract("installed spell particle tree includes child systems", true),
    );

    let mut points = fx::ControlPoints::default();
    points.set_transform(
        fx::CpIndex::ORIGIN,
        fx::Vec3::new(
            origin.xy[0] as f32 / 65536.0,
            origin.xy[1] as f32 / 65536.0,
            0.0,
        ),
        fx::Quat::IDENTITY,
    );
    points.set_transform(
        fx::CpIndex::new(1).unwrap(),
        fx::Vec3::splat(315.0),
        fx::Quat::IDENTITY,
    );

    let mut cpu = fx::CpuParticleSim::new(program.definition.clone(), start, &points);
    let (device, queue) = fx_device::device();
    let mut evaluator = Evaluator::new(
        &device,
        &queue,
        &[Launch {
            definition: program.definition,
            start,
            points: &points,
        }],
    )
    .unwrap();

    // Build a Vulkan renderer with both live particle pass and retained Panorama HUD overlay.
    super::bind_hud(&mut hud, now, player.app()).unwrap();
    let draw_list = hud.ui().draw_list();
    let mut panorama = Panorama::new(&draw_list, 512).unwrap();
    let mut raw_cut = OverlayCut::default();
    panorama
        .refresh(&mut raw_cut, &draw_list, |_| None)
        .unwrap();
    let mut hud_pub = Publication::default();
    hud_pub.update(raw_cut.summary(), raw_cut.masks(), raw_cut.ranges());

    let sprite_page = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: gpu::PageFormat::Rgba8UnormSrgb,
        data: &[255, 255, 255, 255],
    };
    let atlas_bytes = vec![0u8; 512 * 512];
    let atlas_page = Page {
        size: [512, 512],
        display: [512, 512],
        layers: 1,
        mips: 1,
        format: gpu::PageFormat::R8Unorm,
        data: &atlas_bytes,
    };
    let epoch = Epoch::new(frame.header().epoch);
    let config = Config {
        size: [128, 128],
        format: gpu::PageFormat::Rgba8UnormSrgb,
        shadow_size: 128,
        batching: Batching::Indirect,
        timestamps: false,
        max_bytes: 64 << 20,
    };
    let mut renderer = Renderer::new(
        &device,
        &queue,
        config,
        &Scene {
            epoch,
            first_sequence: 0,
            pages: &[sprite_page],
            materials: &[],
            models: &[],
            fog_size: [1, 1],
            overlay: Some(Overlay {
                pages: &[atlas_page],
                capacity: hud_pub.length.max(1),
            }),
        },
    )
    .unwrap();
    let mut initial = vec![Delta::Fog {
        origin: [0, 0],
        size: [1, 1],
        visibility: &[255],
    }];
    initial.extend(hud_pub.changes());
    renderer
        .apply(Batch {
            epoch,
            sequence: 0,
            changes: &initial,
        })
        .unwrap();

    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ability-e2e"),
        size: wgpu::Extent3d {
            width: 128,
            height: 128,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: gpu::to_wgpu_format(config.format),
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target = output.create_view(&Default::default());
    let [cx, cy] = origin.xy.map(|v| v as f32 / 65536.0);
    let clip = [
        [1.0 / 512.0, 0.0, 0.0, 0.0],
        [0.0, 1.0 / 512.0, 0.0, 0.0],
        [0.0, 0.0, -1.0 / 1024.0, 0.0],
        [-cx / 512.0, -cy / 512.0, 0.5, 1.0],
    ];
    let view = View {
        environment: None,
        sample: Sample::from_q16(frame.header().fraction),
        view_projection: clip,
        light_projection: clip,
        eye: [origin.xy[0], origin.xy[1], 512 << 16],
        light_direction: [0.0, 0.0, -1.0],
        sun: [1.0; 3],
        ambient: [1.0; 3],
        fog_bounds: [cx - 512.0, cy - 512.0, 1024.0, 1024.0],
        fog_light: 0.0,
        exposure: 1.0,
    };

    let mut saw_child_system = false;
    let mut rendered_particles = 0usize;
    let mut expected_state = fx::gpu::State::default();
    for offset_us in [0_i64, 16_666, 33_333, 66_666] {
        let t = fx::GameTime::from_micros(start.at.micros() + offset_us);
        cpu.advance(t, &points).unwrap();
        expected_state.capture(cpu.root());
        evaluator
            .dispatch(t, std::slice::from_ref(&points), &[], None)
            .unwrap();
        let mut sprites = Vec::new();
        for span in evaluator
            .spans()
            .iter()
            .filter(|s| s.drawable && s.count > 0)
        {
            if span.system > 0 {
                saw_child_system = true;
            }
            let node = expected_state.systems[span.system as usize];
            expect(
                (span.first, span.count),
                Expected::self_check(
                    "GPU span matches CPU preorder system span",
                    (node.first_particle, node.live),
                ),
            );
            sprites.push(LiveSprite {
                effect: span.effect,
                system: span.system,
                draw: SpriteDraw {
                    page: PageId::new(0),
                    count: span.count,
                    blend: gpu::Blend::Alpha,
                    orientation: gpu::SpriteOrientation::Screen,
                    uv: [0.0, 0.0, 1.0, 1.0],
                    ..Default::default()
                },
            });
        }
        if !sprites.is_empty() {
            renderer
                .draw_evaluated(
                    view,
                    GameTime::from_micros(t.micros()),
                    &target,
                    LiveParticles {
                        epoch,
                        evaluator: &evaluator,
                        sprites: &sprites,
                    },
                )
                .unwrap();
            let snap = pollster::block_on(renderer.snapshot(&output)).unwrap();
            rendered_particles = rendered_particles.max(snap.particles.len());
            expect(
                snap.color.iter().any(|&b| b > 0),
                Expected::contract("rendered spell frame has visible pixels", true),
            );
        }
    }
    expect(
        (saw_child_system, rendered_particles > 0),
        Expected::contract(
            "root and child particle systems evaluated and rendered on Vulkan",
            (true, true),
        ),
    );
}

#[test]
fn concealment_revokes_position_effects_sound_and_render_body_without_leaks() {
    let _gpu = super::gpu_permit();
    // 1. Live SoloMid fog-of-war: enemy hero starts concealed in Dire fountain.
    let solo = Server::solo();
    let [mut radiant, _dire] = solo.playing([HeroId::AXE, HeroId::PUDGE]);
    let rad_frame = radiant.frame();
    let dire_hero_visible = rad_frame
        .units()
        .any(|u| u.observation().team == Team::Dire && u.observation().hero.is_some());
    expect(
        (
            rad_frame.hero(SlotId::of::<1>()).is_none(),
            dire_hero_visible,
        ),
        Expected::contract(
            "enemy in fog of war never exposes hero slot or Dire hero sample to Radiant",
            (true, false),
        ),
    );
    drop(solo);

    // 2. Visible -> concealed -> re-emerged transition across World, EffectStream, Soundtrack, and GPU Projection.
    let demo = Server::demo();
    let [mut player, _other] = demo.playing([HeroId::AXE, HeroId::PUDGE]);
    let template_view = player.frame().snapshot().clone();
    let enemy = template_view
        .player(SlotId::of::<1>())
        .unwrap()
        .unit
        .unwrap();
    let enemy_key = gemdota2_engine::api::InstanceKey {
        slot: enemy.index(),
        generation: enemy.generation(),
    };

    let at = |ms: u64| {
        Clock::new(Manual {
            nanos: ms * 1_000_000,
        })
        .now()
        .unwrap()
    };

    let rate = TickRate::new(20).unwrap();
    let (mut track, _catalog, media, follow, _name) = local_call(enemy, rate);
    let mut world = start_live_seat(rate, Team::Radiant, 1, at(0));

    // Build minimal Projection pool (1 model, capacity 4) to verify GPU spawn/despawn.
    let (device, _queue) = fx_device::device();
    let scene = Scene {
        epoch: Epoch::new(0),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[gpu::Model {
            capacity: 4,
            bones: 0,
            faces: 0,
            parts: &[],
        }],
        fog_size: [1, 1],
        overlay: None,
    };
    let mut projection = Projection::new(&scene, &device.limits()).unwrap();
    let mut spawned = Vec::new();
    let mut despawned = Vec::new();

    // Tick 1: enemy visible at (1000, 2000).
    let mut v1 = template_view.clone();
    v1.tick = dotaoss_proto::Tick::new(1);
    v1.viewer = Some(Team::Radiant);
    v1.units.retain(|u| u.id == enemy);
    v1.units[0].pos = Vec2::from_ints(1000, 2000);
    ingest_tick(&mut world, at(0), v1, vec![], |_| {}).unwrap();
    let f1 = world.sample(at(0)).unwrap();
    let origin1 = EffectStream::authorized_origin(&f1, enemy);
    expect(
        origin1.map(|t| t.xy),
        Expected::contract(
            "visible enemy supplies authorized CP origin",
            Some([1000 << 16, 2000 << 16]),
        ),
    );
    let u1 = f1.unit(enemy).unwrap();
    let body1 = gpu::Body {
        key: enemy_key,
        part: 0,
        model: ModelId::new(0),
        offscreen: false,
        bracket: u1.bracket(),
        instance: Instance {
            from: gpu::Transform::IDENTITY,
            to: gpu::Transform::IDENTITY,
            radius: 64,
            tint: [1.0; 4],
            cut: None,
        },
        palette: &[],
        look: None,
        style: Default::default(),
    };
    projection
        .publish(f1.header(), &[body1], &mut Vec::new(), |batch| {
            for change in batch.changes {
                if let Delta::Spawn(id, _, _) = *change {
                    spawned.push(id);
                }
            }
            Ok(())
        })
        .unwrap();

    // Tick 2: enemy disappears into fog of war.
    let mut v2 = template_view.clone();
    v2.tick = dotaoss_proto::Tick::new(2);
    v2.viewer = Some(Team::Radiant);
    v2.units.clear();
    let hidden_cast = dotaoss_proto::EventKind::AbilityCast {
        caster: enemy,
        ability: SPELL,
        target: None,
        point: None,
        aim_end: None,
        facing: None,
        level: Some(1),
        audience: None,
    };
    // Revoke emitter grant on concealment before folding the tick.
    track.project(sound::View::default()).unwrap();
    ingest_tick(&mut world, at(50), v2, vec![hidden_cast], |ctx| {
        track
            .commits(&ctx, sound::Audience::Player(0), 0, |_| None)
            .unwrap();
    })
    .unwrap();
    // Even at delayed sampling, concealed unit is immediately revoked!
    let f2 = world.sample(at(50)).unwrap();
    expect(
        (
            f2.unit(enemy).is_none(),
            EffectStream::authorized_origin(&f2, enemy).is_none(),
        ),
        Expected::contract(
            "concealment immediately revokes unit sample and CP origin",
            (true, true),
        ),
    );
    track.commit_until(sound::Sample(48_000), &media).unwrap();
    let leaked_audio = track
        .commands()
        .iter()
        .any(|c| matches!(c.action, sound::Action::Start(s) if s.source == sound::Source::Follow(follow)));
    expect(
        leaked_audio,
        Expected::contract("concealed caster produces zero audio starts", false),
    );
    projection
        .publish(f2.header(), &[], &mut Vec::new(), |batch| {
            for change in batch.changes {
                if let Delta::Despawn(id) = *change {
                    despawned.push(id);
                }
            }
            Ok(())
        })
        .unwrap();

    // Tick 3: enemy re-emerges at (3000, 4000). Must spawn with new GPU generation and no old pos leak.
    let mut v3 = template_view.clone();
    v3.tick = dotaoss_proto::Tick::new(3);
    v3.viewer = Some(Team::Radiant);
    v3.units.retain(|u| u.id == enemy);
    v3.units[0].pos = Vec2::from_ints(3000, 4000);
    ingest_tick(&mut world, at(200), v3, vec![], |_| {}).unwrap();
    let f3 = world.sample(at(200)).unwrap();
    let u3 = f3.unit(enemy).unwrap();
    let body3 = gpu::Body {
        key: enemy_key,
        part: 0,
        model: ModelId::new(0),
        offscreen: false,
        bracket: u3.bracket(),
        instance: Instance {
            from: gpu::Transform::IDENTITY,
            to: gpu::Transform::IDENTITY,
            radius: 64,
            tint: [1.0; 4],
            cut: None,
        },
        palette: &[],
        look: None,
        style: Default::default(),
    };
    projection
        .publish(f3.header(), &[body3], &mut Vec::new(), |batch| {
            for change in batch.changes {
                if let Delta::Spawn(id, _, _) = *change {
                    spawned.push(id);
                }
            }
            Ok(())
        })
        .unwrap();

    expect(
        (spawned, despawned),
        Expected::contract(
            "concealment despawns generation 0 and re-emergence allocates generation 1",
            (
                vec![
                    InstanceId {
                        model: ModelId::new(0),
                        slot: 0,
                        generation: 0,
                    },
                    InstanceId {
                        model: ModelId::new(0),
                        slot: 0,
                        generation: 1,
                    },
                ],
                vec![InstanceId {
                    model: ModelId::new(0),
                    slot: 0,
                    generation: 0,
                }],
            ),
        ),
    );
}

#[test]
fn overlapping_casts_keep_independent_lifetimes_effects_and_audio_streams() {
    let _gpu = super::gpu_permit();
    let at = |ms: u64| {
        Clock::new(Manual {
            nanos: ms * 1_000_000,
        })
        .now()
        .unwrap()
    };
    let rate = TickRate::new(20).unwrap();
    let mut world = start_live_seat(rate, Team::Radiant, 1, at(0));
    let caster_a = EntityId::new(10, 1);
    let caster_b = EntityId::new(11, 2);

    let (mut track, _catalog, media, follow_a, _name) = local_call(caster_a, rate);
    let follow_b = gemdota2_engine::api::Soundtrack::emitter(caster_b, 0);
    let mut grants = sound::View::default();
    grants.emitters.insert(
        follow_a,
        sound::Emitter {
            local: true,
            player: true,
            point: sound::Point([100 << 10, 200 << 10, 0]),
            ..sound::Emitter::default()
        },
    );
    grants.emitters.insert(
        follow_b,
        sound::Emitter {
            local: false,
            player: false,
            point: sound::Point([-300 << 10, 400 << 10, 0]),
            ..sound::Emitter::default()
        },
    );
    track.project(grants).unwrap();

    let mut effects = EffectStream::default();
    let mut starts = Vec::new();

    // Tick 2: caster A casts (duration 200ms).
    let cast_a = dotaoss_proto::EventKind::AbilityCast {
        caster: caster_a,
        ability: SPELL,
        point: Some(Vec2::from_ints(100, 200)),
        aim_end: None,
        target: None,
        facing: None,
        level: Some(1),
        audience: None,
    };
    ingest_tick(
        &mut world,
        at(0),
        WorldView {
            tick: dotaoss_proto::Tick::new(2),
            clock: dotaoss_proto::MatchClock {
                game: 1,
                day: dotaoss_proto::Ticks::new(2),
                ..Default::default()
            },
            viewer: Some(Team::Radiant),
            ..Default::default()
        },
        vec![cast_a],
        |ctx| {
            track
                .commits(&ctx, sound::Audience::Player(0), 0, |_| None)
                .unwrap();
            for cast in ctx.casts() {
                let s = effects
                    .begin(cast.fact(), cast.caster(), 1, Some(200_000), true)
                    .unwrap()
                    .unwrap();
                starts.push(s);
            }
        },
    )
    .unwrap();

    // Tick 3 (50ms later): caster B casts (duration 400ms), overlapping with caster A!
    let cast_b = dotaoss_proto::EventKind::AbilityCast {
        caster: caster_b,
        ability: SPELL,
        point: Some(Vec2::from_ints(-300, 400)),
        aim_end: None,
        target: None,
        facing: None,
        level: Some(1),
        audience: None,
    };
    ingest_tick(
        &mut world,
        at(50),
        WorldView {
            tick: dotaoss_proto::Tick::new(3),
            clock: dotaoss_proto::MatchClock {
                game: 2,
                day: dotaoss_proto::Ticks::new(3),
                ..Default::default()
            },
            viewer: Some(Team::Radiant),
            ..Default::default()
        },
        vec![cast_b],
        |ctx| {
            track
                .commits(&ctx, sound::Audience::Player(0), 0, |_| None)
                .unwrap();
            for cast in ctx.casts() {
                let s = effects
                    .begin(cast.fact(), cast.caster(), 1, Some(400_000), true)
                    .unwrap()
                    .unwrap();
                starts.push(s);
            }
        },
    )
    .unwrap();

    track.commit_until(sound::Sample(48_000), &media).unwrap();
    let audio_a = track.commands().iter().find_map(|c| match c.action {
        sound::Action::Start(s) if s.source == sound::Source::Follow(follow_a) => {
            Some((c.header.at, c.header.key.occurrence))
        }
        _ => None,
    });
    let audio_b = track.commands().iter().find_map(|c| match c.action {
        sound::Action::Start(s) if s.source == sound::Source::Follow(follow_b) => {
            Some((c.header.at, c.header.key.occurrence))
        }
        _ => None,
    });
    expect(
        (
            audio_a.is_some(),
            audio_b.is_some(),
            audio_a.map(|(at, _)| at) < audio_b.map(|(at, _)| at),
            audio_a.map(|(_, k)| k) != audio_b.map(|(_, k)| k),
        ),
        Expected::contract(
            "overlapping casts schedule distinct concurrent audio streams at their respective onsets",
            (true, true, true, true),
        ),
    );

    expect(
        (
            starts.len(),
            starts[0].id != starts[1].id,
            starts[0].variation != starts[1].variation,
            effects.active().len(),
        ),
        Expected::contract(
            "overlapping casts allocate distinct EffectIds and variations while both are live",
            (2, true, true, 2),
        ),
    );

    // Run both overlapping effects simultaneously on GPU Evaluator with distinct ControlPoints.
    let archive = gemdota2_testkit::particles::install();
    let path = archive.hero("axe_beserkers_call_owner");
    let program = fx::bridge::compile(&path, archive).unwrap();
    let make_cp = |x: f32, y: f32| {
        let mut cp = fx::ControlPoints::default();
        cp.set_transform(
            fx::CpIndex::ORIGIN,
            fx::Vec3::new(x, y, 0.0),
            fx::Quat::IDENTITY,
        );
        cp.set_transform(
            fx::CpIndex::new(1).unwrap(),
            fx::Vec3::splat(315.0),
            fx::Quat::IDENTITY,
        );
        cp
    };
    let cp_a = make_cp(100.0, 200.0);
    let cp_b = make_cp(-300.0, 400.0);
    let (device, queue) = fx_device::device();
    let mut evaluator = Evaluator::new(
        &device,
        &queue,
        &[
            Launch {
                definition: program.definition.clone(),
                start: starts[0],
                points: &cp_a,
            },
            Launch {
                definition: program.definition,
                start: starts[1],
                points: &cp_b,
            },
        ],
    )
    .unwrap();
    let overlap_t = fx::GameTime::from_micros(starts[1].at.micros() + 33_333);
    evaluator
        .dispatch(overlap_t, &[cp_a, cp_b], &[], None)
        .unwrap();
    let span_a = evaluator
        .spans()
        .iter()
        .find(|s| s.effect == starts[0].id && s.count > 0)
        .copied();
    let span_b = evaluator
        .spans()
        .iter()
        .find(|s| s.effect == starts[1].id && s.count > 0)
        .copied();
    let total_rows: u32 = evaluator
        .spans()
        .iter()
        .map(|s| s.first + s.count)
        .max()
        .unwrap_or(0);
    let gpu_bytes = fx_device::read(
        &device,
        &queue,
        evaluator.output(),
        u64::from(total_rows) * std::mem::size_of::<fx::gpu::Particle>() as u64,
    );
    expect(
        (span_a.is_some(), span_b.is_some(), !gpu_bytes.is_empty()),
        Expected::contract(
            "GPU evaluator runs both overlapping occurrences concurrently and populates particle rows",
            (true, true, true),
        ),
    );

    // Retire caster A at start_a + 200ms; caster B (expires at start_b + 400ms) remains live.
    let retired = effects.retire_before(effects.active()[0].end.unwrap());
    expect(
        (
            retired,
            effects.active().iter().map(|e| e.id).collect::<Vec<_>>(),
        ),
        Expected::contract(
            "retiring earlier effect leaves overlapping later effect active",
            (vec![starts[0].id], vec![starts[1].id]),
        ),
    );
    let retired_second = effects.retire_before(effects.active()[0].end.unwrap());
    expect(
        (retired_second, effects.active().is_empty()),
        Expected::contract(
            "later effect retires independently at its own end",
            (vec![starts[1].id], true),
        ),
    );
}
