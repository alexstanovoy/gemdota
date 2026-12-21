use crate::support::install;
use gemdota2_particles::bridge;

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

use gemdota2_particles::{
    Action, AdvanceError, ControlPoints, CpIndex, CpuParticleSim, EffectId, GameTime, Quat, Start,
    Vec3,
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
    use gemdota2_particles::gpu::{ABSENT, Program, StageKind};
    let archive = install();
    let effect = bridge::compile(&archive.hero("faceless_void_chronosphere"), archive).unwrap();
    let program = Program::compile(&effect.definition).unwrap();
    assert_eq!(program.systems.len(), 60);
    assert_eq!(program.capacity, 2910);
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
    assert_eq!(slots, 2910);
}

#[test]
fn hook_checkpoint_replays_dense_birth_order_and_moving_control_points() {
    use gemdota2_particles::gpu::State;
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
    use gemdota2_particles::EntityId;
    use gemdota2_particles::binding::{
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
    use gemdota2_particles::geometry::{Terrain, Trace};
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
                gemdota2_particles::Primitive::Trail { .. }
            ));
            submitted += 1;
        }
    });
    assert_eq!(submitted, 200);
}

#[test]
fn duel_child_schedule_distinguishes_stop_drain_and_end_cap() {
    use gemdota2_particles::{Phase, bridge::SystemDefinition};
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
    use gemdota2_particles::{Operator, ScalarField, bridge::Update};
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
    use gemdota2_particles::Initializer;
    fn named(def: &bridge::SystemDefinition) -> Option<&[u32]> {
        def.initializers
            .iter()
            .find_map(|s| match &s.function {
                Initializer::NamedSequence {
                    indices,
                    secondary: true,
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
        let device = gemdota2_particles::gpu::Program::compile(&tree.definition).unwrap();
        assert_eq!(device.systems.len(), nodes);
    }
}

#[test]
fn hook_chain_remaps_observed_visibility_and_requires_a_disclosed_query() {
    use gemdota2_particles::Visibility;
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

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[test]
fn gpu_readback_matches_all_128_bytes_of_every_live_particle() {
    let _gpu = crate::gpu_permit();
    use gemdota2_particles::gpu::{
        self,
        compute::{Evaluator, Launch},
    };
    let archive = install();
    let (device, queue) = device::device();
    let mut points = ControlPoints::default();
    for i in [1, 2, 3, 4, 5, 6, 7, 8, 9, 60, 61, 62] {
        points.set_transform(
            CpIndex::new(i).unwrap(),
            Vec3::splat(if i == 1 { 300. } else { 3. }),
            Quat::IDENTITY,
        );
    }
    let mut cp_samples = Vec::new();
    let mut reference = Vec::new();
    let mut launches = Vec::new();
    for (i, name) in [
        "legion_commander_duel_victory_burst",
        "phoenix_supernova_egg",
        "pudge_meathook",
        "faceless_void_chronosphere",
        "legion_duel_ring",
        "axe_beserkers_call",
    ]
    .into_iter()
    .enumerate()
    {
        let tree = bridge::compile(&archive.hero(name), archive).unwrap();
        let start = Start {
            at: GameTime::from_micros(0),
            id: EffectId::new(i as u64 + 1).unwrap(),
            variation: 21,
            held: true,
        };
        reference.push(CpuParticleSim::new(tree.definition.clone(), start, &points));
        cp_samples.push(points.clone());
        launches.push(Launch {
            definition: tree.definition,
            start,
            points: &points,
        });
    }
    let mut evaluator = Evaluator::new(&device, &queue, &launches).unwrap();
    let mut invoked = 0;
    for us in [
        0, 1_000, 1_000, 33_333, 150_000, 200_000, 204_167, 251_000, 501_000, 700_000, 751_001,
        900_000, 1_100_000,
    ] {
        let at = GameTime::from_micros(us);
        let actions = if us == 700_000 {
            vec![(EffectId::new(4).unwrap(), Action::EndCap)]
        } else if us == 751_001 {
            vec![(EffectId::new(3).unwrap(), Action::Destroy)]
        } else {
            vec![]
        };
        let mut expected = Vec::new();
        for (cpu, inputs) in reference.iter_mut().zip(&mut cp_samples) {
            inputs.set_transform(
                CpIndex::ORIGIN,
                Vec3::new(us as f32 * 0.0001, -13.2, 128.3),
                Quat::IDENTITY,
            );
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
        if us == 204_167 {
            assert!(stats.device_rows >= 200, "{stats:?}");
        }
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
    use gemdota2_particles::bridge::{Decoded, Resources};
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
    use gemdota2_particles::gpu::compute::{Error, Evaluator, Launch, Phase};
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
    use gemdota2_particles::{ScreenShake, gpu::Program};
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
