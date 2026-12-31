use crate::support::install;
use gemdota_particles::bridge;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[test]
fn authored_trees_include_repeated_delayed_and_end_cap_declarations() {
    let archive = install();
    // Independent package traversal in the build 6997 design review, §6.
    for (name, direct, expanded, unique, capacity) in [
        ("pudge_meathook", 1, 5, 5, 146),
        ("faceless_void_chronosphere", 24, 60, 22, 2910),
        ("phoenix_supernova_egg", 12, 20, 20, 679),
        ("legion_duel_ring", 6, 26, 23, 1072),
        ("legion_commander_duel_victory", 4, 7, 6, 481),
    ] {
        let effect = bridge::compile(&archive.hero(name), archive).unwrap();
        assert_eq!(effect.definition.children.len(), direct, "{name}");
        let counts = &effect.coverage;
        assert_eq!(counts.systems, expanded, "{name}");
        assert_eq!(counts.unique, unique, "{name}");
        assert_eq!(counts.capacity, capacity, "{name}");
        assert!(counts.missing_children.is_empty(), "{name}");
    }
}

/// The game puts these on heroes though nothing is left of them. Another has nothing but systems
/// below it.
#[test]
fn a_system_draws_if_anything_below_it_does() {
    let archive = install();
    let draws = |name: &str| {
        let effect = bridge::compile(&archive.hero(name), archive).unwrap();
        effect.definition.draws()
    };
    for name in [
        "alchemist_chemical_rage_hero_effect",
        "axe_beserkers_call_hero_effect",
        "axe_culling_blade_hero_effect",
        "earthshaker_totem_hero_effect",
        "sven_gods_strength_hero_effect",
        "ursa_enrage_hero_effect",
        "wyvern_arctic_burn_hero_effect",
    ] {
        assert!(!draws(name), "{name}");
    }
    let effect = bridge::compile(&archive.hero("axe_culling_blade_kill"), archive).unwrap();
    assert!(effect.definition.renderers.is_empty());
    assert!(draws("axe_culling_blade_kill"));
    assert!(draws("pudge_meathook"));
}

struct WithMissing<'a> {
    archive: &'a crate::support::Install,
    unavailable: String,
    cycle: bool,
}

impl bridge::Resources for WithMissing<'_> {
    fn system(&self, path: &str) -> Result<bridge::Decoded, String> {
        if path == self.unavailable {
            if self.cycle {
                return self.archive.system(&self.archive.hero("pudge_meathook"));
            }
            return Err("unavailable".into());
        }
        self.archive.system(path)
    }
    fn resolve(&self, kind: bridge::AssetKind, path: &str) -> Option<bridge::AssetId> {
        self.archive.resolve(kind, path)
    }
}

#[test]
fn missing_descendant_is_reported_and_a_cycle_is_rejected() {
    let archive = install();
    let path = archive.hero("pudge_meathook");
    let child = archive.read(&path).unwrap().children.remove(0);
    let mut source = WithMissing {
        archive,
        unavailable: child.path,
        cycle: false,
    };
    let effect = bridge::compile(&path, &source).unwrap();
    assert_eq!(
        effect.coverage.missing_children[&source.unavailable],
        "unavailable"
    );
    source.cycle = true;
    assert_eq!(
        bridge::compile(&path, &source).unwrap_err(),
        format!("cycle in particle tree at {}", source.unavailable)
    );
}

use gemdota_particles::{
    Action, AdvanceError, BonePose, ControlPoint, ControlPoints, CpIndex, CpuParticleSim, EffectId,
    GameTime, Hitbox, Hitboxes, Primitive, Quat, Start, StatusLook, Vec3,
};

#[test]
fn paused_game_freezes_particles_and_rejects_reversed_time() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("phoenix_supernova_egg"), archive).unwrap();
    let time = GameTime::from_micros;
    let start = Start {
        at: time(-25_000),
        id: EffectId::new(1).unwrap(),
        variation: 0,
        held: true,
    };
    let mut points = ControlPoints::default();
    points.set_transform(
        CpIndex::new(1).unwrap(),
        Vec3::new(20., 30., 40.),
        Quat::IDENTITY,
    );
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    sim.advance(time(50_000), &points).unwrap();
    let before = sim.metrics();
    assert!(before.live > 0);
    assert_eq!(sim.root().age_micros(), 75_000);
    sim.advance(time(50_000), &points).unwrap();
    assert_eq!(sim.metrics(), before);
    assert_eq!(
        sim.advance(time(49_999), &points),
        Err(AdvanceError::TimeReversed)
    );
    sim.apply(Action::Freeze(true));
    sim.advance(time(2_050_000), &points).unwrap();
    assert_eq!(sim.metrics(), before);
    sim.apply(Action::Freeze(false));
    sim.advance(time(2_060_000), &points).unwrap();
    assert_eq!(sim.root().age_micros(), 85_000);
    sim.apply(Action::Destroy);
    assert_eq!(sim.metrics().live, 0);
    assert_eq!(sim.metrics().active_systems, 0);
}

fn spawn(name: &str, points: &ControlPoints) -> CpuParticleSim {
    let effect = bridge::compile(&install().hero(name), install()).unwrap();
    CpuParticleSim::new(
        effect.definition,
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(5).unwrap(),
            variation: 7,
            held: true,
        },
        points,
    )
}

#[test]
fn duel_victory_births_follow_component_x_and_the_authored_delay() {
    let archive = install();
    let path = archive.hero("legion_commander_duel_victory");
    let effect = bridge::compile(&path, archive).unwrap();
    assert!(effect.coverage.program_complete(), "{:?}", effect.coverage);
    // Independent file inputs. Text and glow have a CP2.x count, the burst has a
    // 0.2 second start and 200 births. No claim about what game event fills CP2.
    for (value, expected) in [(Vec3::Y, 0), (Vec3::X, 1), (Vec3::new(3., 40., 2.), 3)] {
        let mut points = ControlPoints::default();
        points.set_transform(CpIndex::new(2).unwrap(), value, Quat::IDENTITY);
        for name in [
            "legion_commander_duel_victory_text",
            "legion_commander_duel_victory_text_glow",
        ] {
            let sim = spawn(name, &points);
            assert_eq!(sim.root().counts().emitted, expected, "{name}");
        }
    }
    let points = ControlPoints::default();
    let mut burst = spawn("legion_commander_duel_victory_burst", &points);
    burst
        .advance(GameTime::from_micros(199_999), &points)
        .unwrap();
    assert_eq!(burst.root().counts().emitted, 0);
    burst
        .advance(GameTime::from_micros(200_000), &points)
        .unwrap();
    assert_eq!(burst.root().counts().emitted, 200);
}

#[test]
fn chronosphere_keeps_authored_constraints_and_the_delayed_burst() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("faceless_void_chronosphere"), archive).unwrap();
    let gaps = &effect.coverage.unsupported;
    assert!(!gaps.contains_key("Distance"));
    assert!(!gaps.contains_key("Planar"));
    assert!(!gaps.contains_key("TwistAroundAxis"));
    assert_eq!(effect.coverage.delayed, 14);
    assert_eq!(effect.coverage.end_caps, 1);
    let mut points = ControlPoints::default();
    points.set_transform(CpIndex::new(1).unwrap(), Vec3::splat(300.), Quat::IDENTITY);
    let mut sim = spawn("faceless_void_chronosphere_rim_ripple", &points);
    sim.advance(GameTime::from_micros(149_999), &points)
        .unwrap();
    assert_eq!(sim.root().counts().emitted, 0);
    sim.advance(GameTime::from_micros(150_000), &points)
        .unwrap();
    assert_eq!(sim.root().counts().emitted, 32);
}

#[test]
fn gpu_layout_preserves_declaration_multiplicity_root_burst_and_child_links() {
    use gemdota_particles::gpu::{ABSENT, Program, StageKind};
    let archive = install();
    let effect = bridge::compile(&archive.hero("faceless_void_chronosphere"), archive).unwrap();
    let program = Program::compile(&effect.definition).unwrap();
    assert_eq!(program.systems.len(), 60);
    let room = effect.coverage.room as u32;
    assert_eq!(program.capacity, room);
    let root = &program.systems[0];
    assert_eq!(root.parent, ABSENT);
    assert_eq!(root.capacity, 4);
    assert_eq!(
        program
            .systems
            .iter()
            .filter(|node| node.parent == 0)
            .count(),
        24
    );
    assert_eq!(
        program
            .systems
            .iter()
            .filter(|node| node.delay_us != [0, 0])
            .count(),
        14
    );
    assert_eq!(
        program
            .systems
            .iter()
            .filter(|node| node.end_cap != 0)
            .count(),
        1
    );
    let burst = program
        .stages_for(root)
        .iter()
        .find(|s| s.kind == StageKind::Emit as u32)
        .unwrap();
    let payload = program.parameters(burst);
    // Literal start and duration, then the burst. Decode the scalar source
    // directly from the buffer as a shader would, without a serializer round trip.
    let mode = payload[1] as usize + payload[payload[1] as usize + 1] as usize;
    assert_eq!(payload[mode], program.symbols["Mode_Burst"]);
    let count = mode + 2 + 2; // Mode::Burst header, then ScalarInput header
    assert_eq!(payload[count], program.symbols["ScalarSource_Literal"]);
    assert_eq!(f32::from_bits(payload[count + 2]), 4.);
    let mut slots = 0;
    for (i, node) in program.systems.iter().enumerate() {
        assert!(node.parent == ABSENT || (node.parent as usize) < i);
        assert_eq!(node.particle_base, slots);
        slots += node.capacity;
    }
    assert_eq!(slots, room);
}

#[test]
fn hook_checkpoint_replays_dense_birth_order_and_moving_control_points() {
    use gemdota_particles::gpu::State;
    let mut points = ControlPoints::default();
    // The authored chain takes the head from CP3 through CP4.x, with
    // CP5.x controlling the alternative 128-unit offset. Colour comes from CP60/61.
    let cp = CpIndex::new(3).unwrap();
    for index in [1, 2, 4, 5, 7, 60, 61] {
        points.set_transform(
            CpIndex::new(index).unwrap(),
            if index == 4 { Vec3::X } else { Vec3::ZERO },
            Quat::IDENTITY,
        );
    }
    points.set_transform(cp, Vec3::new(150., 0., 0.), Quat::IDENTITY);
    let mut sim = spawn("pudge_meathook_chain", &points);
    assert_eq!(sim.root().counts().emitted, 16);
    assert_eq!(
        sim.root().particles().id(),
        (0..16).collect::<Vec<u64>>(),
        "counts {:?}, initializers {:?}",
        sim.root().counts(),
        sim.root().definition().initializers
    );
    let mut checkpoint = sim.clone();
    let mut state = State::default();
    let mut restored = State::default();
    for (time, x) in [(10_000, 300.), (25_000, 450.)] {
        points.set_transform(cp, Vec3::new(x, 0., 0.), Quat::IDENTITY);
        sim.advance(GameTime::from_micros(time), &points).unwrap();
        checkpoint
            .advance(GameTime::from_micros(time), &points)
            .unwrap();
        state.capture(sim.root());
        restored.capture(checkpoint.root());
        assert_eq!(state, restored);
        assert_eq!(state.particles[0].position, [x, 0., 0.]);
        assert_eq!(state.particles[15].position, [0.; 3]);
    }
}

#[test]
fn hook_binding_keeps_the_disclosed_segment_separate_from_the_socket() {
    use gemdota_particles::EntityId;
    use gemdota_particles::binding::{
        Anchor, Axis, Binding, Bindings, Component, ContextId, Endpoint, Pose, Sampling, SocketId,
    };
    let owner = EntityId {
        index: 42,
        generation: 3,
    };
    let socket = Anchor::Entity {
        entity: owner,
        socket: SocketId::new(1),
    };
    let end = Anchor::Visible(Endpoint::End);
    let head = CpIndex::new(3).unwrap();
    let value = CpIndex::new(4).unwrap();
    let local = CpIndex::new(5).unwrap();
    let mut sampled = Binding::at(CpIndex::ORIGIN, socket);
    sampled.sampling = Sampling::Once;
    let mut offset = Binding::at(local, Anchor::Parent(head));
    offset.offset = Vec3::X;
    let mut driven = Binding::at(value, Anchor::Context(ContextId::new(2).unwrap()));
    driven.components[0] = Some(Component {
        context: ContextId::new(7).unwrap(),
        axis: Axis::Y,
    });
    let mut bindings =
        Bindings::new(vec![sampled, Binding::at(head, end), offset, driven]).unwrap();
    for x in [1., 2.] {
        let sample = bindings
            .sample(|anchor| {
                let mut pose = Pose::default();
                pose.point.pos = match anchor {
                    a if a == socket => Vec3::splat(x),
                    a if a == end => {
                        pose.point.orientation = Quat::from_xyzw(0., 0., 1., 0.);
                        Vec3::X * x
                    }
                    Anchor::Context(key) if key.get() == 2 => Vec3::new(0., 0., 3.),
                    Anchor::Context(key) if key.get() == 7 => Vec3::Y * x,
                    _ => return None,
                };
                Some(pose)
            })
            .unwrap();
        assert_eq!(sample[CpIndex::ORIGIN].pos, Vec3::ONE);
        assert_eq!(sample[head].pos, Vec3::X * x);
        assert_eq!(sample[local].pos, Vec3::X * (x - 1.));
        assert_eq!(sample[value].pos, Vec3::new(x, 0., 3.));
    }
    // A missing visible span is never completed from a stale or hidden endpoint.
    assert_eq!(bindings.sample(|_| None).unwrap_err().target, head);
}

#[test]
fn ripple_projects_onto_supplied_terrain_and_cannot_draw_without_it() {
    use gemdota_particles::geometry::{Terrain, Trace};
    use std::sync::Arc;
    #[derive(Debug)]
    struct Plane(f32);
    impl Terrain for Plane {
        fn trace(&self, start: Vec3, end: Vec3) -> Trace {
            assert_eq!(end - start, Vec3::NEG_Z * 1024.);
            Trace::Hit {
                position: Vec3::new(start.x, start.y, self.0),
                normal: Vec3::Z,
            }
        }
    }
    let mut points = ControlPoints::default();
    points.set_transform(CpIndex::new(1).unwrap(), Vec3::splat(300.), Quat::IDENTITY);
    let ripple = |cps: &ControlPoints| {
        let mut sim = spawn("faceless_void_chronosphere_rim_ripple", cps);
        sim.advance(GameTime::from_micros(150_000), cps).unwrap();
        sim
    };
    let missing = ripple(&points);
    assert_eq!(missing.root().particles().len(), 0);
    assert!(missing.root().counts().skipped >= 32);
    for height in [6., 32.] {
        points.set_terrain(Arc::new(Plane(height)));
        let sim = ripple(&points);
        let pool = sim.root().particles();
        assert_eq!(pool.len(), 32);
        // The last position initializer places all 32 at the traced ground + 12.
        for p in pool.pos() {
            assert_eq!(p.z, height + 12.);
        }
    }
}

