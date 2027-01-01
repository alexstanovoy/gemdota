//! What particles take from one another, by their places among all of their system.
use crate::written::{Written, advance, close, pool_below};
use gemdota_particles::{ControlPoints, CpIndex, CpuParticleSim, Vec3};

/// Ten times the number of a particle is its radius, and how far along x it is.
const ROW: &str = r#"m_Initializers = [
    {
        _class = "C_INIT_InitFloat" m_nOutputField = 3
        m_InputValue = {
            m_nType = "PF_TYPE_PARTICLE_NUMBER" m_nMapType = "PF_MAP_TYPE_MULT"
            m_flMultFactor = 10.0
        }
    },
    {
        _class = "C_INIT_InitVec" m_nOutputField = 0
        m_InputValue = {
            m_nType = "PVEC_TYPE_FLOAT_COMPONENTS"
            m_FloatComponentX = {
                m_nType = "PF_TYPE_PARTICLE_NUMBER" m_nMapType = "PF_MAP_TYPE_MULT"
                m_flMultFactor = 10.0
            }
            m_FloatComponentY = 0.0
            m_FloatComponentZ = 0.0
        }
    }
]"#;

fn row(count: usize, operators: &str) -> Written {
    Written::burst(count, &format!("{ROW} m_Operators = [ {operators} ]"))
}

fn at_first(count: usize, operators: &str) -> CpuParticleSim {
    row(count, operators).start(&ControlPoints::default())
}

fn radii(count: usize, operator: &str) -> Vec<f32> {
    let operators = format!("{{ {operator} }}");
    let sim = at_first(count, &operators);
    sim.root().particles().radius().to_vec()
}

/// Each reads what the ones before it have already taken.
#[test]
fn a_particle_takes_over_the_attribute_of_the_one_so_many_places_on() {
    const READ: &str = r#"_class = "C_OP_ReadFromNeighboringParticle""#;
    assert_eq!(radii(3, READ), [10., 20., 20.]);
    assert_eq!(radii(3, &format!("{READ} m_nIncrement = -1")), [0.; 3]);
    assert_eq!(
        radii(3, &format!("{READ} m_flInterpolation = 0.5")),
        [5., 15., 20.]
    );
    assert_eq!(
        radii(3, &format!("{READ} m_DistanceCheck = 5.0")),
        [0., 10., 20.]
    );
    let sim = at_first(
        3,
        &format!("{{ {READ} m_nFieldInput = 0 m_nFieldOutput = 21 }}"),
    );
    let ways = [10., 20., 20.].map(|x| Vec3::X * x);
    assert_eq!(sim.root().particles().normal(), ways);
}

#[test]
fn a_particle_points_at_the_next_and_the_last_as_the_one_before_it() {
    let aim = r#"{ _class = "C_OP_PointVectorAtNextParticle" }"#;
    let normals = |count| at_first(count, aim).root().particles().normal().to_vec();
    assert_eq!(normals(3), [Vec3::X; 3]);
    let alone = at_first(1, "");
    assert_eq!(normals(1), alone.root().particles().normal());
}

