//! Where functions put the particles that are born, and what they give them.
use crate::written::{Written, advance, close, placed, pool_below};
use gemdota_particles::{
    BonePose, ControlPoint, ControlPoints, CpIndex, Hitbox, Hitboxes, Quat, Vec3,
    geometry::{Terrain, Trace},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn born(count: usize, initializers: &str) -> Written {
    Written::burst(count, &format!("m_Initializers = [ {initializers} ]"))
}

fn positions(tree: &Written, points: &ControlPoints) -> Vec<Vec3> {
    tree.start(points).root().particles().pos().to_vec()
}

/// A model at (10, 20, 50) with one bone at (1, 2, 100) on it, turned a quarter to the left, and a
/// box of this half size about that.
fn model(half: Vec3) -> ControlPoints {
    let mut points = placed(&[(1, Vec3::Z * 200.)]);
    let hitbox = Hitbox {
        bone: 0,
        min: -half,
        max: half,
    };
    let model = ControlPoint {
        pos: Vec3::new(10., 20., 50.),
        hitboxes: Hitboxes::new([("default", hitbox)]),
        ..ControlPoint::default()
    };
    points.set(CpIndex::ORIGIN, model);
    let bone = BonePose {
        translation: Vec3::new(1., 2., 100.),
        orientation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
    };
    points.set_bone_transforms(CpIndex::ORIGIN, vec![bone].into());
    points
}

/// Solid from x = 24 on, and under water up to z = 33 unless it is dry.
#[derive(Debug)]
struct Shore {
    is_dry: bool,
}

impl Terrain for Shore {
    fn trace(&self, start: Vec3, end: Vec3) -> Trace {
        if start.x < 24. && end.x >= 24. {
            Trace::Hit {
                position: Vec3::new(24., start.y, start.z),
                normal: Vec3::NEG_X,
            }
        } else {
            Trace::Miss
        }
    }

    fn trace_to_water(&self, start: Vec3, _: Vec3) -> Trace {
        if self.is_dry {
            return Trace::Miss;
        }
        Trace::Beside {
            position: Vec3::new(start.x, start.y, 33.),
            normal: Vec3::Z,
        }
    }
}

fn at_height(keys: &str) -> Written {
    born(
        1,
        &format!(r#"{{ _class = "C_INIT_CreateOnModelAtHeight" m_flDesiredHeight = 6.0 {keys} }}"#),
    )
}

#[test]
fn a_forced_height_counts_from_the_model_or_from_another_point() {
    let points = model(Vec3::ZERO);
    for (keys, height) in [
        ("m_bForceZ = true", 56.),
        ("m_bForceZ = true m_nHeightCP = 1", 206.),
        ("m_nHeightCP = 1", 150.),
    ] {
        let found = positions(&at_height(keys), &points);
        assert_eq!(found, [Vec3::new(11., 22., height)], "{keys}");
    }
}

#[test]
fn a_forced_height_counts_from_the_water_and_without_any_nothing_is_born() {
    let tree = at_height("m_bForceZ = true m_bUseWaterHeight = true");
    let mut points = model(Vec3::ZERO);
    points.set_terrain(Arc::new(Shore { is_dry: false }));
    assert_eq!(positions(&tree, &points), [Vec3::new(11., 22., 39.)]);
    points.set_terrain(Arc::new(Shore { is_dry: true }));
    assert_eq!(positions(&tree, &points), []);
}

const OUT_OF_THE_BOX: &str = r#"
    { _class = "C_INIT_CreateOnModel" },
    { _class = "C_INIT_InitialVelocityFromHitbox" m_flVelocityMin = 50.0 m_flVelocityMax = 50.0 }
"#;

/// The game does not turn the way with the bone.
#[test]
fn a_particle_leaves_the_middle_of_its_box_along_the_axes_of_the_box() {
    let sim = born(8, OUT_OF_THE_BOX).start(&model(Vec3::X * 4.));
    let particles = sim.root().particles();
    for (place, velocity) in particles.pos().iter().zip(particles.vel()) {
        // What is along x in the box is along y in the world.
        close(*velocity, Vec3::X * 50. * (place.y - 22.).signum());
    }
}

const PUSHED: &str = r#"{
    _class = "C_INIT_InitialRepulsionVelocity" m_flTraceLength = 48.0
    m_vecOutputMax = [ 2.0, 2.0, 2.0 ] m_nChildCP = 11
}"#;

/// The wall is half as far as it looks, so the push has half its strength.
#[test]
fn a_wall_pushes_what_is_born_beside_it_away() {
    let mut points = placed(&[]);
    points.set_terrain(Arc::new(Shore { is_dry: true }));
    let sim = born(1, PUSHED).start(&points);
    let particles = sim.root().particles();
    assert_eq!(particles.pos(), [Vec3::NEG_X]);
    assert_eq!(particles.vel(), [Vec3::NEG_X * 60.]);
}

/// Solid all around, so that every look ends where it began.
#[derive(Debug, Default)]
struct Buried {
    looks: AtomicUsize,
}

impl Terrain for Buried {
    fn trace(&self, start: Vec3, _: Vec3) -> Trace {
        self.looks.fetch_add(1, Ordering::Relaxed);
        Trace::Hit {
            position: start,
            normal: Vec3::Z,
        }
    }
}

#[test]
fn a_push_that_looks_no_way_at_all_moves_nothing() {
    for reach in [0., -48.] {
        let still = format!(
            r#"{{
                _class = "C_INIT_InitialRepulsionVelocity" m_flTraceLength = {reach:?}
                m_vecOutputMin = [ 1.0, 1.0, 1.0 ] m_vecOutputMax = [ 2.0, 2.0, 2.0 ]
            }}"#
        );
        let mut points = placed(&[]);
        points.set_terrain(Arc::new(Buried::default()));
        let sim = born(1, &still).start(&points);
        let particles = sim.root().particles();
        assert_eq!(particles.pos(), [Vec3::ZERO], "{reach}");
        assert_eq!(particles.vel(), [Vec3::ZERO], "{reach}");
    }
}