#[test]
fn missing_renderer_asset_never_yields_a_substitute_batch() {
    struct NoMaterials;
    impl bridge::Resources for NoMaterials {
        fn system(&self, path: &str) -> Result<bridge::Decoded, String> {
            install().system(path)
        }
        fn resolve(&self, _: bridge::AssetKind, _: &str) -> Option<bridge::AssetId> {
            None
        }
    }
    let archive = install();
    let path = archive.hero("legion_commander_duel_victory_burst");
    let missing = bridge::compile(&path, &NoMaterials).unwrap();
    assert!(!missing.coverage.dependencies_resolved());
    assert!(!missing.coverage.renderer_gaps.is_empty());
    assert!(missing.definition.renderers.is_empty());
    let mut points = ControlPoints::default();
    points.set_transform(
        CpIndex::new(3).unwrap(),
        Vec3::new(2., 50., 30.),
        Quat::IDENTITY,
    );
    let sim = |definition, points: &ControlPoints| {
        let mut sim = CpuParticleSim::new(
            definition,
            Start {
                at: GameTime::from_micros(0),
                id: EffectId::new(55).unwrap(),
                variation: 0,
                held: true,
            },
            points,
        );
        sim.advance(GameTime::from_micros(200_000), points).unwrap();
        sim
    };
    let broken = sim(missing.definition, &points);
    assert_eq!(broken.root().particles().len(), 200);
    assert_eq!(
        broken.root().render(|_| panic!("unbound renderer")).batches,
        0
    );

    // The sphere initializer and position lock both require CP3.
    let definition = bridge::compile(&path, archive).unwrap().definition;
    let absent = sim(definition.clone(), &ControlPoints::default());
    assert_eq!(absent.root().particles().len(), 0);

    let mut complete = sim(definition, &points);
    assert_eq!(complete.root().particles().len(), 200);
    // Authored 100 ms length fade. At birth every trail is zero length.
    let at_birth = complete
        .root()
        .render(|batch| assert_eq!(batch.samples().count(), 0));
    assert_eq!(at_birth.batches, 1);
    complete
        .advance(GameTime::from_micros(201_000), &points)
        .unwrap();
    let mut submitted = 0;
    complete.root().render(|batch| {
        assert!(!batch.renderer.assets.is_empty());
        for sample in batch.samples() {
            assert_eq!(sample.birth, submitted);
            assert!(matches!(
                sample.primitive,
                gemdota_particles::Primitive::Trail { .. }
            ));
            submitted += 1;
        }
    });
    assert_eq!(submitted, 200);
}

#[test]
fn duel_child_schedule_distinguishes_stop_drain_and_end_cap() {
    use gemdota_particles::{Phase, bridge::SystemDefinition};
    fn parent(program: &SystemDefinition, cap: bool) -> Option<(&SystemDefinition, usize)> {
        for (index, child) in program.children.iter().enumerate() {
            if child.end_cap == cap && (cap || child.delay > 0.) {
                return Some((program, index));
            }
            if let Some(ancestor) = parent(&child.definition, cap) {
                return Some(ancestor);
            }
        }
        None
    }
    let archive = install();
    let tree = bridge::compile(&archive.hero("legion_duel_ring"), archive).unwrap();
    let mut points = ControlPoints::default();
    for i in [1, 2, 3, 4, 5, 6, 7, 8, 9, 60, 61] {
        points.set_transform(CpIndex::new(i).unwrap(), Vec3::ONE, Quat::IDENTITY);
    }
    let (def, index) = parent(&tree.definition, false).unwrap();
    let delay =
        (archive.read(&def.path).unwrap().children[index].delay as f64 * 1_000_000.).round() as i64;
    let mut sim = spawn(
        def.path
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".vpcf"),
        &points,
    );
    sim.advance(GameTime::from_micros(delay - 1), &points)
        .unwrap();
    assert_eq!(sim.root().children()[index].phase(), Phase::Pending);
    sim.advance(GameTime::from_micros(delay + 1), &points)
        .unwrap();
    assert_eq!(sim.root().children()[index].age_micros(), 1);
    let (def, index) = parent(&tree.definition, true).unwrap();
    let mut sim = spawn(
        def.path
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".vpcf"),
        &points,
    );
    sim.apply(Action::StopEmission);
    assert_eq!(sim.root().children()[index].phase(), Phase::Pending);
    let mut drain = sim.clone();
    drain.apply(Action::Drain);
    assert_eq!(drain.root().children()[index].phase(), Phase::Dead);
    sim.apply(Action::EndCap);
    let delay =
        (archive.read(&def.path).unwrap().children[index].delay as f64 * 1_000_000.).round() as i64;
    sim.advance(GameTime::from_micros(delay + 1), &points)
        .unwrap();
    assert_ne!(sim.root().children()[index].phase(), Phase::Pending);
    let count = sim.root().children()[index].counts();
    sim.apply(Action::EndCap);
    assert_eq!(sim.root().children()[index].counts(), count);
}

#[test]
fn world_ping_preserves_authored_child_group() {
    let archive = install();
    let path = "particles/ui_mouseactions/ping_world.vpcf";
    let bytes = archive
        .package
        .read_file(&archive.source, &format!("{path}_c"))
        .unwrap();
    let resource = heatel::Resource::parse(&bytes).unwrap();
    let raw = resource.kv3(b"DATA").unwrap().unwrap();
    let mut groups = Vec::new();
    for stage in ["m_PreEmissionOperators", "m_Operators"] {
        for op in raw
            .root
            .get(stage)
            .and_then(|value| value.as_array())
            .unwrap_or_default()
        {
            if let Some(group) = op.get("m_nChildGroupID") {
                groups.push(group);
            }
        }
    }
    assert_eq!(groups.len(), 1);
    assert_eq!(
        groups[0].get("m_flLiteralValue").unwrap().as_f64(),
        Some(1.0)
    );
    let decoded = bridge::Decoded::from_document(raw).unwrap();
    use heatel::particle::{Operator as O, PreEmission as P};
    let pre = decoded.system.pre_emission.iter().any(|stage| {
        matches!(
            stage.class,
            P::SetParentControlPointsToChildCp { group: 1, .. }
                | P::SelectivelyEnableChildren { group: 1, .. }
        )
    });
    let op = decoded
        .system
        .operators
        .iter()
        .any(|stage| match &stage.class {
            O::SetChildControlPoints(writer) => writer.group == 1,
            O::SetPerChildControlPoint { group, .. } => *group == 1,
            _ => false,
        });
    assert!(pre || op, "{decoded:?}");
}

#[test]
fn lightning_maps_the_previous_particle_distance_into_alternate_alpha() {
    use gemdota_particles::{Operator, ScalarField, bridge::Update};
    let archive = install();
    let effect =
        bridge::compile(&archive.hero("chronosphere_new_surface_lightning"), archive).unwrap();
    assert!(effect.definition.operators.iter().any(|stage|matches!(&stage.function,Update::Particle(op) if matches!(op.as_ref(),Operator::PreviousDistance{
        field:ScalarField::AlphaAlternate,previous:true,input:[110.,111.],output:[1.,0.],
    }))));
}

#[test]
fn supernova_egg_preserves_all_stages_and_inherited_orientation() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("phoenix_supernova_egg"), archive).unwrap();
    assert!(effect.coverage.program_complete(), "{:?}", effect.coverage);
    let mut points = ControlPoints::default();
    let target = CpIndex::new(1).unwrap();
    let turn = Quat::from_xyzw(0., 0., 1., 0.);
    points.set_transform(target, Vec3::new(3., 5., 9.), turn);
    let mut sim = spawn("phoenix_supernova_egg", &points);
    assert_eq!(sim.root().counts().emitted, 1);
    let inherited = sim.root().children().iter().find(|c| c.active()).unwrap();
    assert_eq!(inherited.control_points()[target].forward, -Vec3::X);
    points.set_transform(target, Vec3::new(103., 15., 19.), Quat::IDENTITY);
    sim.advance(GameTime::from_micros(50_000), &points).unwrap();
    let inherited = sim.root().children().iter().find(|c| c.active()).unwrap();
    assert_eq!(
        inherited.control_points()[target].pos,
        Vec3::new(103., 15., 19.)
    );
    assert_eq!(inherited.control_points()[target].forward, Vec3::X);
}

#[test]
fn duel_ring_resolves_model_sequences_from_the_authored_model() {
    use gemdota_particles::{Initializer, ScalarField};
    fn named(def: &bridge::SystemDefinition) -> Option<&[u32]> {
        def.initializers
            .iter()
            .find_map(|s| match &s.function {
                Initializer::NamedSequence {
                    indices,
                    field: ScalarField::SecondSequence,
                    ..
                } => Some(indices.as_ref()),
                _ => None,
            })
            .or_else(|| def.children.iter().find_map(|c| named(&c.definition)))
    }
    let archive = install();
    let tree = bridge::compile(&archive.hero("legion_duel_ring"), archive).unwrap();
    assert!(tree.coverage.program_complete(), "{:?}", tree.coverage);
    let sequences = named(&tree.definition).unwrap();
    assert_eq!(sequences.len(), 2);
    assert_ne!(sequences[0], sequences[1]);
}

/// Lone Druid throws a weapon that spins: its missile names the animation, and plays it as many
/// times faster as its trail length says. Drow's arrow has none to name, the boulder of a Dire
/// tower is no animated model at all.
#[test]
fn the_model_of_a_missile_plays_the_sequence_its_particle_picks() {
    use gemdota_particles::{Playing, Primitive};
    let archive = install();
    let after_fifth = |path: &str| {
        let tree = bridge::compile(path, archive).unwrap();
        let mut points = ControlPoints::default();
        let flight = [Vec3::ZERO, Vec3::X * 500., Vec3::X * 1000., Vec3::ZERO];
        for (index, place) in flight.into_iter().enumerate() {
            points.set_transform(CpIndex::new(index).unwrap(), place, Quat::IDENTITY);
        }
        let start = Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(5).unwrap(),
            variation: 7,
            held: true,
        };
        let mut sim = CpuParticleSim::new(tree.definition, start, &points);
        sim.advance(GameTime::from_micros(200_000), &points)
            .unwrap();
        let mut shown = Vec::new();
        sim.root().render(|batch| {
            shown.extend(batch.samples().filter_map(|sample| match sample.primitive {
                Primitive::Model { playing, .. } => Some(playing),
                _ => None,
            }));
        });
        shown
    };
    let playing = |sequence, seconds| {
        [Some(Playing {
            sequence,
            seconds,
            looping: true,
        })]
    };
    let [weapon, arrow] =
        ["lone_druid_base_attack", "drow_base_attack"].map(|name| archive.hero(name));
    assert_eq!(after_fifth(&weapon), playing(1, 0.2 * 2.5));
    assert_eq!(after_fifth(&arrow), playing(0, 0.2));
    let boulder = "particles/base_attacks/ranged_tower_bad_model.vpcf";
    assert_eq!(after_fifth(boulder), [None]);
}

/// A felled tree breaks up by an animation its effect names, turned as the tree stood and in its
/// skin. The pieces then lie as that left them, by a sequence of their own.
#[test]
fn a_felled_tree_breaks_up_the_way_it_was_turned() {
    use gemdota_particles::Primitive;
    let archive = install();
    let path = "particles/world_destruction_fx/tree_oak_01b_destruction.vpcf";
    let tree = bridge::compile(path, archive).unwrap();
    assert!(tree.coverage.program_complete(), "{:?}", tree.coverage);
    let turned = Quat::from_rotation_z(2.) * Quat::from_rotation_x(0.3);
    let mut points = ControlPoints::default();
    let given = [
        (Vec3::ZERO, Quat::IDENTITY),
        (Vec3::ZERO, turned),
        (Vec3::X * 12., Quat::IDENTITY),
        (Vec3::splat(255.), Quat::IDENTITY),
    ];
    for (index, (place, turn)) in given.into_iter().enumerate() {
        points.set_transform(CpIndex::new(index).unwrap(), place, turn);
    }
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(5).unwrap(),
        variation: 7,
        held: false,
    };
    let mut sim = CpuParticleSim::new(tree.definition, start, &points);
    let mut pieces = |micros| {
        sim.advance(GameTime::from_micros(micros), &points).unwrap();
        let mut shown = Vec::new();
        sim.root().render(|batch| shown.extend(batch.samples()));
        let own = shown.into_iter().find_map(|sample| match sample.primitive {
            Primitive::Model {
                playing: Some(playing),
                rotation,
                skin: 12,
                ..
            } => Some((playing, rotation, sample.color)),
            _ => None,
        });
        own.expect("a model in the skin of the tree")
    };
    let (falling, rotation, color) = pieces(500_000);
    assert_eq!((falling.sequence, falling.seconds), (1, 0.5));
    assert!(!falling.looping);
    assert!(rotation.dot(turned).abs() > 0.9999, "{rotation}");
    assert_eq!(color, Vec3::ONE);
    let [(before, ..), (after, ..)] = [1_900_000, 2_100_000].map(pieces);
    assert_eq!([before.sequence, after.sequence], [1, 2]);
}

/// The end cap of the same missile takes the weapon away where it lands, within a tenth of a
/// second, however long its embers glow on.
#[test]
fn a_thrown_weapon_shrinks_away_where_it_lands() {
    let mut points = ControlPoints::default();
    let flight = [Vec3::ZERO, Vec3::X * 400., Vec3::X * 1000., Vec3::ZERO];
    for (index, place) in flight.into_iter().enumerate() {
        points.set_transform(CpIndex::new(index).unwrap(), place, Quat::IDENTITY);
    }
    let mut sim = spawn("lone_druid_base_attack", &points);
    let mut weapons = |until: i64| {
        for step in 1..=12 {
            let time = GameTime::from_micros(until - 400_000 + step * 400_000 / 12);
            sim.advance(time, &points).unwrap();
        }
        sim.apply(Action::EndCap);
        sim.root().particles().len()
    };
    assert_eq!(weapons(400_000), 1);
    assert_eq!(weapons(800_000), 0);
}

/// Every system that something in a match starts, by the table the cooker binds them with.
fn bound_effects() -> BTreeSet<&'static str> {
    let table = include_str!("../../../gemdota_cooker/data/effects.tsv");
    let rows = table.lines().filter(|line| !line.starts_with('#'));
    rows.filter_map(|row| row.split('\t').nth(3)).collect()
}

