//! What a system does because of what happens to the particles above it, or to its children.
use crate::written::{Written, advance, below, placed, pool_below};
use gemdota_particles::{
    ControlPoints, Phase, Vec3,
    geometry::{Terrain, Trace},
};
use std::sync::Arc;

/// Two particles that live a second, with their numbers for their radii.
const PAIR: &str = r#"
    m_flConstantLifespan = 1.0
    m_Emitters = [ { _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 2 } ]
    m_Initializers = [ {
        _class = "C_INIT_InitFloat" m_nOutputField = 3
        m_InputValue = { m_nType = "PF_TYPE_PARTICLE_NUMBER" m_nMapType = "PF_MAP_TYPE_DIRECT" }
    } ]
"#;
const DECAY: &str = r#"m_Operators = [ { _class = "C_OP_Decay" } ]"#;
const TAKES_RADIUS: &str =
    r#"m_Initializers = [ { _class = "C_INIT_InitFromParentKilled" m_nAttributeToCopy = 3 } ]"#;

fn numbered(rest: &str) -> String {
    format!("{{ {PAIR} {rest} }}")
}

fn emitter(keys: &str) -> String {
    format!("{{ m_Emitters = [ {{ {keys} }} ] {TAKES_RADIUS} }}")
}

#[test]
fn a_steady_emitter_gives_one_particle_for_each_that_dies_above_it() {
    let child = emitter(
        r#"_class = "C_OP_ContinuousEmitter" m_bInitFromKilledParentParticles = true
           m_flEmitRate = 500.0"#,
    );
    let points = ControlPoints::default();
    let mut sim = Written::pair(&numbered(DECAY), &child).start(&points);
    advance(&mut sim, 900, &points);
    assert_eq!(pool_below(&sim).len(), 0);
    advance(&mut sim, 1_100, &points);
    assert_eq!(pool_below(&sim).radius(), &[0., 1.]);
    advance(&mut sim, 1_200, &points);
    assert_eq!(pool_below(&sim).len(), 2);
}

#[test]
fn a_steady_emitter_without_a_rate_gives_nothing_for_what_dies() {
    let child = emitter(
        r#"_class = "C_OP_ContinuousEmitter" m_bInitFromKilledParentParticles = true
           m_flEmitRate = 0.0"#,
    );
    let points = ControlPoints::default();
    let mut sim = Written::pair(&numbered(DECAY), &child).start(&points);
    advance(&mut sim, 1_100, &points);
    assert_eq!(pool_below(&sim).len(), 0);
}

/// Its particles begin at the end of the emitter, so one that dies later leaves older ones.
#[test]
fn what_dies_after_the_emitter_has_ended_leaves_a_particle_as_old_as_the_end() {
    let child = emitter(
        r#"_class = "C_OP_ContinuousEmitter" m_bInitFromKilledParentParticles = true
           m_flEmissionDuration = 0.25"#,
    );
    let points = ControlPoints::default();
    let mut sim = Written::pair(&numbered(DECAY), &child).start(&points);
    advance(&mut sim, 1_000, &points);
    assert_eq!(pool_below(&sim).age(), &[0.75; 2]);
    advance(&mut sim, 1_500, &points);
    assert_eq!(pool_below(&sim).age(), &[1.25; 2]);
}

/// The kind that an initializer names is not looked at: it copies from what its emitter was told of.
#[test]
fn a_burst_for_each_birth_above_takes_after_them_in_turn() {
    let child = emitter(
        r#"_class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 3
           m_flInitFromKilledParentParticles = 1.0
           m_nEventType = "PARTICLE_EVENT_TYPE_MASK_SPAWNED""#,
    );
    let points = ControlPoints::default();
    let mut sim = Written::pair(&numbered(DECAY), &child).start(&points);
    assert_eq!(pool_below(&sim).radius(), &[0., 1., 0., 1., 0., 1.]);
    advance(&mut sim, 1_100, &points);
    assert_eq!(pool_below(&sim).len(), 6);
}