/// All are born at one point, around which it is enough to look once.
#[test]
fn a_burst_looks_around_its_point_only_once() {
    let ground = Arc::new(Buried::default());
    let mut points = placed(&[]);
    points.set_terrain(ground.clone());
    let sim = born(50, PUSHED).start(&points);
    assert_eq!(sim.root().particles().len(), 50);
    assert_eq!(ground.looks.load(Ordering::Relaxed), 6);
}

#[test]
fn a_child_takes_over_the_push_that_the_system_above_it_found() {
    let child = r#"{
        m_Emitters = [ {
            _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1 m_flStartTime = 0.1
        } ]
        m_Initializers = [ {
            _class = "C_INIT_InitialRepulsionVelocity" m_nControlPointNumber = 11
            m_bInherit = true m_vecOutputMax = [ 3.0, 3.0, 3.0 ]
        } ]
    }"#;
    let mut points = placed(&[]);
    points.set_terrain(Arc::new(Shore { is_dry: true }));
    let mut sim = Written::pair(&born(1, PUSHED).0[0].1, child).start(&points);
    advance(&mut sim, 100, &points);
    close(pool_below(&sim).pos()[0], Vec3::NEG_X * 1.5);
}

#[test]
fn sequences_with_weights_come_in_runs_or_by_chance() {
    let listed = |entries: &str, keys: &str| {
        let class = r#"_class = "C_INIT_RandomSequence""#;
        let tree = born(
            6,
            &format!("{{ {class} m_WeightedList = [ {entries} ] {keys} }}"),
        );
        let sim = tree.start(&ControlPoints::default());
        sim.root().particles().sequence().to_vec()
    };
    let entries = "{ m_nSequence = 5 m_flRelativeWeight = 2.0 }, { m_nSequence = 7 }";
    assert_eq!(listed(entries, "m_bLinear = true"), [5, 5, 7, 5, 5, 7]);
    let entries = "{ m_nSequence = 3 m_flRelativeWeight = 0.0 }, { m_nSequence = 4 }";
    assert_eq!(listed(entries, "m_nSequenceMax = 9"), [4; 6]);
}