/// A system keeps a place for as many particles as it can ever have, by what it does. If that were
/// too few it would leave some out that it declares.
#[test]
fn no_system_has_more_particles_than_it_has_room_for() {
    fn crowded(system: &gemdota_particles::SystemInstance, found: &mut BTreeSet<Arc<str>>) {
        let own = system.definition();
        if own.room < own.max_particles && system.counts().dropped > 0 {
            found.insert(Arc::clone(&own.path));
        }
        for child in system.children() {
            crowded(child, found);
        }
    }
    let effects = bound_effects();
    assert!(effects.len() > 1500, "{}", effects.len());
    let (mut declared, mut kept) = (0, 0);
    let mut found = BTreeSet::new();
    for path in effects {
        let effect = bridge::compile(path, install()).unwrap();
        declared += effect.coverage.capacity;
        kept += effect.coverage.room;
        let start = Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(5).unwrap(),
            variation: 7,
            held: true,
        };
        let mut sim = CpuParticleSim::new(effect.definition, start, &attack_points(0));
        for micros in (1..=360).map(|frame| frame * 33_333) {
            let points = attack_points(micros);
            sim.advance(GameTime::from_micros(micros), &points).unwrap();
            if micros == 300 * 33_333 {
                sim.apply(Action::EndCap);
                sim.apply(Action::Release);
            }
        }
        crowded(sim.root(), &mut found);
    }
    assert_eq!(found, BTreeSet::new());
    assert!(kept * 3 < declared * 2, "{kept} of {declared}");
}

/// The two that draw nothing at all in build 7029.
const PAINT_NOTHING: [&str; 2] = [
    "particles/units/heroes/hero_nyx_assassin/status_effect_nyx_assassin_spiked_carapace.vpcf",
    "particles/units/heroes/hero_visage/status_effect_visage_chill_slow.vpcf",
];

/// What a status effect paints with after so many seconds, a step after another.
fn paint_after(path: &str, seconds: i64) -> Option<StatusLook> {
    let effect = bridge::compile(path, install()).unwrap();
    let coverage = &effect.coverage;
    assert!(coverage.program_complete(), "{path}: {coverage:?}");
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(5).unwrap(),
        variation: 7,
        held: true,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &attack_points(0));
    for micros in (1..=seconds * 30).map(|frame| frame * 33_333) {
        let points = attack_points(micros);
        sim.advance(GameTime::from_micros(micros), &points).unwrap();
    }
    let mut look = None;
    sim.root().render(|batch| {
        look = look.or(batch.samples().find_map(|sample| match sample.primitive {
            Primitive::Status(look) => Some(look),
            _ => None,
        }));
    });
    look
}

/// Each paints for as long as nothing ends it, and is not over by itself.
#[test]
fn every_status_effect_of_a_match_paints_its_bearer() {
    let effects = bound_effects();
    let paints = |path: &&str| path.contains("status_effect") && !PAINT_NOTHING.contains(path);
    let effects: Vec<_> = effects.into_iter().filter(paints).collect();
    let unpainted: Vec<_> = effects
        .iter()
        .filter(|path| paint_after(path, 2).is_none())
        .collect();
    assert_eq!((effects.len(), unpainted), (129, Vec::<&&str>::new()));
}

/// Systems still there a minute after they are told to end, and what of them is.
fn left_over<'a>(
    paths: impl IntoIterator<Item = &'a str>,
    points: impl Fn(i64) -> ControlPoints,
) -> BTreeMap<&'a str, Vec<String>> {
    fn living(system: &gemdota_particles::SystemInstance, found: &mut Vec<String>) {
        if !system.particles().is_empty() {
            found.push(system.definition().path.to_string());
        }
        for child in system.children() {
            living(child, found);
        }
    }
    let mut left = BTreeMap::new();
    for path in paths {
        let effect = bridge::compile(path, install()).unwrap();
        let start = Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(5).unwrap(),
            variation: 7,
            held: true,
        };
        let mut sim = CpuParticleSim::new(effect.definition, start, &points(0));
        for micros in (1..=62 * 30).map(|frame: i64| frame * 33_333) {
            sim.advance(GameTime::from_micros(micros), &points(micros))
                .unwrap();
            if micros == 60 * 33_333 {
                sim.apply(Action::EndCap);
                sim.apply(Action::Release);
            }
        }
        let mut found = Vec::new();
        living(sim.root(), &mut found);
        if !found.is_empty() {
            left.insert(path, found);
        }
    }
    left
}

/// What never dies takes the place of what comes after it, until nothing more is shown.
#[test]
fn every_effect_is_gone_after_it_is_told_to_end() {
    let missiles = attack_missiles();
    let mut left = left_over(missiles.iter().map(String::as_str), attack_points);
    // Where a missile has its velocity or where it lands, others read how long they last.
    let points = |micros| {
        let mut points = attack_points(micros);
        for index in [1, 2] {
            points.set_transform(CpIndex::new(index).unwrap(), Vec3::ONE, Quat::IDENTITY);
        }
        points
    };
    left.append(&mut left_over(bound_effects(), points));
    let left: Vec<_> = left.into_keys().collect();
    let endless = [
        // Its particles are to live for eleven days.
        "particles/units/heroes/hero_grimstroke/grimstroke_ink_footsteps.vpcf",
    ];
    assert_eq!(left, endless);
}

/// A row of the table the cooker binds systems with, that says of its system that it is over by
/// itself, and what it gives its control points.
struct OverByItself {
    path: &'static str,
    given: Vec<(usize, Vec3)>,
}

fn over_by_themselves() -> Vec<OverByItself> {
    // Of the longest that a level has.
    let value = |said: &str| match said.strip_prefix('$') {
        None => said.parse().unwrap_or(1.0),
        Some(name) if name.contains("duration") || name.contains("time") => LONGEST_VALUE,
        Some(name) if name.contains("delay") || name.contains("interval") => 1.0,
        Some(name) if name.contains("speed") => 1000.0,
        Some(_) => 300.0,
    };
    let number = |said: &str| said.split('/').map(value).reduce(|of, by| of / by);
    let point = |said: &'static str| {
        let (index, source) = said.split_once('=')?;
        let numbers: Vec<_> = source.split(',').filter_map(number).collect();
        let place = match numbers[..] {
            [x, y, z] => Vec3::new(x, y, z),
            _ if source.contains("caster") || source.contains("bearer") => Vec3::ZERO,
            _ => Vec3::X * 300.0,
        };
        Some((index.trim_end_matches('?').parse().ok()?, place))
    };
    let table = include_str!("../../../gemdota_cooker/data/effects.tsv");
    let rows = table.lines().filter(|line| !line.starts_with('#'));
    let rows = rows.map(|row| row.split('\t').collect::<Vec<_>>());
    let rows = rows.filter(|row| row[4].split(' ').next() == Some("out"));
    rows.map(|row| OverByItself {
        path: row[3],
        given: row[5].split(' ').filter_map(point).collect(),
    })
    .collect()
}

/// Longer than what any ability that says so to such a system lasts.
const LONGEST_VALUE: f32 = 6.0;

/// Nothing ends such a system for as long as the match shows it, so what does not stop by itself
/// stays on the screen until the last resort of the client takes it away.
#[test]
fn a_system_that_nothing_ends_is_over_by_itself() {
    fn living(system: &gemdota_particles::SystemInstance, found: &mut BTreeSet<String>) {
        if !system.particles().is_empty() {
            found.insert(system.definition().path.to_string());
        }
        for child in system.children() {
            living(child, found);
        }
    }
    let mut endless: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for OverByItself { path, given } in over_by_themselves() {
        let mut points = ControlPoints::default();
        points.set_terrain(Arc::new(Ground));
        points.set_transform(CpIndex::ORIGIN, Vec3::ZERO, Quat::IDENTITY);
        for (index, place) in given {
            points.set_transform(CpIndex::new(index).unwrap(), place, Quat::IDENTITY);
        }
        points.complete();
        let effect = bridge::compile(path, install()).unwrap();
        let start = Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(5).unwrap(),
            variation: 7,
            held: false,
        };
        let mut sim = CpuParticleSim::new(effect.definition, start, &points);
        for frame in 1..=OVER_AFTER_FRAMES {
            let time = GameTime::from_micros(frame * 33_333);
            sim.advance(time, &points).unwrap();
        }
        let mut found = BTreeSet::new();
        living(sim.root(), &mut found);
        if !found.is_empty() {
            endless.entry(path).or_default().extend(found);
        }
    }
    assert_eq!(endless, BTreeMap::new());
}

/// Longer than anything of the game takes to fade after a cast, of which brambles take the longest.
/// The client gives up on an effect after twenty seconds.
const OVER_AFTER_FRAMES: i64 = 18 * 30;

/// The system of its tail turns the point it is born at to the way the arrow goes, and nothing but
/// the arrow moves that point.
#[test]
fn the_tail_of_an_arrow_flies_with_it() {
    let effect = bridge::compile(&install().hero("mirana_spell_arrow"), install()).unwrap();
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(5).unwrap(),
        variation: 7,
        held: true,
    };
    let mut points = ControlPoints::default();
    points.set_terrain(Arc::new(Ground));
    points.complete();
    let speed = Vec3::X * 900.;
    points.set_transform(CpIndex::new(1).unwrap(), speed, Quat::IDENTITY);
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    for step in 1..=30 {
        let now = GameTime::from_micros(step * 16_667);
        sim.advance(now, &points).unwrap();
    }
    let arrow = sim.root().particles().pos()[0];
    assert!((arrow.x - 450.).abs() < 1., "{arrow}");
    let tails = sim.root().children().iter().filter(|child| {
        let path = &child.definition().path;
        path.contains("ribbon")
    });
    let born: Vec<_> = tails.flat_map(|tail| tail.particles().pos()).collect();
    assert_eq!(born.len(), 8, "two ribbons of four points");
    for tail in born {
        let behind = arrow.x - tail.x;
        assert!((70.0..140.0).contains(&behind), "{behind} behind the arrow");
    }
}

/// The missiles of every attack the unit scripts give one, hero or not.
fn attack_missiles() -> BTreeSet<String> {
    let archive = install();
    let scripts = archive.package.entries().map(|entry| entry.path());
    let scripts = scripts.filter(|path| {
        path == "scripts/npc/npc_units.txt" || path.starts_with("scripts/npc/heroes/")
    });
    let mut missiles = BTreeSet::new();
    for script in scripts {
        let bytes = archive.package.read_file(&archive.source, &script).unwrap();
        for line in String::from_utf8_lossy(&bytes).lines() {
            if let ["", "ProjectileModel", _, missile, ..] =
                line.trim().split('"').collect::<Vec<_>>()[..]
                && missile.ends_with(".vpcf")
            {
                missiles.insert(missile.replace('\\', "/").to_lowercase());
            }
        }
    }
    missiles
}

/// Every attack that throws something is drawn with all the systems its author gave it, but for
/// two, which draw with a renderer no other attack has.
#[test]
fn every_attack_missile_compiles_whole() {
    fn partial(system: &bridge::SystemDefinition, found: &mut Vec<String>) {
        if system.unsupported + system.unbound_renderers > 0 {
            let name = system.path.rsplit('/').next().unwrap();
            found.push(name.trim_end_matches(".vpcf").to_owned());
        }
        for child in &system.children {
            partial(&child.definition, found);
        }
    }
    let missiles = attack_missiles();
    assert!(missiles.len() >= 90, "{}", missiles.len());
    let mut found = Vec::new();
    for missile in &missiles {
        let effect = bridge::compile(missile, install()).unwrap();
        assert!(effect.coverage.missing_children.is_empty(), "{missile}");
        partial(&effect.definition, &mut found);
    }
    found.sort();
    found.dedup();
    let known = ["bex_attack_trail_energy", "rubick_base_attack_launch_blob"];
    assert_eq!(found, known);
}

/// Level ground a hundred below the origin.
#[derive(Debug)]
struct Ground;

impl gemdota_particles::geometry::Terrain for Ground {
    fn trace(&self, start: Vec3, end: Vec3) -> gemdota_particles::geometry::Trace {
        use gemdota_particles::geometry::Trace;
        let [above, below] = [start, end].map(|point| point.z + 100.);
        if above * below >= 0. {
            return Trace::Miss;
        }
        Trace::Hit {
            position: start.lerp(end, above / (above - below)),
            normal: Vec3::Z,
        }
    }
}

/// The points the game gives the missile of an attack that lands 500 away after half a second: 0
/// where it was thrown from, 1 the body it homes on, 2 its speed, 3 the missile, 9 the hand.
fn attack_points(micros: i64) -> ControlPoints {
    let mut points = ControlPoints::default();
    points.set_terrain(Arc::new(Ground));
    points.complete();
    let (landing, velocity) = (Vec3::X * 500., Vec3::X * 1000.);
    let flying = micros < 500_000;
    let missile = ControlPoint {
        pos: if flying {
            velocity * (micros as f32 / 1_000_000.)
        } else {
            landing
        },
        entity_velocity: if flying { velocity } else { Vec3::ZERO },
        ..ControlPoint::default()
    };
    points.set(CpIndex::new(3).unwrap(), missile);
    for (index, place) in [
        (0, Vec3::ZERO),
        (1, landing),
        (2, velocity),
        (9, Vec3::Y * 10.),
        // The colour of what a thrower of many colours throws.
        (15, Vec3::ONE),
    ] {
        points.set_transform(CpIndex::new(index).unwrap(), place, Quat::IDENTITY);
    }
    let hitbox = Hitbox {
        bone: 0,
        min: Vec3::splat(-20.),
        max: Vec3::splat(20.),
    };
    let body = CpIndex::new(1).unwrap();
    let covered = ControlPoint {
        hitboxes: Hitboxes::new([("default", hitbox)]),
        ..points[body].clone()
    };
    points.set(body, covered);
    points.set_bone_transforms(body, [BonePose::default()].into());
    points
}

/// Gives `look` every batch an attack's missile draws from its launch until its burst is over.
fn watch_attack(missile: &str, mut look: impl FnMut(i64, gemdota_particles::Batch<'_>)) {
    let effect = bridge::compile(missile, install()).unwrap();
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(5).unwrap(),
        variation: 7,
        held: true,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &attack_points(0));
    for micros in (1..=75).map(|frame| frame * 33_333) {
        sim.advance(GameTime::from_micros(micros), &attack_points(micros))
            .unwrap();
        if micros == 15 * 33_333 {
            sim.apply(Action::EndCap);
            sim.apply(Action::Release);
        }
        sim.root().render(|batch| look(micros, batch));
    }
}