#[test]
fn a_share_of_the_burst_is_cut_to_a_whole_number_for_all_events_together() {
    let child = emitter(
        r#"_class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 3
           m_flInitFromKilledParentParticles = 0.6"#,
    );
    let points = ControlPoints::default();
    let mut sim = Written::pair(&numbered(DECAY), &child).start(&points);
    advance(&mut sim, 1_000, &points);
    assert_eq!(pool_below(&sim).len(), 3);
}

#[test]
fn what_nothing_happened_for_keeps_the_value_it_has() {
    let child = emitter(r#"_class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1"#);
    let points = ControlPoints::default();
    let sim = Written::pair(&numbered(DECAY), &child).start(&points);
    assert_eq!(pool_below(&sim).radius(), &[5.]);
}

#[derive(Debug)]
struct Floor;

impl Terrain for Floor {
    fn trace(&self, start: Vec3, end: Vec3) -> Trace {
        if start.z < 0. || end.z > 0. {
            return Trace::Miss;
        }
        Trace::Hit {
            position: start.lerp(end, start.z / (start.z - end.z)),
            normal: Vec3::Z,
        }
    }
}

/// One particle that falls ten units a second onto the floor below, from where it bounces.
fn falling(constraint: &str) -> String {
    format!(
        r#"{{
        m_Emitters = [ {{ _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1 }} ]
        m_Initializers = [ {{
            _class = "C_INIT_VelocityRandom"
            m_LocalCoordinateSystemSpeedMin = [ 0.0, 0.0, -10.0 ]
            m_LocalCoordinateSystemSpeedMax = [ 0.0, 0.0, -10.0 ]
        }} ]
        m_Operators = [ {{ _class = "C_OP_BasicMovement" }}, {{ _class = "C_OP_Decay" }} ]
        m_Constraints = [ {{ _class = "C_OP_WorldTraceConstraint" {constraint} }} ]
    }}"#
    )
}

#[test]
fn a_child_tells_the_first_collision_from_the_next_and_from_a_death_by_one() {
    let told = |constraint: &str, event: &str| {
        let child = emitter(&format!(
            r#"_class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1
               m_flInitFromKilledParentParticles = 1.0
               m_nEventType = "PARTICLE_EVENT_TYPE_MASK_{event}""#
        ));
        let mut points = placed(&[(0, Vec3::Z)]);
        points.set_terrain(Arc::new(Floor));
        let mut sim = Written::pair(&falling(constraint), &child).start(&points);
        (1..=6).for_each(|step| advance(&mut sim, step * 100, &points));
        pool_below(&sim).len()
    };
    // What does not bounce falls onto the floor again in every step.
    assert_eq!(told("m_flBounceAmount = 1.0", "FIRST_COLLISION"), 1);
    assert_eq!(told("m_flBounceAmount = 1.0", "KILLED_ON_COLLISION"), 0);
    assert_eq!(told("m_bKillonContact = true", "KILLED_ON_COLLISION"), 1);
    assert_eq!(told("m_bKillonContact = true", "COLLISION"), 1);
}

/// A particle whose radius goes from 0 to 1 and back within each second.
fn signalling(signals: &str) -> String {
    format!(
        r#"{{
        m_Emitters = [ {{ _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1 }} ]
        m_Operators = [
            {{
                _class = "C_OP_SetFloat" m_nOutputField = 3
                m_InputValue = {{
                    m_nType = "PF_TYPE_CONTROL_POINT_COMPONENT" m_nMapType = "PF_MAP_TYPE_DIRECT"
                    m_nControlPoint = 1 m_nVectorComponent = 0
                }}
            }},
            {signals}
        ]
    }}"#
    )
}

fn signal(keys: &str) -> String {
    format!(
        r#"{{
        _class = "C_OP_SetUserEvent"
        m_flInput = {{
            m_nType = "PF_TYPE_PARTICLE_FLOAT" m_nMapType = "PF_MAP_TYPE_DIRECT"
            m_nScalarAttribute = 3
        }}
        {keys}
    }}"#
    )
}