/// The game does not tell either how strong it is, so they run whole while they rise.
#[test]
fn what_looks_at_another_particle_does_so_whole_at_any_strength() {
    let half_risen = |operator: &str| {
        let rises = format!("{{ {operator} m_flOpEndFadeInTime = 1.0 }}");
        let points = ControlPoints::default();
        let mut sim = row(3, &rises).start(&points);
        advance(&mut sim, 500, &points);
        sim
    };
    let aims = half_risen(r#"_class = "C_OP_PointVectorAtNextParticle""#);
    assert_eq!(aims.root().particles().normal(), [Vec3::X; 3]);
    let reads =
        half_risen(r#"_class = "C_OP_ReadFromNeighboringParticle" m_flInterpolation = 0.5"#);
    assert_eq!(reads.root().particles().radius(), [5., 15., 20.]);
}

/// Each lives a tenth of a second when it is born, and all but the first then for five.
#[test]
fn there_is_room_for_those_that_are_told_late_to_live_longer() {
    let steady = r#"{
        m_flMaximumTimeStep = 0.1
        m_flConstantLifespan = 0.1
        m_nMaxParticles = 500
        m_Emitters = [ { _class = "C_OP_ContinuousEmitter" m_flEmitRate = 50.0 } ]
        m_Operators = [
            {
                _class = "C_OP_RemapParticleCountToScalar" m_nFieldOutput = 1
                m_nInputMax = 1 m_flOutputMin = 5.0 m_flOutputMax = 5.0
            },
            { _class = "C_OP_Decay" }
        ]
    }"#;
    let points = ControlPoints::default();
    let mut sim = Written(vec![("root", steady.to_owned())]).start(&points);
    (1..=20).for_each(|tenth| advance(&mut sim, tenth * 100, &points));
    assert_eq!(sim.root().counts().dropped, 0);
    assert!(sim.root().particles().len() > 90);
}

#[test]
fn whatever_gives_an_attribute_says_so() {
    let operators = [
        r#"_class = "C_OP_LerpToOtherAttribute" m_nFieldInput = 3"#,
        r#"_class = "C_OP_ReadFromNeighboringParticle" m_nFieldInput = 3"#,
        r#"_class = "C_OP_RemapParticleCountToScalar""#,
        r#"_class = "C_OP_RemapScalarOnceTimed" m_nFieldInput = 3"#,
        r#"_class = "C_OP_RemapCPVisibilityToScalar""#,
    ];
    for operator in operators {
        for (field, is_alpha) in [(7, true), (16, true), (4, false)] {
            let given = row(2, &format!("{{ {operator} m_nFieldOutput = {field} }}"));
            assert_eq!(
                given.compile().writes_alpha(),
                is_alpha,
                "{operator} {field}"
            );
        }
    }
}

/// A shift of the colour starts from the one a particle was born with where nothing gives another.
#[test]
fn a_shift_starts_from_the_colour_that_something_of_other_particles_gave() {
    let black =
        r#"{ _class = "C_INIT_InitVec" m_nOutputField = 6 m_InputValue = [ 0.0, 0.0, 0.0 ] }"#;
    for gives in [
        r#"_class = "C_OP_LerpToOtherAttribute" m_nFieldInput = 21"#,
        r#"_class = "C_OP_PointVectorAtNextParticle""#,
        r#"_class = "C_OP_ReadFromNeighboringParticle" m_nFieldInput = 21"#,
    ] {
        let rest = format!(
            r#"m_Initializers = [
                {black},
                {{ _class = "C_INIT_InitVec" m_nOutputField = 21 m_InputValue = [ 1.0, 0.0, 0.0 ] }},
                {{ _class = "C_INIT_CreateWithinSphere" m_fRadiusMax = 9.0 }}
            ]
            m_Operators = [
                {{ {gives} m_nFieldOutput = 6 }},
                {{ _class = "C_OP_ColorAdjustHSL" }}
            ]"#
        );
        let sim = Written::burst(2, &rest).start(&ControlPoints::default());
        let colour = sim.root().particles().color_rgb()[0];
        assert_ne!(colour, Vec3::ZERO, "{gives}");
    }
}

#[test]
fn the_place_of_a_particle_is_mapped_onto_an_attribute() {
    const NUMBER: &str = r#"_class = "C_OP_RemapParticleCountToScalar"
        m_flOutputMin = 1.0 m_flOutputMax = 5.0"#;
    assert_eq!(radii(3, &format!("{NUMBER} m_nInputMax = 2")), [1., 3., 5.]);
    let within = format!("{NUMBER} m_nInputMax = 2 m_bActiveRange = true");
    assert_eq!(radii(3, &within), [1., 3., 20.]);
    // One below none counts from the last.
    assert_eq!(
        radii(3, &format!("{NUMBER} m_nInputMax = -1")),
        [1., 3., 5.]
    );
}

#[test]
fn the_oldest_or_the_newest_go_while_there_are_too_many() {
    const KEEP: &str = r#"_class = "C_OP_DecayMaintainCount" m_nParticlesToMaintain = 2"#;
    let points = ControlPoints::default();
    let left = |keys: &str, milliseconds: i64| {
        let mut sim = row(4, &format!("{{ {KEEP} {keys} }}")).start(&points);
        advance(&mut sim, milliseconds, &points);
        sim.root().particles().radius().to_vec()
    };
    assert_eq!(left("", 100), [20., 30.]);
    assert_eq!(left("m_bKillNewest = true", 100), [0., 10.]);
    assert_eq!(left("m_flScale = 0.5", 100), [30.]);
    assert_eq!(left("m_flDecayDelay = 1.0", 900).len(), 4);
}