/// An arrow, a spear, a glaive: what an attack throws is there to see while it flies, also when
/// the model is that of the weapon its thrower has in a slot and nothing says which that is.
#[test]
fn every_attack_that_throws_a_model_shows_it_in_flight() {
    use gemdota_particles::Primitive;
    fn throws_a_model(system: &bridge::SystemDefinition) -> bool {
        let own = system.renderers.iter().any(|renderer| {
            matches!(
                renderer.function.class,
                heatel::particle::Renderer::Models(_)
            ) && !renderer.function.extras.bloom_only
        });
        let mut flying = system.children.iter().filter(|child| !child.end_cap);
        own || flying.any(|child| throws_a_model(&child.definition))
    }
    let mut thrown = 0;
    let mut hidden = Vec::new();
    for missile in attack_missiles() {
        let definition = bridge::compile(&missile, install()).unwrap().definition;
        if !throws_a_model(&definition) {
            continue;
        }
        thrown += 1;
        let mut models = 0;
        watch_attack(&missile, |micros, batch| {
            let samples = batch.samples();
            let shown = samples.filter(|sample| {
                matches!(sample.primitive, Primitive::Model { scale, .. }
                    if scale.min_element() > 0.)
            });
            models += if micros < 500_000 { shown.count() } else { 0 };
        });
        if models == 0 {
            hidden.push(missile);
        }
    }
    assert!(thrown >= 20, "{thrown}");
    assert_eq!(hidden, Vec::<String>::new());
}

/// No part of an attack waits for a point the game never sets.
#[test]
fn every_system_of_an_attack_missile_shows_some_time() {
    fn drawing(system: &bridge::SystemDefinition, found: &mut BTreeSet<Arc<str>>) {
        if !system.renderers.is_empty() {
            found.insert(Arc::clone(&system.path));
        }
        for child in &system.children {
            drawing(&child.definition, found);
        }
    }
    let mut hidden = Vec::new();
    for missile in attack_missiles() {
        let mut expected = BTreeSet::new();
        drawing(
            &bridge::compile(&missile, install()).unwrap().definition,
            &mut expected,
        );
        watch_attack(&missile, |_, batch| {
            if batch.samples().next().is_some() {
                expected.remove(&batch.system.definition().path);
            }
        });
        hidden.extend(expected);
    }
    assert_eq!(hidden, Vec::<Arc<str>>::new());
}

/// Build 7029 draws some models over again for its bloom alone, as it does the shards of Jakiro's
/// ice path. The bloom takes no models here, and those must not stand in the scene instead.
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[test]
fn a_model_that_only_feeds_the_bloom_stays_out_of_the_scene() {
    use gemdota_particles::gpu::compute::{Evaluator, Launch};
    /// The renderers of the shards about one particle.
    struct Shard;
    impl bridge::Resources for Shard {
        fn system(&self, _: &str) -> Result<bridge::Decoded, String> {
            let path = install().hero("jakiro_ice_path_shards_endcap");
            let mut shards = install().system(&path)?;
            shards.system.initial_particles = 1;
            shards.system.emitters.clear();
            shards.system.initializers.clear();
            shards.system.operators.clear();
            shards.system.children.clear();
            Ok(shards)
        }
        fn resolve(&self, kind: bridge::AssetKind, path: &str) -> Option<bridge::AssetId> {
            install().resolve(kind, path)
        }
    }
    let definition = bridge::compile("shard.vpcf", &Shard).unwrap().definition;
    let models = definition.renderers.iter().filter(|renderer| {
        let class = &renderer.function.class;
        matches!(class, heatel::particle::Renderer::Models(_))
    });
    assert_eq!(models.count(), 2);
    let mut points = ControlPoints::default();
    for index in 0..=10 {
        points.set_transform(CpIndex::new(index).unwrap(), Vec3::ZERO, Quat::IDENTITY);
    }
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(1).unwrap(),
        variation: 0,
        held: true,
    };
    let launch = Launch {
        definition,
        start,
        points: &points,
    };
    let (device, queue) = device::device();
    let evaluator = Evaluator::new(&device, &queue, &[launch]).unwrap();
    let mut drawn = 0;
    evaluator.render_objects(|_, _, batch| drawn += batch.samples().count());
    assert_eq!(drawn, 1);
}

#[test]
fn axe_call_preserves_the_raw_root_stage_count_and_each_child_reference() {
    let archive = install();
    let path = archive.hero("axe_beserkers_call");
    let tree = bridge::compile(&path, archive).unwrap();
    let bytes = archive
        .package
        .read_file(&archive.source, &format!("{path}_c"))
        .unwrap();
    let raw = heatel::Resource::parse(&bytes)
        .unwrap()
        .kv3(b"DATA")
        .unwrap()
        .unwrap();
    let entries = |key: &str| {
        raw.root
            .get(key)
            .and_then(|v| v.as_array())
            .unwrap_or_default()
            .iter()
    };
    let references: Vec<_> = entries("m_Children")
        .filter(|child| {
            !child
                .get("m_bDisableChild")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        })
        .filter_map(|child| child.get("m_ChildRef")?.as_str())
        .filter(|s| !s.is_empty())
        .collect();
    let children: Vec<_> = tree
        .definition
        .children
        .iter()
        .map(|child| child.definition.path.as_ref())
        .collect();
    assert_eq!(children, references);
    let count = |name: &str| {
        entries(name)
            .filter(|stage| {
                !stage
                    .get("m_bDisableOperator")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            })
            .count()
    };
    let stages = &tree.definition;
    let raw_count = [
        "m_Emitters",
        "m_Initializers",
        "m_PreEmissionOperators",
        "m_Operators",
        "m_ForceGenerators",
        "m_Constraints",
    ]
    .into_iter()
    .map(count)
    .sum::<usize>();
    let compiled = stages.emitters.len()
        + stages.initializers.len()
        + stages.pre_emission.len()
        + stages.operators.len()
        + stages.forces.len()
        + stages.constraints.len();
    assert_eq!(compiled + stages.unsupported, raw_count);
    assert_eq!(
        stages.renderers.len() + stages.unbound_renderers,
        count("m_Renderers")
    );
}

#[test]
fn axe_call_lowers_its_offset_and_preserves_the_authored_burst() {
    let archive = install();
    let path = archive.hero("axe_beserkers_call");
    let source = archive.read(&path).unwrap();
    let tree = bridge::compile(&path, archive).unwrap();
    assert!(
        tree.coverage.program_complete(),
        "{:?} {:?}",
        tree.coverage,
        source.initializers
    );
    let mut points = ControlPoints::default();
    points.set_transform(CpIndex::new(1).unwrap(), Vec3::splat(250.), Quat::IDENTITY);
    let sim = spawn("axe_beserkers_call", &points);
    let count = source
        .emitters
        .iter()
        .filter_map(|e| match e.class {
            heatel::particle::Emitter::Instantaneous {
                count: heatel::particle::FloatInput::Literal(n),
                start_time: heatel::particle::FloatInput::Literal(0.),
                ..
            } => Some(n as u64),
            _ => None,
        })
        .sum::<u64>()
        + u64::from(source.initial_particles);
    assert_eq!(sim.root().counts().emitted, count);
}

#[test]
fn satchel_reads_literal_group_zero_with_inactive_notch_mapping() {
    let path = "particles/items7_fx/archimedes_satchel.vpcf";
    let archive = install();
    let bytes = archive
        .package
        .read_file(&archive.source, &format!("{path}_c"))
        .unwrap();
    let doc = heatel::Resource::parse(&bytes)
        .unwrap()
        .kv3(b"DATA")
        .unwrap()
        .unwrap();
    let input = doc
        .root
        .get("m_PreEmissionOperators")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find_map(|stage| stage.get("m_nChildGroupID"))
        .unwrap();
    assert_eq!(
        input.get("m_nType").unwrap().as_str(),
        Some("PF_TYPE_LITERAL")
    );
    assert_eq!(
        input.get("m_nMapType").unwrap().as_str(),
        Some("PF_MAP_TYPE_NOTCHED")
    );
    assert_eq!(input.get("m_flLiteralValue").unwrap().as_f64(), Some(0.));
    let decoded = bridge::Decoded::from_document(doc).unwrap();
    assert!(decoded.system.pre_emission.iter().any(|f| matches!(
        f.class,
        heatel::particle::PreEmission::SelectivelyEnableChildren { group: 0, .. }
    )));
}

#[test]
fn highest_impact_sprite_and_attribute_dependencies_compile_over_the_tree() {
    let archive = install();
    for name in [
        "antimage_counter",
        "alchemist_acid_spray_c",
        "arc_warden_death",
        "abaddon_death_coil_c",
        "alchemist_berserk_buff_d",
        "brewmaster_thunder_clap_debris_large",
        "bloodseeker_bloodrage_overhead",
    ] {
        let tree = bridge::compile(&archive.hero(name), archive).unwrap();
        assert!(
            tree.coverage.program_complete(),
            "{name}: {:?}",
            tree.coverage
        );
    }
    let def = bridge::compile(&archive.hero("antimage_counter_bloom"), archive)
        .unwrap()
        .definition;
    let texture = archive
        .package
        .get("materials/particle/base_sprite.vtex_c")
        .unwrap();
    assert_eq!(def.renderers[0].function.assets[0].1.get(), texture.crc());
}

#[test]
fn hook_and_chronosphere_have_no_uncompiled_descendants() {
    let archive = install();
    for (name, nodes, slots) in [
        ("pudge_meathook", 5, 146),
        ("faceless_void_chronosphere", 60, 2910),
    ] {
        let tree = bridge::compile(&archive.hero(name), archive).unwrap();
        assert!(
            tree.coverage.program_complete(),
            "{name} {:?}",
            tree.coverage
        );
        assert_eq!(tree.coverage.systems, nodes);
        assert_eq!(tree.coverage.capacity, slots);
        let device = gemdota_particles::gpu::Program::compile(&tree.definition).unwrap();
        assert_eq!(device.systems.len(), nodes);
    }
}