/// How many the child has after each step, in which the parent's radius is this.
fn heard(signals: &str, event: &str, radii: &[f32]) -> Vec<usize> {
    let child = emitter(&format!(
        r#"_class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1
           m_flInitFromKilledParentParticles = 1.0
           m_nEventType = "PARTICLE_EVENT_TYPE_MASK_{event}""#
    ));
    let mut points = placed(&[(1, Vec3::ZERO)]);
    let mut sim = Written::pair(&signalling(signals), &child).start(&points);
    let steps = radii.iter().enumerate();
    let after = steps.map(|(step, radius)| {
        points.clone_from(&placed(&[(1, Vec3::X * *radius)]));
        advance(&mut sim, step as i64 * 100 + 100, &points);
        pool_below(&sim).len()
    });
    after.collect()
}

#[test]
fn a_particle_tells_of_an_edge_once_until_it_has_passed_the_other() {
    let edges = r#"m_flRisingEdge = 0.8 m_flFallingEdge = 0.2
        m_nFallingEventType = "PARTICLE_EVENT_TYPE_MASK_USER_2""#;
    let radii = [0.5, 0.9, 1., 0.5, 0.9, 0.1, 0.9];
    let signal = signal(edges);
    assert_eq!(heard(&signal, "USER_1", &radii), [0, 1, 1, 1, 1, 1, 2]);
    assert_eq!(heard(&signal, "USER_2", &radii), [0, 0, 0, 0, 0, 1, 1]);
}

/// The game keeps what is past its edge in a mark that only the first function finds again.
#[test]
fn a_second_signal_tells_of_its_edge_in_every_step() {
    let quiet = signal(r#"m_flRisingEdge = 5.0"#);
    let loud =
        signal(r#"m_flRisingEdge = 0.8 m_nRisingEventType = "PARTICLE_EVENT_TYPE_MASK_USER_3""#);
    let signals = format!("{quiet}, {loud}");
    assert_eq!(
        heard(&signals, "USER_3", &[0.5, 0.9, 1., 0.5]),
        [0, 1, 2, 2]
    );
}

/// A particle may tell of its own death ahead of it, and lives on.
#[test]
fn a_signal_may_stand_for_a_death() {
    let signal =
        signal(r#"m_flRisingEdge = 0.8 m_nRisingEventType = "PARTICLE_EVENT_TYPE_MASK_KILLED""#);
    assert_eq!(heard(&signal, "KILLED", &[0.5, 0.9, 1.]), [0, 1, 1]);
}

/// Many that all tell of their deaths twice on the very step that they die.
#[test]
fn a_death_that_is_told_ahead_as_well_is_heard_once() {
    const MANY: usize = 8;
    let loud =
        signal(r#"m_flRisingEdge = 1.0 m_nRisingEventType = "PARTICLE_EVENT_TYPE_MASK_KILLED""#);
    let parent = format!(
        r#"{{
        m_nMaxParticles = {MANY}
        m_flConstantLifespan = 0.3
        m_Emitters = [ {{ _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = {MANY} }} ]
        m_Operators = [
            {{
                _class = "C_OP_SetFloat" m_nOutputField = 3
                m_InputValue = {{
                    m_nType = "PF_TYPE_PARTICLE_AGE_NORMALIZED" m_nMapType = "PF_MAP_TYPE_DIRECT"
                }}
            }},
            {loud}, {loud}, {{ _class = "C_OP_Decay" }}
        ]
    }}"#
    );
    let child = emitter(
        r#"_class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1
           m_flInitFromKilledParentParticles = 1.0
           m_nEventType = "PARTICLE_EVENT_TYPE_MASK_KILLED""#,
    );
    let points = ControlPoints::default();
    let mut sim = Written::pair(&parent, &child).start(&points);
    let room = sim.root().particles().storage_bytes();
    advance(&mut sim, 200, &points);
    assert_eq!(pool_below(&sim).len(), 0);
    advance(&mut sim, 400, &points);
    assert_eq!(sim.root().particles().len(), 0);
    assert_eq!(pool_below(&sim).len(), MANY);
    assert_eq!(sim.root().particles().storage_bytes(), room);
}

/// A child of group 1 with a particle that lives a tenth of a second.
const SPARK: &str = r#"{
    m_nGroupID = 1
    m_flConstantLifespan = 0.1
    m_Emitters = [ { _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1 } ]
    m_Operators = [
        { _class = "C_OP_InterpolateRadius" m_flEndScale = 3.0 },
        { _class = "C_OP_Decay" }
    ]
}"#;

fn triggered(keys: &str) -> Written {
    let root = format!(
        r#"{{
        m_Emitters = [ {{ _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1 }} ]
        m_PreEmissionOperators = [ {{ _class = "C_OP_RepeatedTriggerChildGroup" {keys} }} ]
        m_Children = [ {{ m_ChildRef = "a" }}, {{ m_ChildRef = "b" }}, {{ m_ChildRef = "c" }} ]
    }}"#
    );
    let children = ["a", "b", "c"].map(|name| (name, SPARK.to_owned()));
    Written([("root", root)].into_iter().chain(children).collect())
}

