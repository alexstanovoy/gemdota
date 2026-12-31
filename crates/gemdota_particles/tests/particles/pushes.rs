//! What moves particles and what keeps them where they belong.
use crate::written::{Written, advance, close, placed};
use gemdota_particles::{
    ControlPoints, CpuParticleSim, Vec3,
    geometry::{Terrain, Trace},
};
use std::sync::Arc;

const NUMBER: &str = r#"{ m_nType = "PF_TYPE_PARTICLE_NUMBER" m_nMapType = "PF_MAP_TYPE_DIRECT" }"#;

/// So many particles ten apart along x that move on, in one pass of what keeps them.
fn moving(count: usize, gravity: f32, rest: &str) -> Written {
    let system = format!(
        r#"
        m_Initializers = [ {{
            _class = "C_INIT_InitVec" m_nOutputField = 0
            m_InputValue = {{
                m_nType = "PVEC_TYPE_FLOAT_COMPONENTS"
                m_FloatComponentX = {{
                    m_nType = "PF_TYPE_PARTICLE_NUMBER" m_nMapType = "PF_MAP_TYPE_MULT"
                    m_flMultFactor = 10.0
                }}
                m_FloatComponentY = 0.0
                m_FloatComponentZ = 0.0
            }}
        }} ]
        m_Operators = [ {{
            _class = "C_OP_BasicMovement" m_nMaxConstraintPasses = 1
            m_Gravity = [ 0.0, 0.0, {gravity:?} ]
        }} ]
        {rest}"#
    );
    Written::burst(count, &system)
}

fn kept(count: usize, constraint: &str) -> Written {
    let rest = format!("m_Constraints = [ {{ {constraint} }} ]");
    moving(count, 0., &rest)
}

fn after(tree: &Written, milliseconds: &[i64], points: &ControlPoints) -> CpuParticleSim {
    let mut sim = tree.start(points);
    for at in milliseconds {
        advance(&mut sim, *at, points);
    }
    sim
}

const SPRING: &str = r#"_class = "C_OP_RopeSpringConstraint""#;

/// The links are ten long, of which the game makes a third of twenty: three particles share two.
/// Fifteen times a step of a twentieth of a second makes good three quarters of what is too much.
#[test]
fn a_rope_draws_its_links_together_one_after_another() {
    let points = ControlPoints::default();
    let sim = after(&kept(3, SPRING), &[50], &points);
    let most = 20. / 3. * 1.1;
    let first = (10. - most) * 0.375;
    let second = (10. + first - most) * 0.375;
    let places = [first, 10. - first + second, 20. - second].map(|x| Vec3::X * x);
    for (found, wanted) in sim.root().particles().pos().iter().zip(places) {
        close(*found, wanted);
    }
}

#[test]
fn a_rope_is_left_alone_in_a_long_step() {
    let sim = after(&kept(2, SPRING), &[200], &ControlPoints::default());
    assert_eq!(sim.root().particles().pos(), [Vec3::ZERO, Vec3::X * 10.]);
}

/// A rope whose links are to be longer than they are pushes them apart.
#[test]
fn a_rope_knows_the_length_of_its_links_that_it_is_given() {
    let keys = "m_flInitialRestingLength = 20.0 m_flMinDistance = 1.0 m_flMaxDistance = 1.0";
    let tree = kept(2, &format!("{SPRING} {keys} m_flAdjustmentScale = 20.0"));
    let sim = after(&tree, &[50], &ControlPoints::default());
    let [first, second] = sim.root().particles().pos() else {
        panic!("two particles");
    };
    close(*first, Vec3::X * -5.);
    close(*second, Vec3::X * 15.);
}

#[test]
fn a_box_keeps_particles_in_it_wherever_its_point_goes() {
    let walls = kept(
        3,
        r#"_class = "C_OP_BoxConstraint" m_nCP = 1
           m_vecMin = [ -4.0, -4.0, 2.0 ] m_vecMax = [ 5.0, 4.0, 2.0 ]"#,
    );
    let points = placed(&[(1, Vec3::X * 10.)]);
    let sim = after(&walls, &[50], &points);
    let places = [6., 10., 15.].map(|x| Vec3::new(x, 0., 2.));
    assert_eq!(sim.root().particles().pos(), places);
}

const PATH: &str = r#"_class = "C_OP_ConstrainDistanceToPath" m_flTravelTime = 1.0
    m_PathParameters = { m_nStartControlPointNumber = 1 m_nEndControlPointNumber = 2 }"#;