#[test]
fn hook_chain_remaps_observed_visibility_and_requires_a_disclosed_query() {
    use gemdota_particles::Visibility;
    #[derive(Debug)]
    struct Observed(f32);
    impl Visibility for Observed {
        fn fraction(&self, _position: Vec3, _radius: f32) -> f32 {
            self.0
        }
    }
    let mut points = ControlPoints::default();
    for index in [1, 2, 3, 4, 5, 6, 7, 60, 61] {
        points.set_transform(
            CpIndex::new(index).unwrap(),
            Vec3::splat(if index == 4 { 1. } else { 0. }),
            Quat::IDENTITY,
        );
    }
    let absent = spawn("pudge_meathook_chain", &points);
    assert!(absent.root().counts().skipped > 0);
    for (input, expected) in [(0., 0.), (0.05, 0.5), (0.1, 1.), (0.9, 1.)] {
        points.set_visibility(std::sync::Arc::new(Observed(input)));
        let sim = spawn("pudge_meathook_chain", &points);
        assert_eq!(sim.root().particles().alpha2(), &[expected; 16]);
    }
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
use crate::device;

/// Plays `trees` on the CPU and on the GPU at once and compares every byte of every live particle
/// after each of `instants`. `actions` are given then, and `place` moves the points before.
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
fn match_devices(
    trees: &[String],
    points: &ControlPoints,
    instants: &[i64],
    actions: impl Fn(i64) -> Vec<(EffectId, Action)>,
    place: impl Fn(i64, &mut ControlPoints),
    check: impl Fn(i64, gemdota_particles::gpu::compute::Stats),
) {
    let archive = install();
    let compile = |path: &String| bridge::compile(path, archive).unwrap().definition;
    let definitions: Vec<_> = trees.iter().map(compile).collect();
    match_definitions(&definitions, points, instants, actions, place, check);
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
pub(crate) fn match_definitions(
    trees: &[std::sync::Arc<bridge::SystemDefinition>],
    points: &ControlPoints,
    instants: &[i64],
    actions: impl Fn(i64) -> Vec<(EffectId, Action)>,
    place: impl Fn(i64, &mut ControlPoints),
    check: impl Fn(i64, gemdota_particles::gpu::compute::Stats),
) {
    use gemdota_particles::gpu::{
        self,
        compute::{Evaluator, Launch},
    };
    let (device, queue) = device::device();
    let mut cp_samples = Vec::new();
    let mut reference = Vec::new();
    let mut launches = Vec::new();
    for (i, tree) in trees.iter().enumerate() {
        let start = Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(i as u64 + 1).unwrap(),
            variation: 21,
            held: true,
        };
        reference.push(CpuParticleSim::new(tree.clone(), start, points));
        cp_samples.push(points.clone());
        launches.push(Launch {
            definition: tree.clone(),
            start,
            points,
        });
    }
    let mut evaluator = Evaluator::new(&device, &queue, &launches).unwrap();
    let mut invoked = 0;
    for &us in instants {
        let at = GameTime::from_micros(us);
        let actions = actions(us);
        let mut expected = Vec::new();
        for (cpu, inputs) in reference.iter_mut().zip(&mut cp_samples) {
            place(us, inputs);
            cpu.advance(at, inputs).unwrap();
            for &(id, action) in &actions {
                if cpu.id() == id {
                    cpu.apply(action);
                }
            }
            let mut state = gpu::State::default();
            state.capture(cpu.root());
            expected.extend(state.particles);
        }
        let stats = evaluator.dispatch(at, &cp_samples, &actions, None).unwrap();
        invoked += stats.operations;
        assert_eq!(stats.rows as usize, expected.len());
        check(us, stats);
        let bytes = std::mem::size_of_val(expected.as_slice()) as u64;
        let output = device::read(&device, &queue, evaluator.output(), bytes);
        let cpu: &[u8] = bytemuck::cast_slice(&expected);
        if let Some(byte) = cpu.iter().zip(&output).position(|(a, b)| a != b) {
            let row = byte / 128;
            let actual = bytemuck::pod_read_unaligned::<gpu::Particle>(&output[row * 128..][..128]);
            panic!(
                "at {us} row {row}, byte {}: expected {:?}, actual {actual:?}",
                byte % 128,
                expected[row]
            );
        }
    }
    assert!(invoked > 0);
    eprintln!("matched {invoked} device operations");
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[test]
fn gpu_readback_matches_all_128_bytes_of_every_live_particle() {
    let _gpu = crate::gpu_permit();
    let mut points = ControlPoints::default();
    for i in [1, 2, 3, 4, 5, 6, 7, 8, 9, 60, 61, 62] {
        points.set_transform(
            CpIndex::new(i).unwrap(),
            Vec3::splat(if i == 1 { 300. } else { 3. }),
            Quat::IDENTITY,
        );
    }
    let trees = [
        "legion_commander_duel_victory_burst",
        "phoenix_supernova_egg",
        "pudge_meathook",
        "faceless_void_chronosphere",
        "legion_duel_ring",
        "axe_beserkers_call",
    ]
    .map(|name| install().hero(name));
    match_devices(
        &trees,
        &points,
        &[
            0, 1_000, 1_000, 33_333, 150_000, 200_000, 204_167, 251_000, 501_000, 700_000, 751_001,
            900_000, 1_100_000,
        ],
        |us| match us {
            700_000 => vec![(EffectId::new(4).unwrap(), Action::EndCap)],
            751_001 => vec![(EffectId::new(3).unwrap(), Action::Destroy)],
            _ => vec![],
        },
        |us, inputs| {
            inputs.set_transform(
                CpIndex::ORIGIN,
                Vec3::new(us as f32 * 0.0001, -13.2, 128.3),
                Quat::IDENTITY,
            );
        },
        |us, stats| {
            if us == 204_167 {
                assert!(stats.device_rows >= 200, "{stats:?}");
            }
        },
    );
}

/// Towers and heroes, sprites, trails, ropes, models and lights: the missiles of the attack stages
/// play alike on both evaluators from launch, through a flight of 400 ms, to the end of the hit.
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[test]
fn missiles_fly_and_land_alike_on_the_cpu_and_the_gpu() {
    const LANDING: i64 = 400_000;
    let _gpu = crate::gpu_permit();
    let point = |i| CpIndex::new(i).unwrap();
    let mut points = ControlPoints::default();
    points.set_transform(CpIndex::ORIGIN, Vec3::new(60., 20., 150.), Quat::IDENTITY);
    points.set_transform(point(1), Vec3::new(460., 0., 100.), Quat::IDENTITY);
    points.set_transform(point(2), Vec3::X * 1000., Quat::IDENTITY);
    let heroes = [
        "drow_base_attack",
        "lina_base_attack",
        "nevermore_base_attack",
    ];
    let towers = ["ranged_tower_good", "ranged_tower_bad"];
    let trees: Vec<_> = heroes
        .map(|name| install().hero(name))
        .into_iter()
        .chain(towers.map(|name| format!("particles/base_attacks/{name}.vpcf")))
        .collect();
    match_devices(
        &trees,
        &points,
        &[
            0, 8_333, 41_666, 100_000, 233_333, LANDING, 410_000, 433_333, 500_000, 700_000,
        ],
        |us| {
            let ended =
                (1..=trees.len() as u64).map(|id| (EffectId::new(id).unwrap(), Action::EndCap));
            ended.filter(|_| us == LANDING).collect()
        },
        |us, inputs| {
            let flown = us.min(LANDING) as f32 / LANDING as f32;
            let place = inputs[CpIndex::ORIGIN]
                .pos
                .lerp(inputs[point(1)].pos, flown);
            inputs.set_transform(point(3), place, Quat::IDENTITY);
        },
        |_, _| {},
    );
}

#[test]
fn next_complete_trees_cover_volume_placement_yaw_and_particle_death_bursts() {
    let archive = install();
    for name in [
        "alchemist_acid_spray_debuff_c_org",
        "antimage_manavoid",
        "brewmaster_cinder_brew_self_attack_splash",
    ] {
        let effect = bridge::compile(&archive.hero(name), archive).unwrap();
        assert!(
            effect.coverage.program_complete(),
            "{name}: {:?}",
            effect.coverage
        );
    }
}

#[test]
fn splash_has_two_births_per_retired_parent_in_stable_order() {
    use gemdota_particles::bridge::{Decoded, Resources};
    use heatel::particle::{Child, Emitter, EndCap, FloatInput, Function, Operator, Timing};
    struct Pair;
    impl Resources for Pair {
        fn system(&self, path: &str) -> Result<Decoded, String> {
            let archive = install();
            if path != "root.vpcf" {
                return archive.system(path);
            }
            let mut source = archive
                .read(&archive.hero("legion_commander_duel_victory_burst"))
                .unwrap();
            let always = Timing {
                end_cap: EndCap::Always,
                strength: FloatInput::Literal(1.),
                fade_in: [0.; 2],
                fade_out: [0.; 2],
                oscillate: 0.,
                run_once: false,
            };
            source.emitters = vec![Function {
                class: Emitter::Instantaneous {
                    count: FloatInput::Literal(2.),
                    start_time: FloatInput::Literal(0.),
                    max_per_frame: -1,
                },
                timing: always.clone(),
            }];
            source.initializers.clear();
            source.operators = vec![Function {
                class: Operator::Decay { rope: false },
                timing: always,
            }];
            source.constants.lifetime = 0.125;
            source.children = vec![Child {
                path: archive.hero("brewmaster_cinder_brew_self_attack_splash"),
                delay: 0.,
                end_cap: false,
            }];
            Ok(source.into())
        }
        fn resolve(&self, kind: bridge::AssetKind, path: &str) -> Option<bridge::AssetId> {
            install().resolve(kind, path)
        }
    }
    let tree = bridge::compile("root.vpcf", &Pair).unwrap();
    let mut points = ControlPoints::default();
    for index in 0..=7 {
        points.set_transform(CpIndex::new(index).unwrap(), Vec3::X, Quat::IDENTITY);
    }
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(7).unwrap(),
        variation: 0,
        held: false,
    };
    let mut sim = CpuParticleSim::new(tree.definition, start, &points);
    assert_eq!(sim.root().children()[0].counts().emitted, 0);
    sim.advance(GameTime::from_micros(125_000), &points)
        .unwrap();
    let child = &sim.root().children()[0];
    // Two parents request two each. This asset's capacity is two.
    assert_eq!(child.counts().emitted, 2);
    assert_eq!(child.counts().dropped, 2);
    assert_eq!(child.particles().parent_index(), &[Some(0), Some(0)]);
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[test]
fn profile_markers_are_ordered_and_a_refusal_cannot_emit_a_partial_phase() {
    let _gpu = crate::gpu_permit();
    use gemdota_particles::gpu::compute::{Error, Evaluator, Launch, Phase};
    let archive = install();
    let (device, queue) = device::device();
    let points = ControlPoints::default();
    let at = GameTime::from_micros(0);
    let launch = Launch {
        definition: bridge::compile(&archive.hero("legion_duel_ring"), archive)
            .unwrap()
            .definition,
        start: Start {
            at,
            id: EffectId::new(1).unwrap(),
            variation: 0,
            held: true,
        },
        points: &points,
    };
    let mut evaluator = Evaluator::new(&device, &queue, &[launch]).unwrap();
    let mut phases = Vec::new();
    let error = evaluator.dispatch_profiled(at, &[], &[], None, |phase| phases.push(phase));
    assert!(matches!(error, Err(Error::InputCount)));
    assert!(phases.is_empty());
    evaluator
        .dispatch_profiled(at, &[points], &[], None, |phase| phases.push(phase))
        .unwrap();
    assert!(matches!(
        &phases[..],
        [Phase::Simulate, Phase::Pack, Phase::Upload, Phase::Submit]
    ));
}

#[test]
fn coverage_hero_roots_resolve_named_skin_shake_ground_parent_time_and_force() {
    use gemdota_particles::{ScreenShake, gpu::Program};
    let archive = install();
    for hero in [
        "arc_warden_bracer_ambient",
        "axe_counterhelix",
        "ancient_apparition_ice_blast_final",
        "abaddon_death_coil_explosion",
        "chaos_knight_ambient_tail",
    ] {
        let tree = bridge::compile(&archive.hero(hero), archive).unwrap();
        assert!(
            tree.coverage.program_complete(),
            "{hero} {:?}",
            tree.coverage
        );
        let gpu = Program::compile(&tree.definition).unwrap();
        assert_eq!(gpu.systems.len(), tree.coverage.systems);
        if hero == "axe_counterhelix" {
            assert_eq!(
                tree.definition.renderers[1].function.screen_shake,
                Some(ScreenShake {
                    frequency: 12.,
                    amplitude: 5.,
                    radius: 1.
                })
            );
        }
    }
}

/// Of all Lina's missile draws, only the flash it lands with asks to be in sight. It is measured
/// where the missile ends, and shows whole once all of its square is in sight.
#[test]
fn an_impact_flash_is_measured_where_the_missile_lands() {
    let landing = Vec3::new(500., 0., 120.);
    let mut points = ControlPoints::default();
    let launch = CpIndex::ORIGIN;
    points.set_transform(launch, Vec3::Z * 100., Quat::IDENTITY);
    let [target, pace, missile] = [1, 2, 3].map(|cp| CpIndex::new(cp).unwrap());
    points.set_transform(target, landing, Quat::IDENTITY);
    points.set_transform(pace, Vec3::X * 1000., Quat::IDENTITY);
    points.set_transform(missile, landing, Quat::IDENTITY);
    let mut sim = spawn("lina_base_attack", &points);
    sim.advance(GameTime::from_micros(500_000), &points)
        .unwrap();
    let measured = |sim: &CpuParticleSim| {
        let mut all = Vec::new();
        sim.root().render(|batch| {
            all.extend(batch.sighted_at().zip(batch.renderer.extras.visibility));
        });
        all
    };
    assert_eq!(measured(&sim), []);
    sim.apply(Action::EndCap);
    sim.advance(GameTime::from_micros(533_000), &points)
        .unwrap();
    let flashes = measured(&sim);
    assert_eq!(flashes.len(), 1);
    let (at, inputs) = flashes[0];
    assert!(at.distance(landing) < 1., "measured at {at}");
    assert_eq!((inputs.radius, inputs.strength), (4., 1.));
    assert_eq!((inputs.alpha, inputs.size), ([0., 1.], [1., 1.]));
}

/// How much of its glow a renderer has at most is told by the radius of its square, which lies a third
/// of the way between its bounds for the eyes of Terrorblade's form and far beyond them for its mouth.
#[test]
fn small_squares_have_less_of_their_glow_than_large_ones() {
    let strength = |name: &str| {
        let effect = bridge::compile(&install().hero(name), install()).unwrap();
        let drawn = effect.definition.renderers.iter();
        let inputs = drawn.filter_map(|renderer| renderer.function.extras.visibility);
        inputs.map(|inputs| inputs.strength).collect::<Vec<_>>()
    };
    let near = |[found, wanted]: [f32; 2]| (found - wanted).abs() < 1e-3;
    let eyes = strength("terrorblade_ambient_eye_demon");
    assert!(eyes.len() == 1 && near([eyes[0], 1.0 / 3.0]), "{eyes:?}");
    assert_eq!(strength("terrorblade_ambient_mouth"), [1.0]);
}

/// The smoke of his eyes is of trails that say how they are scaled, and are from before the game did it.
#[test]
fn trails_of_old_effects_are_not_scaled_by_what_is_in_sight() {
    for name in [
        "terrorblade_ambient_eye_c_demon",
        "terrorblade_ambient_eye_c",
    ] {
        let effect = bridge::compile(&install().hero(name), install()).unwrap();
        let [smoke] = effect.definition.renderers.as_slice() else {
            panic!("one renderer in {name}");
        };
        assert_eq!(smoke.function.extras.visibility, None, "{name}");
    }
}

/// The light of the ring is born sixty units above a unit, which need not move for it to come down:
/// 0.1 s after the click the game has it on the water the unit wades through, over its shadow.
#[test]
fn a_selection_ring_comes_down_to_the_water_around_a_unit_that_stands_still() {
    use gemdota_particles::geometry::{Terrain, Trace};
    const WATER: f32 = 16.0;
    #[derive(Debug)]
    struct River;
    fn plane(height: f32, start: Vec3, end: Vec3) -> Trace {
        if start.z < height || end.z > height {
            return Trace::Miss;
        }
        Trace::Hit {
            position: Vec3::new(start.x, start.y, height),
            normal: Vec3::Z,
        }
    }
    impl Terrain for River {
        fn trace(&self, start: Vec3, end: Vec3) -> Trace {
            plane(0.0, start, end)
        }
        fn trace_to_water(&self, start: Vec3, end: Vec3) -> Trace {
            plane(WATER, start, end)
        }
    }
    let mut points = ControlPoints::default();
    points.set_terrain(Arc::new(River));
    let place = [0.0; 3];
    for (index, at) in [
        (0, place),
        (1, [255.0; 3]),
        (2, [70.0, 255.0, 1.0]),
        (4, place),
        (5, place),
    ] {
        let index = CpIndex::new(index).unwrap();
        points.set_transform(index, Vec3::from_array(at), Quat::IDENTITY);
    }
    let path = "particles/ui_mouseactions/selected_ring.vpcf";
    let effect = bridge::compile(path, install()).unwrap();
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(1).unwrap(),
        variation: 0,
        held: true,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    let mut heights = |millis: i64| -> Vec<f32> {
        let now = GameTime::from_micros(millis * 1000);
        sim.advance(now, &points).unwrap();
        let layers = sim.root().children().iter();
        let layers = layers.map(|layer| layer.particles().pos().iter().map(|at| at.z));
        layers.filter_map(|layer| layer.reduce(f32::max)).collect()
    };
    let [shadow, light] = heights(1)[..] else {
        panic!("a selection ring is light over a shadow");
    };
    assert!(shadow < 3.0, "{shadow}");
    assert!(light > 50.0, "{light}");
    for millis in (17..=160).step_by(16) {
        heights(millis);
    }
    let landed = heights(170);
    for (height, above) in landed.iter().zip([2.0, 8.0]) {
        assert!((height - WATER - above).abs() < 2.0, "{landed:?}");
    }
}

/// The points of a mark on the ground, as the game sets them.
fn mark_points() -> ControlPoints {
    let mut points = ControlPoints::default();
    // Nothing of what only some players have on theirs.
    let plain = [3, 5, 13, 14, 21].map(|index| (index, Vec3::ZERO));
    let own = [
        (0, Vec3::ZERO),
        (1, Vec3::Z * 240.),
        (2, Vec3::new(1.1, 2., 0.)),
        (7, Vec3::new(0.2, 0.4, 1.)),
    ];
    for (index, place) in plain.into_iter().chain(own) {
        points.set_transform(CpIndex::new(index).unwrap(), place, Quat::IDENTITY);
    }
    points
}

/// What rides on a point that an effect sets itself does not leap by where that point first is.
#[test]
fn the_sign_of_a_mark_hangs_over_it_wherever_it_is_set() {
    let system = "particles/ui_mouseactions/ping_world.vpcf";
    let marked = Vec3::new(5632., -5888., 128.);
    let hangs = marked + Vec3::Z * 240.;
    let mut points = mark_points();
    for (index, place) in [(0, marked), (1, hangs)] {
        points.set_transform(CpIndex::new(index).unwrap(), place, Quat::IDENTITY);
    }
    let effect = bridge::compile(system, install()).unwrap();
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(5).unwrap(),
        variation: 7,
        held: false,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    // The sign has risen to its place after 0.3 seconds.
    for frame in 1..=12 {
        sim.advance(GameTime::from_micros(frame * 33_333), &points)
            .unwrap();
    }
    let mut signs = Vec::new();
    sim.root().render(|batch| {
        use heatel::particle::Renderer as R;
        if let R::Sprites(sprites) = &batch.renderer.class
            && let Some(texture) = &sprites.look.texture
            && texture.ends_with("ping_world.vtex")
        {
            signs.extend(batch.samples().map(|sample| sample.position));
        }
    });
    assert!(!signs.is_empty(), "the mark shows its sign");
    for sign in signs {
        assert!(sign.distance(hangs) < 1., "{sign} is not at {hangs}");
    }
}

/// A hill before `4000` along the way, and lower land behind it.
#[derive(Debug)]
struct Cliff;

impl gemdota_particles::geometry::Terrain for Cliff {
    fn trace(&self, start: Vec3, end: Vec3) -> gemdota_particles::geometry::Trace {
        use gemdota_particles::geometry::Trace;
        let height = if start.x < 4000. { 384. } else { 128. };
        if start.z < height || end.z > height {
            return Trace::Miss;
        }
        Trace::Hit {
            position: Vec3::new(start.x, start.y, height),
            normal: Vec3::Z,
        }
    }
}

/// The ring looks for the ground while its unit is already gone, and must look again after it.
#[test]
fn a_ring_lies_on_the_ground_its_unit_jumped_to_and_not_as_high_as_before() {
    let effect = bridge::compile("particles/ui_mouseactions/selected_ring.vpcf", install());
    let mut points = ControlPoints::default();
    points.set_terrain(Arc::new(Cliff));
    let stand = |points: &mut ControlPoints, place: Vec3| {
        let looks = [(1, Vec3::splat(255.)), (2, Vec3::new(70., 255., 0.))];
        for (index, value) in [0, 4, 5].map(|own| (own, place)).into_iter().chain(looks) {
            points.set_transform(CpIndex::new(index).unwrap(), value, Quat::IDENTITY);
        }
    };
    stand(&mut points, Vec3::new(2112., 3128., 384.));
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(5).unwrap(),
        variation: 0,
        held: true,
    };
    let mut sim = CpuParticleSim::new(effect.unwrap().definition, start, &points);
    let jumps = 30;
    for frame in 1..=60 {
        if frame == jumps {
            stand(&mut points, Vec3::new(5066., 5716., 128.));
        }
        sim.advance(GameTime::from_micros(frame * 33_333), &points)
            .unwrap();
    }
    let mut heights = Vec::new();
    sim.root().render(|batch| {
        heights.extend(batch.samples().map(|sample| sample.position.z));
    });
    assert!(!heights.is_empty(), "there is a ring");
    for height in heights {
        assert!((128. ..=140.).contains(&height), "the ring is at {height}");
    }
}

/// What the points of a mark multiply the looks of its parts by, for one who knows the hero so well.
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
fn scales_of_a_mark(level: f32) -> Vec<gemdota_particles::CommonScales> {
    use gemdota_particles::gpu::compute::{Evaluator, Launch};
    let _gpu = crate::gpu_permit();
    let (device, queue) = device::device();
    let effect = bridge::compile("particles/ui_mouseactions/ping_world.vpcf", install()).unwrap();
    let mut points = mark_points();
    let known = Vec3::new(0., level, 0.);
    points.set_transform(CpIndex::new(3).unwrap(), known, Quat::IDENTITY);
    let launch = Launch {
        definition: effect.definition,
        start: Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(5).unwrap(),
            variation: 7,
            held: false,
        },
        points: &points,
    };
    let mut evaluator = Evaluator::new(&device, &queue, &[launch]).unwrap();
    for frame in 1..=12 {
        let at = GameTime::from_micros(frame * 33_333);
        let points = std::slice::from_ref(&points);
        evaluator.dispatch(at, points, &[], None).unwrap();
    }
    evaluator.runs().iter().map(|run| run.scales).collect()
}