/// How many sparks there were at the start and after each tenth of a second.
fn sparks(tree: &Written, steps: i64) -> Vec<u64> {
    let points = ControlPoints::default();
    let mut sim = tree.start(&points);
    let all = |sim: &gemdota_particles::CpuParticleSim| {
        (0..3).map(|index| below(sim, index).counts().emitted).sum()
    };
    let first = all(&sim);
    let rest = (1..=steps).map(|step| {
        advance(&mut sim, step * 100, &points);
        all(&sim)
    });
    [first].into_iter().chain(rest).collect()
}

#[test]
fn a_trigger_starts_one_child_after_another_and_again_once_they_are_over() {
    let every_step = triggered("");
    assert_eq!(sparks(&every_step, 6), [1, 2, 3, 4, 5, 6, 7]);
    let slow = triggered("m_flClusterRefireTime = 0.2");
    assert_eq!(sparks(&slow, 6), [1, 1, 2, 2, 3, 3, 4]);
}

/// Two follow the first of a cluster, and then it cools down.
#[test]
fn a_trigger_rests_between_its_clusters() {
    let clusters = triggered("m_flClusterSize = 2.0 m_flClusterCooldown = 0.3");
    assert_eq!(sparks(&clusters, 7), [1, 2, 3, 3, 3, 4, 5, 6]);
}

fn ending(keys: &str) -> Written {
    let root = format!(
        r#"{{
        m_flConstantLifespan = 0.45
        m_Emitters = [ {{
            _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1 m_flStartTime = 0.2
        }} ]
        m_Operators = [ {{ _class = "C_OP_InterpolateRadius" m_flEndScale = 3.0 }} ]
        m_PreEmissionOperators = [ {{ _class = "C_OP_PlayEndCapWhenFinished" {keys} }} ]
    }}"#
    );
    let child = r#"{
        m_flConstantLifespan = 0.95
        m_Emitters = [ { _class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 1 } ]
    }"#;
    Written::pair(&root, child)
}