/// Each is a number, and all of them together are none.
#[test]
fn sequences_whose_weights_have_no_sum_are_refused() {
    let heavy = "{ m_nSequence = 5 m_flRelativeWeight = 3e38 }";
    let tree = born(
        1,
        &format!(r#"{{ _class = "C_INIT_RandomSequence" m_WeightedList = [ {heavy}, {heavy} ] }}"#),
    );
    let compiled = gemdota_particles::bridge::compile("root", &tree).expect("a system");
    assert!(!compiled.coverage.program_complete());
}

const DRAWS_A_ROCK: &str = r#"
    m_Renderers = [
        {
            _class = "C_OP_RenderModels"
            m_ModelList = [ { m_model = "rock.vmdl" }, { m_model = "other.vmdl" } ]
            m_modelInput = { m_nType = "PM_TYPE_CONTROL_POINT" m_nControlPoint = 2 }
        },
        { _class = "C_OP_RenderModels" m_ModelList = [ { m_model = "other.vmdl" } ] }
    ]
"#;

fn rocks(count: usize, function: &str) -> Vec<u32> {
    let rest = format!("m_Initializers = [ {{ {function} }} ] {DRAWS_A_ROCK}");
    let sim = Written::burst(count, &rest).start(&placed(&[(2, Vec3::ZERO)]));
    sim.root().particles().sequence().to_vec()
}

/// Whatever model a control point has it draw instead.
#[test]
fn named_sequences_are_those_of_the_first_model_that_a_system_lists() {
    let named = r#"_class = "C_INIT_RandomNamedModelSequence" m_bModelFromRenderer = true"#;
    let some = rocks(
        4,
        &format!(r#"{named} m_bLinear = true m_names = [ "a_4", "b_2" ]"#),
    );
    assert_eq!(some, [4, 2, 4, 2]);
    assert_eq!(rocks(2, named), [0, 0]);
}

/// The first is before those that count, and the last is after them.
#[test]
fn particles_take_named_sequences_by_their_numbers() {
    let counted = r#"
        _class = "C_INIT_RemapParticleCountToNamedModelSequenceScalar"
        m_bModelFromRenderer = true m_nInputMin = 1 m_nInputMax = 2 m_bActiveRange = true
        m_outputMinName = "a_4" m_outputMaxName = "b_2" m_nFieldOutput = 9
    "#;
    assert_eq!(rocks(4, counted), [0, 4, 2, 0]);
}

const SUNFLOWER: &str = r#"
    _class = "C_INIT_CreatePhyllotaxis" m_nControlPointNumber = 1
    m_fsizeOverall = 100.0 m_fpointAngle = 90.0
"#;

#[test]
fn a_sunflower_turns_with_its_point_and_bends_how_far_out_its_seeds_are() {
    let mut points = placed(&[]);
    let quarter = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    points.set_transform(CpIndex::new(1).unwrap(), Vec3::Z * 9., quarter);
    let seeds = |keys: &str| positions(&born(4, &format!("{{ {SUNFLOWER} {keys} }}")), &points);
    // The second of four is half of the way out, a quarter of a turn on.
    close(seeds("")[1], Vec3::new(0., 50., 9.));
    close(
        seeds("m_bUseLocalCoords = true")[1],
        Vec3::new(-50., 0., 9.),
    );
    close(seeds("m_fDistBias = 0.25")[1], Vec3::new(0., 25., 9.));
}

/// The first is as it was, and the last as the function would have it.
#[test]
fn a_function_gives_each_particle_a_share_of_its_value() {
    let tree = born(
        3,
        r#"{
            _class = "C_INIT_InitFloat" m_nOutputField = 3 m_InputValue = 100.0
            m_InputStrength = {
                m_nType = "PF_TYPE_PARTICLE_NUMBER" m_nMapType = "PF_MAP_TYPE_MULT"
                m_flMultFactor = 0.5
            }
        }"#,
    );
    let sim = tree.start(&ControlPoints::default());
    let first = sim.root().particles().radius()[0];
    let middle = f32::midpoint(first, 100.);
    assert_eq!(sim.root().particles().radius(), [first, middle, 100.]);
}

/// How strong a function is means nothing to one that acts at birth, but none does without any.
#[test]
fn a_function_acts_whole_at_birth_at_any_strength() {
    let radius = |strength: f32| {
        let function = r#"{
                _class = "C_INIT_InitFloat" m_nOutputField = 3 m_InputValue = 100.0
                m_flOpStrength = {
                    m_nType = "PF_TYPE_CONTROL_POINT_COMPONENT" m_nMapType = "PF_MAP_TYPE_DIRECT"
                    m_nControlPoint = 1 m_nVectorComponent = 0
                }
            }"#;
        let sim = born(1, function).start(&placed(&[(1, Vec3::X * strength)]));
        sim.root().particles().radius()[0]
    };
    assert_eq!(radius(0.25), 100.);
    assert_ne!(radius(0.), 100.);
}