/// The badge under the sign is not there for one who has yet to learn, and a plain sign gives way
/// to it.
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[test]
fn the_badge_of_a_mark_is_as_opaque_as_its_point_tells() {
    let halves = |level| {
        let scales = scales_of_a_mark(level).into_iter();
        scales
            .map(|scales| (scales.alpha * 2.) as u32)
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(halves(0.), BTreeSet::from([0, 2]));
    assert_eq!(halves(1.), BTreeSet::from([0, 1, 2]));
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[test]
fn the_glow_of_a_mark_is_of_the_colour_of_who_set_it() {
    let own = mark_points()[CpIndex::new(7).unwrap()].pos;
    let scales = scales_of_a_mark(0.);
    let glows = scales.iter().filter(|scales| scales.tint == own).count();
    assert!(glows > 0, "{scales:?}");
    let others = scales.iter().filter(|scales| scales.tint != own);
    assert!(others.clone().count() > 0);
    others.for_each(|scales| assert_eq!(scales.tint, Vec3::ONE));
}

/// What a mark on the ground draws with each texture, so long after it was set.
fn drawn_by_mark(system: &str, micros: i64) -> BTreeMap<String, Vec<gemdota_particles::Sample>> {
    let points = mark_points();
    let effect = bridge::compile(system, install()).unwrap();
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(5).unwrap(),
        variation: 7,
        held: false,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    for frame in 1..=micros / 33_333 {
        sim.advance(GameTime::from_micros(frame * 33_333), &points)
            .unwrap();
    }
    let mut drawn = BTreeMap::<_, Vec<_>>::new();
    sim.root().render(|batch| {
        use heatel::particle::Renderer as R;
        let look = match &batch.renderer.class {
            R::Sprites(sprites) => &sprites.look,
            R::Trails(trails) => &trails.look,
            _ => return,
        };
        let texture = look.texture.as_deref();
        let samples: Vec<_> = batch.samples().collect();
        if let (Some(texture), false) = (texture, samples.is_empty()) {
            let name = texture.rsplit('/').next().unwrap_or(texture);
            drawn.entry(name.to_owned()).or_default().extend(samples);
        }
    });
    drawn
}

/// Of the signs that all kinds of marks share, each switched on over a range of one control point,
/// a plain mark shows its own, over the ring and the beam.
#[test]
fn a_mark_shows_the_sign_of_its_kind_and_no_other() {
    let drawn = drawn_by_mark("particles/ui_mouseactions/ping_world.vpcf", 300_000);
    let signs = |name: &&String| name.starts_with("ping_") && !name.ends_with("_highlight.vtex");
    let signs: Vec<_> = drawn.keys().filter(signs).collect();
    assert_eq!(signs, ["ping_world.vtex"], "{drawn:?}");
}

/// In the game the beam stands from the ground to the sign three tenths of a second in.
#[test]
fn the_beam_of_a_mark_stands_from_the_ground_up_to_its_sign() {
    use gemdota_particles::Primitive;
    let drawn = drawn_by_mark("particles/ui_mouseactions/ping_world.vpcf", 300_000);
    let sign = drawn["ping_world.vtex"][0].position;
    let mut beams = 0;
    for beam in &drawn["beam_generic_2.vtex"] {
        let Primitive::Trail { tail, .. } = beam.primitive else {
            panic!("{beam:?}");
        };
        let [low, high] = [beam.position.min(tail), beam.position.max(tail)];
        assert!(low.z < 20., "{low} is off the ground");
        assert!((high - low).truncate().length() < 2., "{low} to {high}");
        assert!(
            beam.color.z > beam.color.x * 2.,
            "{} is not blue",
            beam.color
        );
        beams += usize::from(beam.alpha > 0.2 && high.z > sign.z);
    }
    assert!(beams > 0, "none that shows is as high as {sign}: {drawn:?}");
}

#[test]
fn a_mark_is_gone_once_its_time_is_over() {
    let system = "particles/ui_mouseactions/ping_world.vpcf";
    assert_eq!(drawn_by_mark(system, 6_000_000), BTreeMap::new());
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[test]
fn marks_on_the_ground_play_alike_on_the_cpu_and_the_gpu() {
    let _gpu = crate::gpu_permit();
    let marks = ["world", "danger_x", "waypoint"];
    let marks = marks.map(|name| format!("particles/ui_mouseactions/ping_{name}.vpcf"));
    let instants: Vec<_> = (0..30).map(|frame| frame * 33_333).collect();
    match_devices(
        &marks,
        &mark_points(),
        &instants,
        |_| Vec::new(),
        |_, _| {},
        |_, _| {},
    );
}

/// Where the lines of a preview are drawn at both of its ends, for these widths there.
fn sides_of_a_line(widths: [f32; 2]) -> [Vec<f32>; 2] {
    let system = "particles/ui_mouseactions/range_finder_linear.vpcf";
    let effect = bridge::compile(system, install()).unwrap();
    assert!(
        effect.coverage.unsupported.is_empty(),
        "{:?}",
        effect.coverage.unsupported
    );
    let mut points = ControlPoints::default();
    points.set_terrain(Arc::new(Ground));
    points.complete();
    let [near, far] = widths;
    let given = [
        (0, Vec3::ZERO),
        (1, Vec3::X * 1300.),
        (2, Vec3::new(0., near, far)),
        (15, Vec3::Y),
    ];
    for (index, value) in given {
        points.set_transform(CpIndex::new(index).unwrap(), value, Quat::IDENTITY);
    }
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(5).unwrap(),
        variation: 0,
        held: true,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    for frame in 1..=30 {
        sim.advance(GameTime::from_micros(frame * 33_333), &points)
            .unwrap();
    }
    let mut ends = [Vec::new(), Vec::new()];
    sim.root().render(|batch| {
        let look = batch
            .renderer
            .class
            .look()
            .and_then(|look| look.texture.as_deref());
        if look.is_none_or(|texture| !texture.contains("particle_beam_generic")) {
            return;
        }
        let places: Vec<_> = batch.samples().map(|sample| sample.position).collect();
        let along = |a: &&Vec3, b: &&Vec3| a.x.total_cmp(&b.x);
        for (side, place) in ends
            .iter_mut()
            .zip([places.iter().min_by(along), places.iter().max_by(along)])
        {
            side.push(place.unwrap().y.round());
        }
        assert!(
            batch.samples().all(|sample| sample.color == Vec3::Y),
            "the lines are green"
        );
        assert!(
            batch.samples().any(|sample| sample.alpha > 0.5),
            "the lines are seen"
        );
    });
    for side in &mut ends {
        side.sort_by(f32::total_cmp);
        side.dedup();
    }
    ends
}

#[test]
fn a_preview_of_a_line_runs_along_both_sides_of_what_it_reaches() {
    assert_eq!(
        sides_of_a_line([100., 100.]),
        [vec![-100., 100.], vec![-100., 100.]]
    );
}

#[test]
fn a_preview_of_a_wedge_opens_from_the_hand_to_its_far_width() {
    assert_eq!(sides_of_a_line([0., 540.]), [vec![0.], vec![-540., 540.]]);
}

#[test]
fn autocasting_square_spawns_and_animates_golden_particles() {
    let archive = install();
    let effect = bridge::compile("particles/ui/hud/autocasting_square.vpcf", archive).unwrap();
    assert!(
        effect.coverage.program_complete(),
        "autocasting_square must compile completely: {:?}",
        effect.coverage
    );
    let mut points = ControlPoints::default();
    points.set_transform(CpIndex::ORIGIN, Vec3::ZERO, Quat::IDENTITY);
    points.complete();
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(1).unwrap(),
        variation: 1,
        held: true,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    sim.advance(GameTime::from_micros(1_500_000), &points)
        .unwrap();
    let m0 = sim.metrics();
    let mut batches0 = 0usize;
    let mut samples0 = Vec::new();
    let mut glow_ring_count = 0usize;
    let mut ember_ring_count = 0usize;
    sim.root().render(|batch| {
        batches0 += 1;
        let path = batch.system.definition().path.as_ref();
        for s in batch.samples() {
            let on_ring = s.position.x.abs() > 25.0 || s.position.y.abs() > 25.0;
            if on_ring {
                if path.contains("autocasting_child_embers") {
                    ember_ring_count += 1;
                } else if path.contains("autocasting_child") {
                    glow_ring_count += 1;
                }
            }
            if samples0.len() < 12 {
                samples0.push((s.position, s.radius, s.alpha, s.color));
            }
        }
    });
    sim.advance(GameTime::from_micros(2_000_000), &points)
        .unwrap();
    let m1 = sim.metrics();
    let mut samples1 = Vec::new();
    sim.root().render(|batch| {
        for s in batch.samples() {
            if samples1.len() < 12 {
                samples1.push((s.position, s.radius, s.alpha, s.color));
            }
        }
    });
    assert!(m0.live > 0 && m1.live > 0, "expected live particles");
    assert_eq!(
        batches0, 2,
        "expected both autocasting_child and autocasting_child_embers batches"
    );
    assert!(
        glow_ring_count > 0 && ember_ring_count > 0,
        "expected both glow ({glow_ring_count}) and embers ({ember_ring_count}) along the outer square snapshot ring"
    );
    assert_ne!(samples0, samples1, "expected particles to move across 0.5s");
}

#[test]
fn named_model_sequence_switches_at_end_cap() {
    #[derive(Debug)]
    struct Flat;
    impl gemdota_particles::geometry::Terrain for Flat {
        fn trace(&self, start: Vec3, end: Vec3) -> gemdota_particles::geometry::Trace {
            let t = if (end.z - start.z).abs() > 1e-6 {
                (-start.z / (end.z - start.z)).clamp(0., 1.)
            } else {
                0.
            };
            let hit = start + (end - start) * t;
            gemdota_particles::geometry::Trace::Hit {
                position: Vec3::new(hit.x, hit.y, 0.),
                normal: Vec3::Z,
            }
        }
    }
    let archive = install();
    let effect = bridge::compile(&archive.hero("earthshaker_fissure"), archive).unwrap();
    assert!(
        effect.coverage.unsupported.is_empty(),
        "fissure unsupported: {:?}",
        effect.coverage.unsupported
    );
    let mut points = ControlPoints::default();
    points.set_terrain(Arc::new(Flat));
    points.set_transform(CpIndex::ORIGIN, Vec3::ZERO, Quat::IDENTITY);
    points.set_transform(CpIndex::new(1).unwrap(), Vec3::X * 1200., Quat::IDENTITY);
    points.set_transform(CpIndex::new(2).unwrap(), Vec3::X * 8., Quat::IDENTITY);
    points.complete();
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(6).unwrap(),
        variation: 0,
        held: true,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    for frame in 1..=90 {
        sim.advance(GameTime::from_micros(frame * 33_333), &points)
            .unwrap();
    }
    let before: Vec<u32> = sim.root().particles().second_sequence().to_vec();
    assert_eq!(before.len(), 24);
    assert!(
        before.iter().all(|&seq| seq == 4),
        "halt sequence: {before:?}"
    );
    sim.apply(Action::EndCap);
    sim.advance(GameTime::from_micros(91 * 33_333), &points)
        .unwrap();
    let after: Vec<u32> = sim.root().particles().second_sequence().to_vec();
    assert!(
        after.iter().all(|&seq| seq == 7),
        "end-cap sequence: {after:?}"
    );
}

#[test]
fn phyllotaxis_scale_cp_places_split_earth_rock_spikes_across_radius() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("leshrac_split_earth"), archive).unwrap();
    assert!(
        effect.coverage.unsupported.is_empty(),
        "split earth unsupported: {:?}",
        effect.coverage.unsupported
    );
    let max_dist_at = |radius: f32| {
        let mut pts = ControlPoints::default();
        pts.set_terrain(Arc::new(Ground));
        pts.set_transform(CpIndex::ORIGIN, Vec3::ZERO, Quat::IDENTITY);
        pts.set_transform(
            CpIndex::new(1).unwrap(),
            Vec3::splat(radius),
            Quat::IDENTITY,
        );
        pts.complete();
        let mut sim = CpuParticleSim::new(
            effect.definition.clone(),
            Start {
                at: GameTime::from_micros(0),
                id: EffectId::new(21).unwrap(),
                variation: 0,
                held: true,
            },
            &pts,
        );
        sim.advance(GameTime::from_micros(100_000), &pts).unwrap();
        let mut count = 0usize;
        let mut farthest = 0.0_f32;
        let mut inner_radius = 0.0_f32;
        let mut outer_radius = f32::INFINITY;
        sim.root().render(|batch| {
            for s in batch.samples() {
                if matches!(s.primitive, Primitive::Model { .. }) {
                    count += 1;
                    let d = Vec3::new(s.position.x, s.position.y, 0.0).length();
                    farthest = farthest.max(d);
                    if d < radius * 0.35 {
                        inner_radius = inner_radius.max(s.radius);
                    }
                    if d > radius * 0.75 {
                        outer_radius = outer_radius.min(s.radius);
                    }
                    // Split Earth's empty [0, 0] ColorInterpolate must be a no-op, leaving spikes neutral.
                    assert!(
                        (s.color.x - s.color.y).abs() < 1e-3
                            && (s.color.y - s.color.z).abs() < 1e-3,
                        "expected neutral rock spike tint, got {:?}",
                        s.color
                    );
                }
            }
        });
        assert!(
            outer_radius < inner_radius,
            "expected phyllotaxis m_fRadPerPointTo=0.5 to shrink outer spikes ({outer_radius}) below inner ({inner_radius})"
        );
        (count, farthest)
    };
    let (small_count, small_far) = max_dist_at(150.0);
    let (large_count, large_far) = max_dist_at(300.0);
    assert!(
        small_count >= 30,
        "expected >=30 rock spikes, got {small_count}"
    );
    assert!(
        large_count >= small_count,
        "expected >= spikes at larger radius: small={small_count}, large={large_count}"
    );
    assert!(
        large_far > small_far * 1.5,
        "expected CP1.x radius scaling: small={small_far}, large={large_far}"
    );
}

#[test]
fn render_blobs_emits_ice_wall_metaballs_along_wall_segment() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("invoker_ice_wall"), archive).unwrap();
    assert!(
        effect.coverage.unsupported.is_empty(),
        "ice wall unsupported: {:?}",
        effect.coverage.unsupported
    );
    let mut pts = ControlPoints::default();
    pts.set_terrain(Arc::new(Ground));
    pts.set_transform(CpIndex::ORIGIN, Vec3::ZERO, Quat::IDENTITY);
    pts.set_transform(CpIndex::new(1).unwrap(), Vec3::X * 1200., Quat::IDENTITY);
    pts.set_transform(CpIndex::new(2).unwrap(), Vec3::ZERO, Quat::IDENTITY);
    pts.set_transform(CpIndex::new(3).unwrap(), Vec3::ZERO, Quat::IDENTITY);
    pts.complete();
    let mut sim = CpuParticleSim::new(
        effect.definition,
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(22).unwrap(),
            variation: 0,
            held: true,
        },
        &pts,
    );
    sim.advance(GameTime::from_micros(200_000), &pts).unwrap();
    let mut count = 0usize;
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut params = None;
    sim.root().render(|batch| {
        for s in batch.samples() {
            if let Primitive::Blob {
                cube_width,
                cutoff_radius,
                render_radius,
                ..
            } = s.primitive
            {
                count += 1;
                min_x = min_x.min(s.position.x);
                max_x = max_x.max(s.position.x);
                params = Some((cube_width, cutoff_radius, render_radius));
            }
        }
    });
    assert!(
        count >= 40,
        "expected >=40 ice wall blob particles, got {count}"
    );
    assert!(
        max_x - min_x > 1000.0,
        "expected blobs spanning wall segment, got [{min_x}, {max_x}]"
    );
    let (cw, cut, rr) = params.expect("blob parameters");
    assert!(cw >= 20.0 && cut >= 50.0 && rr >= 15.0, "params={params:?}");
}

