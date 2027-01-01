//! What functions do at one moment, and the inputs that go by the time of something.
use crate::written::{Written, advance, placed};
use gemdota_particles::{Action, ControlPoints, CpuParticleSim, EffectId, Vec3, Visibility};
use std::sync::Arc;

fn sized(radius: &str, rest: &str) -> Written {
    let size =
        format!(r#"{{ _class = "C_INIT_InitFloat" m_nOutputField = 3 m_InputValue = {radius} }}"#);
    Written::burst(2, &format!("m_Initializers = [ {size} ] {rest}"))
}

const NUMBER: &str = r#"{ m_nType = "PF_TYPE_PARTICLE_NUMBER" m_nMapType = "PF_MAP_TYPE_DIRECT" }"#;

fn operator(text: &str) -> String {
    format!("m_Operators = [ {{ {text} }} ]")
}

/// The first radius after each of these milliseconds.
fn radii(tree: &Written, milliseconds: &[i64], points: &ControlPoints) -> Vec<f32> {
    let mut sim = tree.start(points);
    let after = |at: &i64| {
        advance(&mut sim, *at, points);
        sim.root().particles().radius()[0]
    };
    milliseconds.iter().map(after).collect()
}

const DOUBLES: &str = r#"
    _class = "C_OP_RemapScalarOnceTimed" m_nFieldInput = 3
    m_flInputMax = 50.0 m_flOutputMax = 100.0
"#;

/// A particle twice as large every step would be as large as it can be.
#[test]
fn an_attribute_is_mapped_once_when_its_system_has_run_for_a_time() {
    let points = ControlPoints::default();
    let tree = sized("10.0", &operator(&format!("{DOUBLES} m_flRemapTime = 0.5")));
    let instants = [200, 500, 600, 700, 5_000];
    assert_eq!(radii(&tree, &instants, &points), [10., 10., 20., 20., 20.]);
    // A second where nothing is said.
    let tree = sized("10.0", &operator(DOUBLES));
    assert_eq!(radii(&tree, &[900, 1_100], &points), [10., 20.]);
}

/// They live for ten seconds.
#[test]
fn an_attribute_is_mapped_once_when_its_particle_has_lived_for_a_share() {
    let own = format!("{DOUBLES} m_flRemapTime = 0.5 m_bProportional = true");
    let tree = sized("10.0", &operator(&own));
    let instants = [600, 4_900, 5_100, 5_200];
    let points = ControlPoints::default();
    assert_eq!(radii(&tree, &instants, &points), [10., 10., 20., 20.]);
}

fn rocks(function: &str) -> Written {
    let names = r#"m_bModelFromRenderer = true
        m_inNames = [ "stands_0", "walks_3" ] m_outNames = [ "falls_5" ]"#;
    let renderer = r#"m_Renderers = [
        { _class = "C_OP_RenderModels" m_ModelList = [ { m_model = "rock.vmdl" } ] }
    ]"#;
    let operator = operator(&format!("{function} {names}"));
    Written::burst(1, &format!("{operator} {renderer}"))
}

fn picks(sim: &CpuParticleSim) -> (u32, u32) {
    let particles = sim.root().particles();
    (particles.sequence()[0], particles.second_sequence()[0])
}

/// The names that have none beside them are left as they are.
#[test]
fn a_named_sequence_becomes_another_at_its_time_wherever_that_goes() {
    let points = ControlPoints::default();
    for (output, wanted) in [(9, (5, 0)), (13, (0, 5))] {
        let mut sim = rocks(&format!(
            r#"_class = "C_OP_RemapNamedModelSequenceOnceTimed"
               m_flRemapTime = 0.4 m_nFieldOutput = {output}"#
        ))
        .start(&points);
        advance(&mut sim, 300, &points);
        assert_eq!(picks(&sim), (0, 0));
        advance(&mut sim, 500, &points);
        assert_eq!(picks(&sim), wanted);
    }
}

#[test]
fn a_named_sequence_becomes_another_when_its_system_ends() {
    let points = ControlPoints::default();
    let ends = r#"_class = "C_OP_RemapNamedModelSequenceEndCap" m_nFieldOutput = 13"#;
    let mut sim = rocks(ends).start(&points);
    advance(&mut sim, 300, &points);
    assert_eq!(picks(&sim), (0, 0));
    sim.apply(Action::EndCap);
    advance(&mut sim, 400, &points);
    assert_eq!(picks(&sim), (0, 5));
}

/// How far this point is from the middle tells how much of it is in sight.
#[derive(Debug)]
struct Fog;

impl Visibility for Fog {
    fn fraction(&self, position: Vec3, radius: f32) -> f32 {
        (position.x * radius).clamp(0., 1.)
    }
}