#[test]
fn a_child_is_born_with_a_vector_and_a_shade_of_its_parent() {
    let parent = born(
        1,
        r#"
        { _class = "C_INIT_InitVec" m_nOutputField = 17 m_InputValue = [ 3.0, 4.0, 5.0 ] },
        { _class = "C_INIT_InitVec" m_nOutputField = 6 m_InputValue = [ 1.0, 0.5, 0.2 ] }
        "#,
    );
    let child = born(
        1,
        r#"
        { _class = "C_INIT_InheritFromParentParticles" m_nFieldOutput = 17 m_flScale = 2.0 },
        { _class = "C_INIT_InheritFromParentParticles" m_nFieldOutput = 6 m_flScale = 0.5 },
        {
            _class = "C_INIT_InitVec" m_nOutputField = 0
            m_InputValue = {
                m_nType = "PVEC_TYPE_PARTICLE_VECTOR" m_nVectorAttribute = 17
                m_vVectorAttributeScale = [ 1.0, 1.0, 1.0 ]
            }
        }
        "#,
    );
    let sim = Written::pair(&parent.0[0].1, &child.0[0].1).start(&ControlPoints::default());
    assert_eq!(pool_below(&sim).pos(), [Vec3::new(6., 8., 10.)]);
    close(pool_below(&sim).color_rgb()[0], Vec3::new(0.5, 0.25, 0.1));
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
mod device {
    use super::*;

    const INSTANTS: [i64; 6] = [0, 50, 100, 340, 700, 1_000];
    const MOVES: &str = r#"m_Operators = [
        { _class = "C_OP_BasicMovement" m_Gravity = [ 0.0, 0.0, -30.0 ] },
        { _class = "C_OP_InterpolateRadius" m_flEndScale = 3.0 }
    ]"#;

    fn matches(count: usize, initializers: &str, points: &ControlPoints) {
        let rest = format!("m_Initializers = [ {initializers} ] {MOVES}");
        let tree = Written::burst(count, &rest);
        tree.match_devices(points, &INSTANTS, |_| vec![], |_, _| {});
    }

    #[test]
    fn particles_put_on_a_model_match_on_both_devices() {
        let points = model(Vec3::new(4., 6., 8.));
        let height = r#"{
            _class = "C_INIT_CreateOnModelAtHeight" m_bForceZ = true m_flDesiredHeight = 6.0
        }"#;
        for initializers in [height, OUT_OF_THE_BOX] {
            matches(9, initializers, &points);
        }
    }

    #[test]
    fn particles_that_a_wall_pushes_match_on_both_devices() {
        let mut points = placed(&[]);
        points.set_terrain(Arc::new(Shore { is_dry: true }));
        matches(3, PUSHED, &points);
    }

    #[test]
    fn particles_that_are_laid_out_and_numbered_match_on_both_devices() {
        let points = placed(&[(1, Vec3::Z * 9.)]);
        let flower = format!("{{ {SUNFLOWER} m_bUseLocalCoords = true m_fDistBias = 0.1 }}");
        let listed = r#"{
            _class = "C_INIT_RandomSequence" m_WeightedList = [
                { m_nSequence = 5 m_flRelativeWeight = 0.4 }, { m_nSequence = 7 }
            ]
        }"#;
        matches(12, &format!("{flower}, {listed}"), &points);
    }
}