#[test]
fn one_that_is_too_many_goes_after_its_delay() {
    let keep = r#"{
        _class = "C_OP_DecayMaintainCount" m_nParticlesToMaintain = 2 m_flDecayDelay = 1.0
    }"#;
    let points = ControlPoints::default();
    let mut sim = row(4, keep).start(&points);
    for tenth in 1..=9 {
        advance(&mut sim, tenth * 100, &points);
        assert_eq!(sim.root().particles().len(), 4);
    }
    advance(&mut sim, 1_100, &points);
    advance(&mut sim, 1_200, &points);
    assert_eq!(sim.root().particles().radius(), [20., 30.]);
}

#[test]
fn one_that_is_too_many_goes_at_once_if_its_delay_is_below_none() {
    let keep = r#"{
        _class = "C_OP_DecayMaintainCount" m_nParticlesToMaintain = 2 m_flDecayDelay = -9.0
    }"#;
    let points = ControlPoints::default();
    let mut sim = row(4, keep).start(&points);
    advance(&mut sim, 100, &points);
    assert_eq!(sim.root().particles().radius(), [20., 30.]);
}

#[test]
fn an_attribute_goes_a_share_of_the_way_to_another() {
    let given = r#"{ _class = "C_OP_SetFloat" m_nOutputField = 18 m_InputValue = 100.0 }"#;
    let blend = r#"{
        _class = "C_OP_LerpToOtherAttribute" m_nFieldInput = 18 m_nFieldOutput = 3
        m_flInterpolation = 0.25
    }"#;
    let sim = at_first(2, &format!("{given}, {blend}"));
    assert_eq!(sim.root().particles().radius(), [25., 32.5]);
}

#[test]
fn a_point_stays_with_the_particle_that_holds_it() {
    let hold = r#"{
        _class = "C_OP_RemapVectortoCP" m_nOutControlPointNumber = 3 m_nParticleNumber = 2
    }"#;
    let third = CpIndex::new(3).unwrap();
    let held = |count| at_first(count, hold).root().control_points()[third].pos;
    assert_eq!(held(3), Vec3::X * 20.);
    assert_eq!(held(2), Vec3::ZERO);
}

/// A child of as many as there are above it, each of which starts with no size.
fn takes(operator: &str) -> CpuParticleSim {
    let child = format!(
        r#"{{
            m_Emitters = [ {{ _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 4 }} ]
            m_Initializers = [
                {{ _class = "C_INIT_InitFloat" m_nOutputField = 3 m_InputValue = 0.0 }}
            ]
            m_Operators = [ {{ {operator} }} ]
        }}"#
    );
    Written::pair(&row(4, "").0[0].1, &child).start(&ControlPoints::default())
}

#[test]
fn a_child_goes_a_share_of_the_way_to_its_parent() {
    let sim = takes(r#"_class = "C_OP_InheritFromParentParticlesV2" m_flInterpolation = 0.5"#);
    assert_eq!(pool_below(&sim).radius(), [0., 5., 10., 15.]);
}

#[test]
fn a_child_that_takes_after_any_parent_draws_another_in_every_step() {
    let points = ControlPoints::default();
    let mut sim =
        takes(r#"_class = "C_OP_InheritFromParentParticles" m_bRandomDistribution = true"#);
    let mut seen = Vec::new();
    for tenth in 1..=8 {
        advance(&mut sim, tenth * 100, &points);
        let radii = pool_below(&sim).radius().to_vec();
        assert!(
            radii
                .iter()
                .all(|radius| [0., 10., 20., 30.].contains(radius))
        );
        seen.push(radii);
    }
    seen.dedup();
    assert!(seen.len() > 5, "{seen:?}");
}

/// The way of a particle about a parent at x = 10 that is 100 large and faces this way.
fn whirled(keys: &str, yaw: f32) -> Vec3 {
    let parent = format!(
        r#"m_Initializers = [
            {{ _class = "C_INIT_InitFloat" m_nOutputField = 3 m_InputValue = 100.0 }},
            {{ _class = "C_INIT_InitVec" m_nOutputField = 0 m_InputValue = [ 10.0, 0.0, 0.0 ] }},
            {{ _class = "C_INIT_InitFloat" m_nOutputField = 12 m_InputValue = {yaw:?} }}
        ]"#
    );
    let child = r#"m_Initializers = [
        { _class = "C_INIT_InitVec" m_nOutputField = 0 m_InputValue = [ 10.0, 50.0, 0.0 ] }
    ]"#;
    let forces = format!(
        r#"m_Operators = [ {{ _class = "C_OP_BasicMovement" }} ]
        m_ForceGenerators = [
            {{ _class = "C_OP_ParentVortices" m_flForceScale = 100.0 {keys} }}
        ]"#
    );
    let [parent, child] = [parent, format!("{child} {forces}")].map(|rest| {
        let system = Written::burst(1, &rest);
        system.0[0].1.clone()
    });
    let points = ControlPoints::default();
    let mut sim = Written::pair(&parent, &child).start(&points);
    advance(&mut sim, 100, &points);
    pool_below(&sim).vel()[0]
}