#[test]
fn what_is_seen_of_a_point_is_mapped_onto_an_attribute() {
    let seen = |function: &str, points: &ControlPoints| {
        let keys = "m_flInputMax = 0.5 m_nFieldOutput = 16 m_flRadius = 2.0";
        let tree = sized("5.0", &operator(&format!("{function} {keys}")));
        tree.start(points).root().particles().alpha2()[0]
    };
    let functions = [
        r#"_class = "C_OP_RemapCPVisibilityToScalar" m_nControlPoint = 1"#,
        r#"_class = "C_OP_RemapTransformVisibilityToScalar"
           m_TransformInput = { m_nType = "PT_TYPE_CONTROL_POINT" m_nControlPoint = 1 }"#,
    ];
    for function in functions {
        let mut points = placed(&[(1, Vec3::X * 0.1)]);
        assert_eq!(seen(function, &points), 1., "nobody can tell");
        points.set_visibility(Arc::new(Fog));
        assert_eq!(seen(function, &points), 0.4);
    }
}

fn set_to(input: &str) -> Written {
    sized(
        "5.0",
        &operator(&format!(
            r#"_class = "C_OP_SetFloat" m_nOutputField = 3 m_InputValue = {input}"#
        )),
    )
}

#[test]
fn a_function_reads_how_long_a_point_has_stayed_where_it_is() {
    let tree = set_to(
        r#"{
            m_nType = "PF_TYPE_CONTROL_POINT_CHANGE_AGE" m_nMapType = "PF_MAP_TYPE_MULT"
            m_nControlPoint = 1 m_flMultFactor = 1000.0
        }"#,
    );
    let here = placed(&[(1, Vec3::X)]);
    let there = placed(&[(1, Vec3::Y)]);
    let mut sim = tree.start(&here);
    let mut after = |at, points: &ControlPoints| {
        advance(&mut sim, at, points);
        sim.root().particles().radius()[0].round()
    };
    assert_eq!(after(250, &here), 250.);
    assert_eq!(after(500, &here), 500.);
    assert_eq!(after(600, &there), 0.);
    assert_eq!(after(750, &there), 150.);
}

#[test]
fn a_function_reads_whether_a_point_is_set() {
    let tree = set_to(
        r#"{
            m_nType = "PF_TYPE_CONTROL_POINT_IS_SET" m_nMapType = "PF_MAP_TYPE_MULT"
            m_nControlPoint = 1 m_flMultFactor = 40.0
        }"#,
    );
    let first = |points: &ControlPoints| tree.start(points).root().particles().radius()[0];
    assert_eq!(first(&placed(&[(1, Vec3::ZERO)])), 40.);
    assert_eq!(first(&placed(&[])), 0.);
}

#[test]
fn a_number_that_varies_is_drawn_anew_in_each_step_and_the_same_every_time() {
    let drawn = |mode: &str| {
        let tree = set_to(&format!(
            r#"{{
                m_nType = "PF_TYPE_RANDOM_UNIFORM" m_flRandomMin = 1.0 m_flRandomMax = 100.0
                m_nRandomMode = "PF_RANDOM_MODE_{mode}"
            }}"#
        ));
        radii(&tree, &[100, 200, 300, 400], &ControlPoints::default())
    };
    let varying = drawn("VARYING");
    assert!(varying.windows(2).all(|pair| pair[0] != pair[1]));
    assert!(varying.iter().all(|radius| (1. ..=100.).contains(radius)));
    assert_eq!(varying, drawn("VARYING"));
    let kept = drawn("CONSTANT");
    assert_eq!(kept, [kept[0]; 4]);
}

const NO_BOUNDS: [(f32, f32); 4] = [
    (f32::NAN, 0.5),
    (0.5, f32::NAN),
    (f32::NEG_INFINITY, 0.5),
    (0.5, f32::INFINITY),
];

/// Holds the radius between what the first point has for x and for y.
fn bounded() -> String {
    let from = |component: u8| {
        format!(
            r#"{{
                m_nType = "PF_TYPE_CONTROL_POINT_COMPONENT" m_nMapType = "PF_MAP_TYPE_DIRECT"
                m_nControlPoint = 1 m_nVectorComponent = {component}
            }}"#
        )
    };
    format!(
        r#"_class = "C_OP_ClampScalar" m_nFieldOutput = 3 m_flOutputMin = {} m_flOutputMax = {}"#,
        from(0),
        from(1)
    )
}

#[test]
fn an_attribute_is_held_between_bounds_that_a_point_gives() {
    let held = |bounds: Vec3| {
        let sim = sized(NUMBER, &operator(&bounded())).start(&placed(&[(1, bounds)]));
        sim.root().particles().radius().to_vec()
    };
    assert_eq!(held(Vec3::new(0.25, 0.75, 0.)), [0.25, 0.75]);
    assert_eq!(held(Vec3::new(3., 9., 0.)), [3., 3.]);
}

/// A point far beyond all numbers says nothing of where an attribute belongs.
#[test]
fn an_attribute_is_left_alone_by_bounds_that_are_no_numbers() {
    let tree = sized(NUMBER, &operator(&bounded()));
    for (low, high) in NO_BOUNDS {
        let sim = tree.start(&placed(&[(1, Vec3::new(low, high, 0.))]));
        assert_eq!(sim.root().particles().radius(), [0., 1.], "{low} {high}");
    }
}