#[test]
fn controlpoint_light_half_lambert_compiles_for_sun_strike_smoke() {
    let archive = install();
    let effect =
        bridge::compile(&archive.hero("invoker_sun_strike_orange_smoke"), archive).unwrap();
    assert!(
        effect.coverage.unsupported.is_empty(),
        "sun strike orange smoke unsupported: {:?}",
        effect.coverage.unsupported
    );
    assert!(
        effect.definition.operators.iter().any(|stage| matches!(
            &stage.function,
            gemdota_particles::bridge::Update::Particle(op)
                if matches!(op.as_ref(), gemdota_particles::Operator::Lights(light) if light.half_lambert)
        )),
        "expected Half-Lambert point light operator"
    );
}

#[test]
fn chaos_meteor_end_cap_spawns_crumble_at_roll_endpoint() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("invoker_chaos_meteor"), archive).unwrap();
    let mut pts = ControlPoints::default();
    pts.set_terrain(Arc::new(Ground));
    pts.set_transform(CpIndex::ORIGIN, Vec3::ZERO, Quat::IDENTITY);
    pts.set_transform(CpIndex::new(1).unwrap(), Vec3::X * 300., Quat::IDENTITY);
    pts.set_transform(CpIndex::new(4).unwrap(), Vec3::ZERO, Quat::IDENTITY);
    pts.complete();
    let mut sim = CpuParticleSim::new(
        effect.definition,
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(23).unwrap(),
            variation: 0,
            held: true,
        },
        &pts,
    );
    for step in 1..=46 {
        sim.advance(GameTime::from_micros(step * 33_333), &pts)
            .unwrap();
    }
    sim.apply(Action::EndCap);
    sim.apply(Action::Release);
    for step in 47..=56 {
        sim.advance(GameTime::from_micros(step * 33_333), &pts)
            .unwrap();
    }
    let mut crumble_pos = None;
    let mut crumble_seq = None;
    sim.root().render(|batch| {
        if batch.system.definition().path.contains("crumble") {
            for s in batch.samples() {
                if let Primitive::Model { playing, .. } = s.primitive {
                    crumble_pos = Some(s.position);
                    crumble_seq = playing.map(|p| p.sequence);
                }
            }
        }
    });
    let pos = crumble_pos.expect("expected crumble model particle after EndCap");
    assert!(
        (pos.x - 455.0).abs() < 30.0,
        "expected crumble near roll endpoint ~455u, got {pos:?}"
    );
    assert_eq!(crumble_seq, Some(1), "expected crumble sequence 1");
}

#[test]
fn muerta_calling_model_particle_follows_driven_orbit_and_hands_off_to_run_child() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("muerta_calling"), archive).unwrap();
    let radius = 340.0_f32;
    let orbit_pos = |t: f32| {
        // Accelerating CCW orbit matching Dota's Calling (~8° at 0.4s, ~45° at 1.2s, ~151° at 2.4s).
        let deg = 26.2 * t * t;
        let rad = deg.to_radians();
        let (sin, cos) = libm::sincosf(rad);
        Vec3::new(radius * cos, radius * sin, 0.0)
    };
    let make_pts = |t: f32| {
        let mut pts = ControlPoints::default();
        pts.set_terrain(Arc::new(Ground));
        pts.set_transform(CpIndex::ORIGIN, orbit_pos(t), Quat::IDENTITY);
        pts.set_transform(
            CpIndex::new(1).unwrap(),
            Vec3::new(340.0, 0.0, 0.0),
            Quat::IDENTITY,
        );
        pts.set_transform(CpIndex::new(2).unwrap(), Vec3::ZERO, Quat::IDENTITY);
        pts.complete();
        pts
    };
    let mut sim = CpuParticleSim::new(
        effect.definition,
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(24).unwrap(),
            variation: 0,
            held: true,
        },
        &make_pts(0.0),
    );
    let mut observed = Vec::new();
    let checkpoints = [12i64, 36, 48, 72]; // 0.4s, 1.2s, 1.6s, 2.4s at 30 Hz
    for step in 1..=72 {
        let t = step as f32 / 30.0;
        let pts = make_pts(t);
        sim.advance(GameTime::from_micros(step * 33_333), &pts)
            .unwrap();
        if checkpoints.contains(&step) {
            let mut models = Vec::new();
            sim.root().render(|batch| {
                for s in batch.samples() {
                    if matches!(s.primitive, Primitive::Model { .. }) {
                        let ang = libm::atan2f(s.position.y, s.position.x)
                            .to_degrees()
                            .rem_euclid(360.0);
                        models.push((batch.system.definition().path.clone(), ang, s.position));
                    }
                }
            });
            let expected = (26.2 * t * t).rem_euclid(360.0);
            assert!(
                !models.is_empty(),
                "expected at least one rendered ghost model at t={t:.2}s"
            );
            for (path, ang, pos) in &models {
                let diff = ((ang - expected + 540.0).rem_euclid(360.0) - 180.0).abs();
                assert!(
                    diff < 3.0,
                    "ghost {path} at t={t:.2}s has angle {ang:.1}° (pos {pos:?}), expected {expected:.1}°"
                );
            }
            observed.push((step, expected, models.len()));
        }
    }
    assert_eq!(observed.len(), checkpoints.len());
}

#[test]
fn aftershock_warp_decodes_structured_refract_amount() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("earthshaker_aftershock_warp"), archive).unwrap();
    let refractions: Vec<f32> = effect
        .definition
        .renderers
        .iter()
        .filter_map(|stage| stage.function.extras.refraction)
        .collect();
    assert!(
        !refractions.is_empty(),
        "expected refractive renderer in earthshaker_aftershock_warp"
    );
    for amount in refractions {
        assert!(
            (amount - 0.05).abs() < 1e-4,
            "expected literal PF_TYPE_LITERAL refract amount 0.05, got {amount}"
        );
    }
}

#[test]
fn select_unit_ring_aligns_normal_to_flat_and_sloped_ground_across_frames() {
    use gemdota_particles::geometry::{Terrain, Trace};
    #[derive(Debug)]
    struct SlopedGround(Vec3);
    impl Terrain for SlopedGround {
        fn trace(&self, start: Vec3, _end: Vec3) -> Trace {
            Trace::Hit {
                position: Vec3::new(start.x, start.y, 128.0),
                normal: self.0.normalize(),
            }
        }
    }

    let archive = install();
    let effect = bridge::compile("particles/ui_mouseactions/select_unit.vpcf", archive).unwrap();
    let expected_normals = [Vec3::Z, Vec3::new(0.5, 0.0, 0.866_025_4).normalize()];
    for expected in expected_normals {
        let make_pts = || {
            let mut pts = ControlPoints::default();
            pts.set_terrain(Arc::new(SlopedGround(expected)));
            pts.set_transform(CpIndex::ORIGIN, Vec3::new(0.0, 0.0, 128.0), Quat::IDENTITY);
            // Caller re-sends CP1 RGB with identity orientation every frame.
            pts.set_transform(
                CpIndex::new(1).unwrap(),
                Vec3::new(255.0, 0.0, 0.0),
                Quat::IDENTITY,
            );
            pts.set_transform(
                CpIndex::new(2).unwrap(),
                Vec3::new(70.0, 255.0, 1.0),
                Quat::IDENTITY,
            );
            pts.complete();
            pts
        };
        let pts0 = make_pts();
        let mut sim = CpuParticleSim::new(
            Arc::clone(&effect.definition),
            Start {
                at: GameTime::from_micros(0),
                id: EffectId::new(25).unwrap(),
                variation: 1,
                held: false,
            },
            &pts0,
        );
        for step_us in [16_667_i64, 60_000, 150_000] {
            let pts = make_pts();
            sim.advance(GameTime::from_micros(step_us), &pts).unwrap();
            let mut normals = Vec::new();
            sim.root().render(|batch| {
                for s in batch.samples() {
                    if matches!(s.primitive, Primitive::Sprite { .. }) {
                        normals.push(s.normal);
                    }
                }
            });
            assert!(
                !normals.is_empty(),
                "expected select_unit sprite at {step_us}us for ground normal {expected:?}"
            );
            for normal in normals {
                let dot = normal.normalize().dot(expected);
                assert!(
                    dot > 0.99,
                    "select_unit normal {normal:?} did not align to ground {expected:?} (dot={dot}) at {step_us}us"
                );
            }
        }
    }
}

#[test]
fn enigma_eidolon_ambient_aligns_continuous_particles_to_ground_normal() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("enigma_eidolon_ambient"), archive).unwrap();
    let mut pts = ControlPoints::default();
    pts.set_terrain(Arc::new(Ground));
    pts.set_transform(CpIndex::ORIGIN, Vec3::ZERO, Quat::IDENTITY);
    pts.complete();
    let mut sim = CpuParticleSim::new(
        effect.definition,
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(26).unwrap(),
            variation: 2,
            held: true,
        },
        &pts,
    );
    for step in 1..=30 {
        sim.advance(GameTime::from_micros(step * 33_333), &pts)
            .unwrap();
    }
    let mut normals = Vec::new();
    sim.root().render(|batch| {
        if batch
            .system
            .definition()
            .path
            .ends_with("enigma_eidolon_ambient.vpcf")
        {
            for s in batch.samples() {
                if matches!(s.primitive, Primitive::Sprite { .. }) {
                    normals.push(s.normal);
                }
            }
        }
    });
    assert!(
        normals.len() >= 2,
        "expected continuously emitted eidolon ambient sprites, got {}",
        normals.len()
    );
    for normal in normals {
        assert!(
            normal.normalize().dot(Vec3::Z) > 0.99,
            "expected ground-aligned eidolon ambient normal +Z, got {normal:?}"
        );
    }
}