/// A path of a hundred along y.
fn along() -> ControlPoints {
    placed(&[(1, Vec3::ZERO), (2, Vec3::Y * 100.)])
}

fn led(keys: &str, given: &str, milliseconds: i64) -> Vec3 {
    let set = |field: u8, value: &str| {
        format!(
            r#"{{ _class = "C_INIT_InitFloat" m_nOutputField = {field} m_InputValue = {value} }}"#
        )
    };
    let rest = format!(
        r#"m_Initializers = [ {}, {} ]
        m_Operators = [ {{ _class = "C_OP_BasicMovement" }} ]
        m_Constraints = [ {{ {PATH} {keys} }} ]"#,
        set(18, given),
        set(1, "4.0")
    );
    let tree = Written::burst(1, &rest);
    let sim = after(&tree, &[milliseconds], &along());
    sim.root().particles().pos()[0]
}

#[test]
fn a_path_leads_a_particle_by_its_age_by_its_life_or_by_an_attribute() {
    close(led("m_flMaxDistance0 = 0.0", "0.25", 500), Vec3::Y * 50.);
    let by_life = "m_flMaxDistance0 = 0.0 m_nFieldScale = 1";
    close(led(by_life, "0.25", 500), Vec3::Y * 12.5);
    let by_hand = "m_flMaxDistance0 = 0.0 m_nManualTField = 18";
    close(led(by_hand, "0.25", 500), Vec3::Y * 25.);
    close(led(by_hand, "7.0", 500), Vec3::Y * 100.);
}

/// A particle in the middle of the world may lag by a quarter of 10, half of 30 and a quarter of 10.
#[test]
fn how_far_a_particle_may_be_from_its_path_bends_from_one_end_to_the_other() {
    let bent = "m_flMaxDistance0 = 10.0 m_flMaxDistanceMid = 30.0 m_flMaxDistance1 = 10.0";
    let keys = format!("{bent} m_nManualTField = 18");
    close(led(&keys, "0.5", 100), Vec3::Y * 30.);
    // The middle is as the start where nothing is said, and the end as the middle.
    let even = "m_flMaxDistance0 = 10.0 m_nManualTField = 18";
    close(led(even, "1.0", 100), Vec3::Y * 90.);
}

/// Solid below z = -10.
#[derive(Debug)]
struct Floor;

impl Terrain for Floor {
    fn trace(&self, start: Vec3, end: Vec3) -> Trace {
        if start.z < -10. || end.z >= -10. {
            return Trace::Miss;
        }
        let share = (start.z + 10.) / (start.z - end.z);
        Trace::Hit {
            position: start.lerp(end, share),
            normal: Vec3::Z,
        }
    }
}

/// One that falls 400 a second, a hundredth of a second at a time, on the floor.
fn falling(keys: &str) -> Written {
    Written::burst(
        1,
        &format!(
            r#"
        m_Initializers = [ {{
            _class = "C_INIT_VelocityRandom"
            m_LocalCoordinateSystemSpeedMin = [ 30.0, 0.0, -400.0 ]
            m_LocalCoordinateSystemSpeedMax = [ 30.0, 0.0, -400.0 ]
        }} ]
        m_Operators = [ {{ _class = "C_OP_BasicMovement" m_nMaxConstraintPasses = 1 }} ]
        m_Constraints = [ {{ _class = "C_OP_WorldTraceConstraint" m_flRadiusScale = 0.0 {keys} }} ]
        "#
        ),
    )
}

fn floored() -> ControlPoints {
    let mut points = placed(&[]);
    points.set_terrain(Arc::new(Floor));
    points
}

const FALL: [i64; 4] = [10, 20, 30, 40];

#[test]
fn a_bounce_keeps_the_pace_of_a_particle_only_if_it_is_to_decay() {
    let velocity = |keys: &str| {
        let sim = after(
            &falling(&format!("m_flBounceAmount = 0.5 {keys}")),
            &FALL,
            &floored(),
        );
        sim.root().particles().vel()[0]
    };
    // It hits the floor in the third step, and goes on up at half of its pace.
    close(velocity("m_bDecayBounce = true"), Vec3::new(15., 0., 200.));
    // Half a unit in a hundredth of a second, however fast it came.
    let way = Vec3::new(30., 0., 400.).normalize() * 50.;
    close(velocity(""), way);
    let sliding = "m_bDecayBounce = true m_flSlideAmount = 1.0";
    close(velocity(sliding), Vec3::new(45., 0., 200.));
}