/// Half of the way to the rim there is three quarters of the push, across the way there.
#[test]
fn a_parent_whirls_what_is_around_it() {
    close(whirled("", 0.), Vec3::X * 7.5);
    close(
        whirled("m_vecTwistAxis = [ 0.0, 0.0, -2.0 ]", 0.),
        Vec3::X * -7.5,
    );
    close(whirled("", 270.), Vec3::X * 7.5);
}

/// The game mirrors where a parent is that faces the other way, and not which way it whirls.
#[test]
fn a_parent_that_faces_away_whirls_about_the_place_across_the_middle_of_the_world() {
    let away = Vec3::new(20., 50., 0.);
    let share = 1. - away.length_squared() / 10_000.;
    let wanted = away.normalize().cross(Vec3::Z) * share * 10.;
    close(whirled("m_bFlipBasedOnYaw = true", 270.), wanted);
    close(whirled("m_bFlipBasedOnYaw = true", 90.), Vec3::X * 7.5);
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
mod device {
    use super::*;

    const INSTANTS: [i64; 7] = [0, 50, 100, 340, 700, 1_000, 1_300];

    fn matches(tree: &Written) {
        let points = ControlPoints::default();
        tree.match_devices(&points, &INSTANTS, |_| vec![], |_, _| {});
    }

    const MOVES: &str = r#"
        { _class = "C_OP_BasicMovement" m_Gravity = [ 3.0, 5.0, -30.0 ] },
        { _class = "C_OP_InterpolateRadius" m_flEndScale = 3.0 }
    "#;

    #[test]
    fn what_a_particle_reads_of_its_neighbors_matches_on_both_devices() {
        for keys in [
            "m_flInterpolation = 0.3",
            "m_nFieldInput = 0 m_nFieldOutput = 0 m_nIncrement = -1 m_flInterpolation = 0.1",
            "m_nFieldInput = 2 m_nFieldOutput = 2 m_flInterpolation = 0.2",
        ] {
            let read = format!(r#"{{ _class = "C_OP_ReadFromNeighboringParticle" {keys} }}"#);
            matches(&row(7, &format!("{MOVES}, {read}")).beside_work());
        }
    }

    #[test]
    fn ways_to_the_next_particle_match_on_both_devices() {
        for keys in ["", "m_flInterpolation = 0.4"] {
            let aim = format!(r#"{{ _class = "C_OP_PointVectorAtNextParticle" {keys} }}"#);
            matches(&row(7, &format!("{MOVES}, {aim}")).beside_work());
        }
    }

    #[test]
    fn ways_to_the_next_particle_match_on_both_devices_while_they_rise_and_fall() {
        let aim = r#"{
            _class = "C_OP_PointVectorAtNextParticle"
            m_flOpEndFadeInTime = 0.6 m_flOpStartFadeOutTime = 0.9 m_flOpEndFadeOutTime = 1.2
        }"#;
        matches(&row(7, &format!("{MOVES}, {aim}")));
    }

    #[test]
    fn numbers_of_places_match_on_both_devices() {
        for keys in [
            "",
            r#"m_bActiveRange = true m_nSetMethod = "PARTICLE_SET_SCALE_INITIAL_VALUE""#,
            r#"m_nFieldOutput = 7"#,
        ] {
            let number = format!(
                r#"{{
                    _class = "C_OP_RemapParticleCountToScalar" m_nInputMax = 5
                    m_flOutputMin = 0.2 m_flOutputMax = 0.9 {keys}
                }}"#
            );
            matches(&row(7, &format!("{MOVES}, {number}")));
        }
    }

    #[test]
    fn a_kept_count_matches_on_both_devices() {
        for keys in ["", "m_bKillNewest = true", "m_flDecayDelay = 0.4"] {
            let keep = format!(
                r#"{{ _class = "C_OP_DecayMaintainCount" m_nParticlesToMaintain = 3 {keys} }}"#
            );
            let steady = format!(
                r#"{{
                    m_Emitters = [ {{ _class = "C_OP_ContinuousEmitter" m_flEmitRate = 9.0 }} ]
                    {ROW} m_Operators = [ {MOVES}, {keep} ]
                }}"#
            );
            matches(&Written(vec![("root", steady)]).beside_work());
        }
    }

    #[test]
    fn blends_of_attributes_match_on_both_devices() {
        for keys in [
            "m_nFieldInput = 3 m_nFieldOutput = 7",
            "m_nFieldInputFrom = 7 m_nFieldInput = 3 m_nFieldOutput = 4",
            "m_nFieldInput = 0 m_nFieldOutput = 2",
            "m_nFieldInputFrom = 21 m_nFieldInput = 0 m_nFieldOutput = 6",
        ] {
            let share = r#"m_flInterpolation = {
                m_nType = "PF_TYPE_PARTICLE_AGE_NORMALIZED" m_nMapType = "PF_MAP_TYPE_MULT"
                m_flMultFactor = 3.7
            }"#;
            let blend = format!(r#"{{ _class = "C_OP_LerpToOtherAttribute" {keys} {share} }}"#);
            matches(&row(7, &format!("{MOVES}, {blend}")));
        }
    }

    #[test]
    fn what_children_take_of_their_parents_matches_on_both_devices() {
        for operator in [
            r#"_class = "C_OP_InheritFromParentParticlesV2" m_flInterpolation = 0.3"#,
            r#"_class = "C_OP_InheritFromParentParticlesV2" m_nFieldOutput = 0
               m_flInterpolation = 0.3 m_flScale = 0.5"#,
            r#"_class = "C_OP_InheritFromParentParticles" m_bRandomDistribution = true"#,
        ] {
            let child = format!("m_Operators = [ {{ {operator} }} ]");
            let child = Written::burst(5, &child).0[0].1.clone();
            matches(&Written::pair(&row(4, MOVES).0[0].1, &child));
        }
    }

    /// The first of the parents face one way and the last the other.
    #[test]
    fn whirls_of_parents_that_are_turned_late_match_on_both_devices() {
        let child = format!(
            r#"{ROW} m_Operators = [ {MOVES} ] m_ForceGenerators = [
                {{ _class = "C_OP_ParentVortices" m_flForceScale = 700.0 m_bFlipBasedOnYaw = true }}
            ]"#
        );
        let child = Written::burst(6, &child).0[0].1.clone();
        for turns in [
            r#"_class = "C_OP_RemapParticleCountToScalar" m_nInputMax = 3 m_flOutputMax = 6.0"#,
            r#"_class = "C_OP_LerpToOtherAttribute" m_nFieldInput = 3"#,
            r#"_class = "C_OP_RemapScalarOnceTimed" m_nFieldInput = 3 m_flRemapTime = 0.2
               m_flInputMax = 30.0 m_flOutputMax = 6.0"#,
        ] {
            let parent = row(4, &format!("{MOVES}, {{ {turns} m_nFieldOutput = 12 }}"));
            matches(&Written::pair(&parent.0[0].1, &child));
        }
    }

    #[test]
    fn whirling_parents_and_a_held_point_match_on_both_devices() {
        let hold = r#"{ _class = "C_OP_RemapVectortoCP" m_nOutControlPointNumber = 3 }"#;
        let child = format!(
            r#"{ROW} m_Operators = [ {MOVES} ] m_ForceGenerators = [
                {{ _class = "C_OP_ParentVortices" m_flForceScale = 700.0 m_bFlipBasedOnYaw = true }}
            ]"#
        );
        let child = Written::burst(6, &child).0[0].1.clone();
        matches(&Written::pair(
            &row(4, &format!("{MOVES}, {hold}")).0[0].1,
            &child,
        ));
    }
}