/// That moves only the ages at which a function itself fades, and this one never does.
#[test]
fn a_moved_fade_of_a_function_that_never_fades_changes_nothing() {
    let fades = |keys: &str| {
        let fade = format!(
            r#"_class = "C_OP_FadeIn" m_bProportional = false
               m_flFadeInTimeMin = 1.0 m_flFadeInTimeMax = 1.0 {keys}"#
        );
        let points = ControlPoints::default();
        let mut sim = sized("5.0", &operator(&fade)).start(&points);
        advance(&mut sim, 500, &points);
        sim.root().particles().alpha()[0]
    };
    let plain = fades("");
    assert!((0.1..0.9).contains(&plain), "{plain}");
    assert_eq!(fades("m_flOpTimeOffsetMax = 1.0"), plain);
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
mod device {
    use super::*;

    const INSTANTS: [i64; 7] = [0, 50, 100, 340, 700, 1_000, 1_300];
    const GROWS: &str = r#"{ _class = "C_OP_InterpolateRadius" m_flEndScale = 3.0 }"#;

    fn matches(operators: &str, place: impl Fn(i64, &mut ControlPoints)) {
        let rest = format!("m_Operators = [ {GROWS}, {operators} ]");
        let tree = Written::burst(7, &rest).beside_work();
        let ends = |at| match at {
            700_000 => vec![(EffectId::new(1).unwrap(), Action::EndCap)],
            _ => vec![],
        };
        let mut points = placed(&[(1, Vec3::X * 0.3)]);
        points.set_visibility(Arc::new(Fog));
        tree.match_devices(&points, &INSTANTS, ends, place);
    }

    #[test]
    fn what_is_mapped_once_matches_on_both_devices() {
        let given = format!(
            r#"{{ _class = "C_OP_SetFloat" m_nOutputField = 18 m_InputValue = {NUMBER} }}"#
        );
        for keys in [
            "m_flRemapTime = 0.3 m_nFieldInput = 18 m_nFieldOutput = 7",
            "m_flRemapTime = 0.05 m_bProportional = true m_nFieldInput = 18 m_nFieldOutput = 4",
            "m_flRemapTime = 0.3 m_nFieldInput = 3 m_nFieldOutput = 3 m_flOutputMax = 9.0",
        ] {
            let once = format!(r#"{{ _class = "C_OP_RemapScalarOnceTimed" {keys} }}"#);
            matches(&format!("{given}, {once}"), |_, _| {});
        }
    }

    #[test]
    fn what_is_seen_of_a_point_matches_on_both_devices() {
        for field in [3, 7, 16] {
            let seen = format!(
                r#"{{
                    _class = "C_OP_RemapCPVisibilityToScalar" m_nControlPoint = 1
                    m_nFieldOutput = {field}
                    m_nSetMethod = "PARTICLE_SET_SCALE_INITIAL_VALUE"
                }}"#
            );
            matches(&seen, |at, points| {
                points.set_transform(
                    gemdota_particles::CpIndex::new(1).unwrap(),
                    Vec3::X * (at as f32 * 1e-6),
                    gemdota_particles::Quat::IDENTITY,
                );
            });
        }
    }

    #[test]
    fn bounds_match_on_both_devices_even_if_they_are_no_numbers() {
        for (low, high) in NO_BOUNDS.into_iter().chain([(0.2, 0.6), (3., 2.)]) {
            matches(&format!("{{ {} }}", bounded()), |at, points| {
                if at >= 340_000 {
                    points.clone_from(&placed(&[(1, Vec3::new(low, high, 0.))]));
                }
            });
        }
    }

    #[test]
    fn inputs_of_time_and_chance_match_on_both_devices() {
        let inputs = [
            r#"{ m_nType = "PF_TYPE_CONTROL_POINT_CHANGE_AGE" m_nMapType = "PF_MAP_TYPE_DIRECT"
                 m_nControlPoint = 1 }"#,
            r#"{ m_nType = "PF_TYPE_CONTROL_POINT_IS_SET" m_nMapType = "PF_MAP_TYPE_DIRECT"
                 m_nControlPoint = 1 }"#,
            r#"{ m_nType = "PF_TYPE_RANDOM_UNIFORM" m_flRandomMin = 1.0 m_flRandomMax = 100.0
                 m_nRandomMode = "PF_RANDOM_MODE_VARYING" }"#,
        ];
        for input in inputs {
            let set = format!(
                r#"{{ _class = "C_OP_SetFloat" m_nOutputField = 4 m_InputValue = {input} }}"#
            );
            let clamp = format!(
                r#"{{ _class = "C_OP_ClampScalar" m_nFieldOutput = 3 m_flOutputMax = {input} }}"#
            );
            matches(&format!("{set}, {clamp}"), |at, points| {
                if at == 340_000 {
                    points.clone_from(&placed(&[(1, Vec3::Y)]));
                }
            });
        }
    }
}