#[test]
fn a_bounce_goes_astray_at_the_same_pace_and_the_same_way_every_time() {
    let keys = "m_flBounceAmount = 1.0 m_bDecayBounce = true m_flRandomDirScale = 0.5";
    let velocity = || {
        let sim = after(&falling(keys), &FALL, &floored());
        sim.root().particles().vel()[0]
    };
    let plain = Vec3::new(30., 0., 400.);
    let found = velocity();
    assert!((found.length() - plain.length()).abs() < 0.1, "{found}");
    assert!(found.normalize().dot(plain.normalize()) < 0.999, "{found}");
    assert_eq!(found, velocity());
}

/// It stays where it came down, as long as it lives.
#[test]
fn a_particle_sticks_where_it_comes_off_too_slowly() {
    let place = |stop: f32| {
        let keys = format!(
            "m_flBounceAmount = 0.5 m_bDecayBounce = true m_nStickOnCollisionField = 30
             m_flStopSpeed = {stop:?}"
        );
        let sim = after(&falling(&keys), &[10, 20, 30, 40, 50, 60], &floored());
        sim.root().particles().pos()[0]
    };
    for stop in [-1., 300.] {
        close(place(stop), Vec3::new(0.75, 0., -10.));
    }
    assert!(place(100.).z > -5.);
}

/// The force of each particle is its number of tens, along the way its point faces.
#[test]
fn each_particle_is_pushed_as_hard_as_it_is_told() {
    let pushed = |keys: &str| {
        let force = format!(
            r#"m_ForceGenerators = [ {{
                _class = "C_OP_PerParticleForce" m_flForceScale = {NUMBER}
                m_vForce = [ 10.0, 0.0, 0.0 ] {keys}
            }} ]"#
        );
        let mut points = placed(&[]);
        let quarter = gemdota_particles::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let first = gemdota_particles::CpIndex::new(1).unwrap();
        points.set_transform(first, Vec3::Z * 9., quarter);
        let sim = after(&moving(3, 0., &force), &[100], &points);
        sim.root().particles().vel().to_vec()
    };
    for (keys, way) in [("", Vec3::X), ("m_nCP = 1", Vec3::Y)] {
        for (number, found) in pushed(keys).into_iter().enumerate() {
            close(found, way * number as f32);
        }
    }
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
mod device {
    use super::*;

    const INSTANTS: [i64; 9] = [0, 50, 100, 150, 200, 340, 700, 1_000, 1_300];

    fn matches(tree: &Written, points: &ControlPoints) {
        tree.match_devices(points, &INSTANTS, |_| vec![], |_, _| {});
    }

    #[test]
    fn ropes_and_boxes_match_on_both_devices() {
        for constraint in [
            SPRING,
            r#"_class = "C_OP_BoxConstraint" m_vecMin = [ -4.0, -4.0, -9.0 ]
               m_vecMax = [ 25.0, 4.0, 2.0 ]"#,
        ] {
            let rest = format!("m_Constraints = [ {{ {constraint} }} ]");
            matches(&moving(6, -200., &rest).beside_work(), &placed(&[]));
        }
    }

    #[test]
    fn paths_match_on_both_devices() {
        for keys in [
            "m_flMaxDistance0 = 10.0 m_flMaxDistanceMid = 30.0 m_flMaxDistance1 = 5.0",
            "m_flMaxDistance0 = 3.0 m_nFieldScale = 1 m_flMinDistance = 2.0",
        ] {
            let rest = format!("m_Constraints = [ {{ {PATH} {keys} }} ]");
            matches(&moving(6, -90., &rest), &along());
        }
    }

    #[test]
    fn bounces_match_on_both_devices() {
        for keys in [
            "m_flBounceAmount = 0.5 m_flRandomDirScale = 0.5",
            "m_flBounceAmount = 0.5 m_flSlideAmount = 0.6 m_bDecayBounce = true
             m_nStickOnCollisionField = 30 m_flStopSpeed = 60.0",
        ] {
            matches(&falling(keys).beside_work(), &floored());
        }
    }

    #[test]
    fn pushes_of_each_particle_match_on_both_devices() {
        let force = format!(
            r#"m_ForceGenerators = [ {{
                _class = "C_OP_PerParticleForce" m_flForceScale = {NUMBER}
                m_vForce = [ 10.0, 3.0, 0.7 ]
            }} ]"#
        );
        matches(&moving(5, -90., &force), &placed(&[]));
    }
}