#[test]
fn smoke_initiation_compiles_completely_and_emits_glow_b() {
    let archive = install();
    let effect = bridge::compile("particles/items_fx/smoke_initiation.vpcf", archive).unwrap();
    assert!(
        effect.coverage.unsupported.is_empty(),
        "expected zero unsupported stages in smoke_initiation tree, got {:?}",
        effect.coverage.unsupported
    );
    let mut pts = ControlPoints::default();
    pts.set_terrain(Arc::new(Ground));
    pts.set_transform(CpIndex::ORIGIN, Vec3::new(0.0, 0.0, 220.0), Quat::IDENTITY);
    pts.complete();
    let mut sim = CpuParticleSim::new(
        effect.definition,
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(27).unwrap(),
            variation: 3,
            held: true,
        },
        &pts,
    );
    for step_us in [100_000_i64, 550_000] {
        sim.advance(GameTime::from_micros(step_us), &pts).unwrap();
        let mut glow_b_samples = 0usize;
        sim.root().render(|batch| {
            if batch
                .system
                .definition()
                .path
                .ends_with("smoke_initiation_glow_b.vpcf")
            {
                glow_b_samples += batch.samples().count();
            }
        });
        assert!(
            glow_b_samples > 0,
            "expected smoke_initiation_glow_b to render sprites at {step_us}us"
        );
    }
}

#[test]
fn elder_titan_earth_splitter_compiles_side_branches_without_origin_pileup() {
    let archive = install();
    let path = "particles/units/heroes/hero_elder_titan/elder_titan_earth_splitter.vpcf";
    let effect = bridge::compile(path, archive).unwrap();
    for required in [
        "C_OP_SetRandomControlPointPosition",
        "C_OP_EnableChildrenFromParentParticleCount",
    ] {
        assert!(
            !effect
                .coverage
                .unsupported
                .keys()
                .any(|k| k.contains(required)),
            "expected {required} to be supported, got {:?}",
            effect.coverage.unsupported
        );
    }
    let dir = Vec3::new(1.0, -1.0, 0.0).normalize();
    let perp = Vec3::new(-dir.y, dir.x, 0.0);
    let end = dir * 2400.0;
    let facing = Quat::from_rotation_z(-std::f32::consts::FRAC_PI_4);
    let mut pts = ControlPoints::default();
    pts.set_terrain(Arc::new(Ground));
    pts.set_transform(CpIndex::ORIGIN, Vec3::ZERO, facing);
    pts.set_transform(CpIndex::new(1).unwrap(), end, facing);
    let effect_delay = 314.0 / 100.0;
    pts.set_transform(
        CpIndex::new(3).unwrap(),
        Vec3::new(0.0, effect_delay, 0.0),
        Quat::IDENTITY,
    );
    pts.complete();
    let mut sim = CpuParticleSim::new(
        effect.definition,
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(28).unwrap(),
            variation: 11,
            held: true,
        },
        &pts,
    );
    let collect = |sim: &CpuParticleSim| -> (usize, usize, Vec<Vec3>, Vec<Vec3>) {
        let mut main_b = Vec::new();
        let mut side = Vec::new();
        let mut active_side_children = 0usize;
        sim.root().render(|batch| {
            let p = &batch.system.definition().path;
            if p.ends_with("elder_titan_earth_splitter_b.vpcf") {
                main_b.extend(batch.samples().map(|s| s.position));
            } else if p.ends_with("elder_titan_earth_splitter_side_branch_child.vpcf") {
                let count = batch.samples().count();
                if count > 0 {
                    active_side_children += 1;
                    side.extend(batch.samples().map(|s| s.position));
                }
            }
        });
        (main_b.len(), active_side_children, main_b, side)
    };

    for step in 1..=45 {
        sim.advance(GameTime::from_micros(step * 33_333), &pts)
            .unwrap();
    }
    let (b_1500, active_1500, main_1500, side_1500) = collect(&sim);
    assert!(
        b_1500 >= 10,
        "expected main fissure _b samples at 1500ms, got {b_1500}"
    );
    assert!(
        (2..16).contains(&active_1500),
        "expected progressive side-branch activation (2..16) at 1500ms, got {active_1500}"
    );
    let max_main_along = main_1500
        .iter()
        .map(|p| p.dot(dir))
        .fold(f32::NEG_INFINITY, f32::max);
    let max_side_along = side_1500
        .iter()
        .map(|p| p.dot(dir))
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        max_side_along <= max_main_along + 350.0,
        "stray side-branch crack ahead of fissure tip: max_side={max_side_along:.1}, max_main={max_main_along:.1}"
    );

    for step in 46..=75 {
        sim.advance(GameTime::from_micros(step * 33_333), &pts)
            .unwrap();
    }
    let (b_2500, active_2500, _, side_2500) = collect(&sim);
    assert!(b_2500 > b_1500, "expected _b to grow: {b_1500} -> {b_2500}");
    assert!(
        active_2500 > active_1500,
        "expected more side branches at 2500ms than 1500ms: {active_1500} -> {active_2500}"
    );
    // Branches should fan out laterally on BOTH sides of the fissure (not piled up at origin).
    let lateral_min = side_2500
        .iter()
        .map(|p| p.dot(perp))
        .fold(f32::INFINITY, f32::min);
    let lateral_max = side_2500
        .iter()
        .map(|p| p.dot(perp))
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        lateral_min < -100.0 && lateral_max > 100.0,
        "expected bilateral side branches, got lateral range [{lateral_min:.1}, {lateral_max:.1}]"
    );
    let far_along = side_2500.iter().filter(|p| p.dot(dir) > 800.0).count();
    assert!(
        far_along >= 10,
        "expected side branches distributed down the fissure (>800u), got {far_along}"
    );
}

#[test]
fn select_unit_honors_include_water_and_trace_range() {
    use gemdota_particles::geometry::{Terrain, Trace};
    // Sloped riverbed at z=100 vs flat water surface at z=128.
    #[derive(Debug)]
    struct Riverbed;
    impl Terrain for Riverbed {
        fn trace(&self, start: Vec3, end: Vec3) -> Trace {
            let z = 100.0;
            if (end.z..=start.z).contains(&z) {
                Trace::Hit {
                    position: Vec3::new(start.x, start.y, z),
                    normal: Vec3::new(0.6, 0.0, 0.8).normalize(),
                }
            } else {
                Trace::Miss
            }
        }
        fn trace_to_water(&self, start: Vec3, end: Vec3) -> Trace {
            let z = 128.0;
            if (end.z..=start.z).contains(&z) {
                Trace::Hit {
                    position: Vec3::new(start.x, start.y, z),
                    normal: Vec3::Z,
                }
            } else {
                Trace::Miss
            }
        }
    }

    let archive = install();
    // select_unit.vpcf authors m_bIncludeWater=true, m_flMaxTraceLength=512, default m_flTraceOffset=64.
    let effect = bridge::compile("particles/ui_mouseactions/select_unit.vpcf", archive).unwrap();
    let make_pts = |z: f32| {
        let mut pts = ControlPoints::default();
        pts.set_terrain(Arc::new(Riverbed));
        pts.set_transform(CpIndex::ORIGIN, Vec3::new(0.0, 0.0, z), Quat::IDENTITY);
        pts.set_transform(
            CpIndex::new(1).unwrap(),
            Vec3::new(255.0, 0.0, 0.0),
            Quat::IDENTITY,
        );
        pts.set_transform(
            CpIndex::new(2).unwrap(),
            Vec3::new(70.0, 255.0, 1.0),
            Quat::IDENTITY,
        );
        pts.complete();
        pts
    };

    // Over river water (z=128): trace_to_water hits flat water (+Z), NOT sloped riverbed (0.6, 0, 0.8).
    let pts = make_pts(128.0);
    let mut sim = CpuParticleSim::new(
        Arc::clone(&effect.definition),
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(29).unwrap(),
            variation: 1,
            held: false,
        },
        &pts,
    );
    sim.advance(GameTime::from_micros(33_333), &pts).unwrap();
    let mut normals = Vec::new();
    sim.root().render(|batch| {
        normals.extend(batch.samples().map(|s| s.normal));
    });
    assert!(!normals.is_empty());
    assert!(
        normals[0].normalize().dot(Vec3::Z) > 0.999,
        "expected flat water normal +Z with m_bIncludeWater=true, got {:?}",
        normals[0]
    );

    // High above max trace length (z=800 -> start=864, end=352 > 128): misses water/ground and
    // falls back to input CP's up axis rather than snapping to a distant surface.
    let high_pts = make_pts(800.0);
    let mut high_sim = CpuParticleSim::new(
        Arc::clone(&effect.definition),
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(30).unwrap(),
            variation: 1,
            held: false,
        },
        &high_pts,
    );
    high_sim
        .advance(GameTime::from_micros(33_333), &high_pts)
        .unwrap();
    let cp1 = &high_sim.root().control_points()[CpIndex::new(1).unwrap()];
    assert!(
        cp1.forward.dot(Vec3::Z) > 0.999,
        "expected fallback to input up when beyond m_flMaxTraceLength, got {:?}",
        cp1.forward
    );
}

#[test]
fn smoke_initiation_model_propagates_center_offset_and_treant_trails_compiles() {
    let archive = install();
    let smoke = bridge::compile("particles/items_fx/smoke_initiation.vpcf", archive).unwrap();
    let mut pts = ControlPoints::default();
    pts.set_terrain(Arc::new(Ground));
    pts.set_transform(CpIndex::ORIGIN, Vec3::ZERO, Quat::IDENTITY);
    pts.complete();
    let mut sim = CpuParticleSim::new(
        smoke.definition,
        Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(31).unwrap(),
            variation: 1,
            held: true,
        },
        &pts,
    );
    sim.advance(GameTime::from_micros(300_000), &pts).unwrap();
    let mut saw_centered_model = false;
    sim.root().render(|batch| {
        for s in batch.samples() {
            if let Primitive::Model { center_offset, .. } = s.primitive
                && center_offset
            {
                saw_centered_model = true;
            }
        }
    });
    assert!(
        saw_centered_model,
        "expected smoke_initiation_model.vpcf to propagate m_bCenterOffset=true"
    );

    let treant = bridge::compile(
        "particles/units/heroes/hero_treant/treant_overgrowth_trails.vpcf",
        archive,
    )
    .unwrap();
    assert!(
        !treant
            .coverage
            .unsupported
            .keys()
            .any(|k| k.contains("RandomSecondSequence")),
        "expected C_INIT_RandomSecondSequence with min>max to compile cleanly, got {:?}",
        treant.coverage.unsupported
    );
}

/// Points for systems whose speed is held at 1300: some read it off CP1 and others off CP2, where
/// what they fly along a path to is 600 away.
fn points_at_speed() -> ControlPoints {
    let mut points = ControlPoints::default();
    points.set_terrain(Arc::new(Ground));
    let given = [
        (1, Vec3::new(600., 0., 0.)),
        (2, Vec3::new(1300., 0., 0.)),
        (4, Vec3::new(20., 1., 0.)),
    ];
    for (index, value) in given {
        points.set_transform(CpIndex::new(index).unwrap(), value, Quat::IDENTITY);
    }
    points.complete();
    points
}

/// The way of `abaddon_death_coil.vpcf` has it at its end within a tenth of a second. Its speed is all
/// that keeps it from being there at once.
#[test]
fn a_coil_flies_along_its_way_no_faster_than_its_speed() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("abaddon_death_coil"), archive).unwrap();
    let points = points_at_speed();
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(7).unwrap(),
        variation: 3,
        held: true,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    let flown = (0..=60).map(|frame| {
        let micros = frame * 16_667;
        sim.advance(GameTime::from_micros(micros), &points).unwrap();
        (micros, sim.root().particles().pos()[0].x)
    });
    let flown: Vec<_> = flown.collect();
    for steps in flown.windows(2) {
        let [(before, from), (after, to)] = [steps[0], steps[1]];
        let most = 1300. * (after - before) as f32 / 1e6;
        assert!(to - from <= most + 0.1, "{from} to {to} by {after}");
    }
    let arrives = flown.iter().find(|(_, x)| *x > 595.);
    let arrives = arrives.expect("it gets there").0;
    assert!((440_000..=510_000).contains(&arrives), "{arrives}");
}

/// Six beetles are put 48 around the middle of a swarm the moment it sets out. That takes no time,
/// so that their greatest speed does not hold them back.
#[test]
fn beetles_set_out_from_where_they_are_put_around_their_swarm() {
    let archive = install();
    let effect = bridge::compile(&archive.hero("weaver_swarm_projectile"), archive).unwrap();
    let points = points_at_speed();
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(7).unwrap(),
        variation: 3,
        held: true,
    };
    let mut sim = CpuParticleSim::new(effect.definition, start, &points);
    sim.advance(GameTime::from_micros(0), &points).unwrap();
    let middle = sim.root().particles().pos()[0];
    let beetles = sim.root().children()[1].particles().pos().iter();
    let far: Vec<_> = beetles.map(|at| at.distance(middle)).collect();
    assert_eq!(far.len(), 6);
    assert!(far.iter().all(|far| *far > 44.), "{far:?}");
}

/// Coils, rings and spirits that a path or a circle drags along faster than they may go.
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[test]
fn what_is_dragged_at_the_most_speed_goes_alike_on_the_cpu_and_the_gpu() {
    let _gpu = crate::gpu_permit();
    let trees = [
        "abaddon_death_coil",
        "razor_plasmafield",
        "void_spirit_pulse",
        "nevermore_souls",
        "enchantress_shard_overhead",
        "witchdoctor_ward_skull",
        "stormspirit_moving_remnant",
    ];
    let trees = trees.map(|name| install().hero(name));
    let instants: Vec<_> = (0..45).map(|frame| frame * 33_333).collect();
    let bearer = |us: i64| Vec3::new(us as f32 * 0.0002, us as f32 * -0.0001, 0.);
    match_devices(
        &trees,
        &points_at_speed(),
        &instants,
        |us| match us {
            999_990 => (1..=3)
                .map(|id| (EffectId::new(id).unwrap(), Action::EndCap))
                .collect(),
            _ => Vec::new(),
        },
        |us, inputs| inputs.set_transform(CpIndex::ORIGIN, bearer(us), Quat::IDENTITY),
        |_, _| {},
    );
}