#[test]
fn an_end_cap_begins_by_itself_once_all_that_was_emitted_has_lived() {
    let ends_at = |keys: &str| {
        let points = ControlPoints::default();
        let mut sim = ending(keys).start(&points);
        let mut steps = (1..=20).map(|step| step * 100);
        steps.find(|at| {
            advance(&mut sim, *at, &points);
            sim.root().phase() == Phase::EndCap
        })
    };
    assert_eq!(
        ends_at("m_bFireOnEmissionEnd = true m_bIncludeChildren = false"),
        Some(300)
    );
    assert_eq!(ends_at("m_bIncludeChildren = false"), Some(700));
    assert_eq!(ends_at(""), Some(1_000));
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
mod device {
    use super::*;

    /// A child that flies, shrinks and fades, which the device takes on.
    fn debris(emitter: &str) -> String {
        format!(
            r#"{{
            m_flConstantLifespan = 0.7
            m_Emitters = [ {{ {emitter} }} ]
            m_Initializers = [
                {{ _class = "C_INIT_InitFromParentKilled" m_nAttributeToCopy = 0 }},
                {{ _class = "C_INIT_InitFromParentKilled" m_nAttributeToCopy = 3 }},
                {{
                    _class = "C_INIT_VelocityRandom" m_fSpeedMin = 20.0 m_fSpeedMax = 90.0
                }}
            ]
            m_Operators = [
                {{ _class = "C_OP_BasicMovement" m_Gravity = [ 0.0, 0.0, -300.0 ] m_fDrag = 0.05 }},
                {{ _class = "C_OP_InterpolateRadius" m_flStartScale = 1.0 m_flEndScale = 0.0 }},
                {{ _class = "C_OP_FadeOutSimple" }},
                {{ _class = "C_OP_Decay" }}
            ]
        }}"#
        )
    }

    const INSTANTS: [i64; 8] = [40, 310, 700, 1_010, 1_050, 1_333, 1_500, 1_900];

    #[test]
    fn births_at_what_happens_above_match_on_both_devices() {
        for emitter in [
            r#"_class = "C_OP_ContinuousEmitter" m_bInitFromKilledParentParticles = true"#,
            r#"_class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 5
               m_flInitFromKilledParentParticles = 1.0"#,
            r#"_class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 5
               m_flInitFromKilledParentParticles = 1.0
               m_nEventType = "PARTICLE_EVENT_TYPE_MASK_SPAWNED""#,
        ] {
            let tree = Written::pair(&numbered(DECAY), &debris(emitter));
            let points = placed(&[(0, Vec3::new(5., 6., 70.))]);
            tree.match_devices(&points, &INSTANTS, |_| vec![], |_, _| {});
        }
    }

    #[test]
    fn births_at_a_signal_match_on_both_devices() {
        let signals = signal(
            r#"m_flRisingEdge = 0.8 m_flFallingEdge = 0.2
               m_nFallingEventType = "PARTICLE_EVENT_TYPE_MASK_USER_1""#,
        );
        let emitter = r#"_class = "C_OP_InstantaneousEmitter" m_nParticlesToEmit = 4
            m_flInitFromKilledParentParticles = 1.0
            m_nEventType = "PARTICLE_EVENT_TYPE_MASK_USER_1""#;
        let tree = Written::pair(&signalling(&signals), &debris(emitter));
        tree.match_devices(
            &placed(&[(1, Vec3::ZERO)]),
            &INSTANTS,
            |_| vec![],
            |at, points| {
                let radius = if at % 700_000 < 400_000 { 1. } else { 0. };
                points.clone_from(&placed(&[(1, Vec3::X * radius)]));
            },
        );
    }

    #[test]
    fn a_signal_that_nobody_waits_for_matches_on_both_devices() {
        let signals = signal("m_flRisingEdge = 0.8 m_flFallingEdge = 0.2");
        let tree = Written(vec![("root", signalling(&signals))]);
        tree.match_devices(
            &placed(&[(1, Vec3::ZERO)]),
            &INSTANTS,
            |_| vec![],
            |at, points| {
                let radius = if at % 700_000 < 400_000 { 1. } else { 0. };
                points.clone_from(&placed(&[(1, Vec3::X * radius)]));
            },
        );
    }

    #[test]
    fn a_repeated_trigger_and_an_end_of_its_own_match_on_both_devices() {
        let trees = [
            triggered("m_flClusterSize = 2.0 m_flClusterCooldown = 0.3"),
            ending(""),
        ];
        for tree in trees {
            let points = ControlPoints::default();
            tree.match_devices(&points, &INSTANTS, |_| vec![], |_, _| {});
        }
    }
}
