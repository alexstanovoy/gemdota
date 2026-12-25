//! Small analytic inputs isolate scheduling from the build 6997 tree scenarios.
use gemdota2_particles::{
    Action, ControlPoint, ControlPoints, CpIndex, CpuParticleSim, EffectId, GameTime, Phase, Quat,
    Start, Vec3, bridge,
};
use heatel::{
    kv3::{Document, Object, Value},
    particle::{self as source, Emitter, EndCap, FloatInput::Literal, Function, System, Timing},
};

struct Fixture(System);

impl bridge::Resources for Fixture {
    fn system(&self, _: &str) -> Result<bridge::Decoded, String> {
        Ok(self.0.clone().into())
    }
    fn resolve(&self, _: bridge::AssetKind, _: &str) -> Option<bridge::AssetId> {
        None
    }
}

fn stage<T>(class: T) -> Function<T> {
    Function {
        class,
        timing: Timing {
            end_cap: EndCap::Always,
            strength: Literal(1.),
            fade_in: [0.; 2],
            fade_out: [0.; 2],
            oscillate: 0.,
            run_once: false,
        },
    }
}

fn fixture() -> Fixture {
    let mut system = System::from_document(&Document {
        format: [0; 16],
        root: Value::Object(Object::new()),
    })
    .unwrap();
    system.max_time_step = 1.;
    system.constants.lifetime = 1.;
    Fixture(system)
}

impl Fixture {
    fn start(&self, points: &ControlPoints) -> CpuParticleSim {
        self.start_varied(points, 0)
    }

    fn start_varied(&self, points: &ControlPoints, variation: u64) -> CpuParticleSim {
        let effect = bridge::compile("analytic.vpcf", self).unwrap();
        assert!(effect.coverage.program_complete(), "{:?}", effect.coverage);
        CpuParticleSim::new(
            effect.definition,
            Start {
                at: GameTime::from_micros(0),
                id: EffectId::new(1).unwrap(),
                variation,
                held: true,
            },
            points,
        )
    }
}

fn burst(count: f32, time: f32) -> Function<Emitter> {
    stage(Emitter::Instantaneous {
        start_time: Literal(time),
        count: Literal(count),
        max_per_frame: -1,
    })
}

fn continuous(rate: f32) -> Function<Emitter> {
    stage(Emitter::Continuous {
        start_time: Literal(0.),
        duration: Literal(0.),
        rate: Literal(rate),
    })
}

#[test]
fn continuous_births_interpolate_without_bridging_a_teleport() {
    let mut f = fixture();
    f.0.emitters.push(continuous(4.));
    let mut points = ControlPoints::default();
    let mut sim = f.start(&points);
    points.set_transform(CpIndex::ORIGIN, Vec3::X * 8., Quat::IDENTITY);
    sim.advance(GameTime::from_micros(500_000), &points)
        .unwrap();
    let p = sim.root().particles();
    assert_eq!(p.pos(), &[Vec3::X * 4., Vec3::X * 8.]);
    assert_eq!(p.age(), &[0.25, 0.]);
    points.set_transform(CpIndex::ORIGIN, Vec3::Y * 128., Quat::IDENTITY);
    points.mark_cut(CpIndex::ORIGIN);
    sim.advance(GameTime::from_micros(1_000_000), &points)
        .unwrap();
    assert_eq!(&sim.root().particles().pos()[2..], &[Vec3::Y * 128.; 2]);
}

fn from_keys(list: &str, class: &str, keys: &[(&'static str, Value)]) -> System {
    let class = ("_class", Value::String(class.into()));
    let function: Object = keys.iter().cloned().chain([class]).collect();
    let root = Object::from([(list, Value::Array(vec![function.into()]))]);
    System::from_document(&Document {
        format: [0; 16],
        root: root.into(),
    })
    .unwrap()
}

/// Two tails of Lina's missile emit by noise, and in build 7029 each of four recorded missiles had
/// these many particles at these ages: one at once, and then always the same.
#[test]
fn a_noise_emitter_emits_what_the_game_does_every_time() {
    let recorded = [(50, 5, 3), (200, 17, 9), (350, 30, 15), (400, 34, 17)];
    for variation in 0..8 {
        let mut tails = [[80., 120.], [40., 60.]].map(|[low, high]| {
            let keys = [
                ("m_flOutputMin", Value::Float(low)),
                ("m_flOutputMax", Value::Float(high)),
            ];
            let mut f = fixture();
            f.0.emitters = from_keys("m_Emitters", "C_OP_NoiseEmitter", &keys).emitters;
            f.start_varied(&ControlPoints::default(), variation)
        });
        for (millis, dense, sparse) in recorded {
            let at = GameTime::from_micros(millis * 1_000);
            let born = tails.each_mut().map(|tail| {
                tail.advance(at, &ControlPoints::default()).unwrap();
                tail.root().particles().len()
            });
            assert_eq!(born, [dense, sparse], "{millis} ms, variation {variation}");
        }
    }
}

/// Flames flicker by the clock: it takes the noise on a step for each of its milliseconds.
#[test]
fn the_noise_of_an_emitter_may_run_on_milliseconds() {
    let born = |scale: f64, by_the_clock: f64| -> Vec<usize> {
        let keys = [
            ("m_flOutputMin", Value::Float(0.)),
            ("m_flOutputMax", Value::Float(100.)),
            ("m_flNoiseScale", Value::Float(scale)),
            ("m_flWorldTimeScale", Value::Float(by_the_clock)),
        ];
        let mut f = fixture();
        f.0.emitters = from_keys("m_Emitters", "C_OP_NoiseEmitter", &keys).emitters;
        let mut sim = f.start(&ControlPoints::default());
        let at = |step: i64| GameTime::from_micros(step * 16_000);
        let count = |step| {
            sim.advance(at(step), &ControlPoints::default()).unwrap();
            sim.root().particles().len()
        };
        (1..=20).map(count).collect()
    };
    assert_eq!(born(0., 1.), born(1_000., 0.));
    assert_ne!(born(0., 1.), born(0., 0.));
}

/// The radii of the beam between two linked heroes breathe by such noise. Nothing seeds it, so in
/// build 7029 they are the same at the same moment of every cast.
#[test]
fn noise_at_birth_is_the_one_of_the_game_every_time() {
    let keys = [
        ("m_flOutputMax", Value::Float(100.)),
        ("m_flNoiseScaleLoc", Value::Float(0.)),
    ];
    for variation in 0..8 {
        let mut f = fixture();
        f.0.initializers = from_keys("m_Initializers", "C_INIT_CreationNoise", &keys).initializers;
        f.0.emitters = [0., 1.5, 3., 10.].map(|time| burst(1., time)).to_vec();
        let points = ControlPoints::default();
        let mut sim = f.start_varied(&points, variation);
        sim.advance(GameTime::from_micros(10_000_000), &points)
            .unwrap();
        let radii = sim.root().particles().radius();
        let expected = [5.92, 23.93, 34.62, 52.44];
        assert_eq!(radii.len(), expected.len());
        for (radius, expected) in radii.iter().zip(expected) {
            assert!((radius - expected).abs() < 0.01, "{radii:?}");
        }
    }
}

/// The same place of the map has the same noise wherever a host begins to count.
#[test]
fn noise_at_birth_goes_by_the_place_on_the_map_of_the_game() {
    let keys = [
        ("m_flOutputMax", Value::Float(100.)),
        ("m_flNoiseScaleLoc", Value::Float(0.01)),
    ];
    let radius_at = |place: [f32; 3], origin: [f32; 3]| {
        let mut f = fixture();
        let within = from_keys("m_Initializers", "C_INIT_CreateWithinSphereTransform", &[]);
        let noise = from_keys("m_Initializers", "C_INIT_CreationNoise", &keys);
        f.0.initializers = [within.initializers, noise.initializers].concat();
        f.0.emitters = vec![burst(1., 0.)];
        let mut points = ControlPoints::default();
        points.set_map_origin(origin.into());
        let place = Vec3::from(place) + Vec3::from(origin);
        points.set_transform(CpIndex::ORIGIN, place, Quat::IDENTITY);
        let sim = f.start(&points);
        sim.root().particles().radius()[0]
    };
    let own = radius_at([-3400., -3500., 128.], [0.; 3]);
    let moved = radius_at([-3400., -3500., 128.], [9216., 9216., 0.]);
    let elsewhere = radius_at([-3368., -3500., 128.], [0.; 3]);
    assert!((own - moved).abs() < 0.1, "{own} and {moved}");
    assert!((own - elsewhere).abs() > 1., "{own} and {elsewhere}");
}

fn vector(components: [f64; 3]) -> Value {
    Value::Array(components.map(Value::Float).to_vec())
}

/// 64 particles at the origin on their first instant, spawned by one `C_INIT_CreateWithinSphere`.
fn spawned_in_sphere(keys: &[(&'static str, Value)]) -> CpuParticleSim {
    let mut f = fixture();
    f.0.initializers = from_keys("m_Initializers", "C_INIT_CreateWithinSphere", keys).initializers;
    f.0.emitters.push(burst(64., 0.));
    f.start(&ControlPoints::default())
}

/// Build 7029 pushes a particle along the direction it drew, not along its offset, so a spawn
/// with no radius still bursts every way.
#[test]
fn spawn_speed_points_every_way_without_a_radius() {
    let sim = spawned_in_sphere(&[
        ("m_fSpeedMin", Value::Float(100.)),
        ("m_fSpeedMax", Value::Float(100.)),
    ]);
    let particles = sim.root().particles();
    assert!(particles.pos().iter().all(|p| *p == Vec3::ZERO));
    let speeds = particles.vel().iter().map(|v| v.length());
    assert!(speeds.into_iter().all(|speed| (speed - 100.).abs() < 0.01));
    let mean = particles.vel().iter().sum::<Vec3>() / particles.len() as f32;
    assert!(mean.length() < 30., "64 pushes average {mean}");
}

/// A bias turns the direction a particle is spawned in and leaves how far out it is alone.
#[test]
fn a_flattened_spawn_sphere_keeps_its_radius() {
    let sim = spawned_in_sphere(&[
        ("m_fRadiusMin", Value::Float(10.)),
        ("m_fRadiusMax", Value::Float(10.)),
        ("m_vecDistanceBias", vector([1., 1., 0.])),
    ]);
    for place in sim.root().particles().pos() {
        assert_eq!(place.z, 0.);
        assert!((place.length() - 10.).abs() < 0.001, "spawned at {place}");
    }
}

/// An even ring that names no number of particles for a turn, as most rings of smoke and dust do,
/// is one turn of all that are born: none of them lie on top of each other.
#[test]
fn an_even_ring_closes_with_all_of_its_particles() {
    // The sides of a square and of a hexagon in a circle.
    for (count, side) in [(4_u8, 10. * std::f32::consts::SQRT_2), (6, 10.)] {
        let mut f = fixture();
        let keys = [
            ("m_bEvenDistribution", Value::Bool(true)),
            ("m_flInitialRadius", Value::Float(10.)),
        ];
        f.0.initializers = from_keys("m_Initializers", "C_INIT_RingWave", &keys).initializers;
        f.0.emitters.push(burst(f32::from(count), 0.));
        let sim = f.start(&ControlPoints::default());
        let places = sim.root().particles().pos();
        assert_eq!(places.len(), usize::from(count));
        for (place, next) in places.iter().zip(places.iter().cycle().skip(1)) {
            let gap = place.distance(*next);
            assert!((gap - side).abs() < 0.001, "{gap} between two of {count}");
        }
    }
}

/// Particles that nothing else kills fade by the second of their alphas when their effect ends, and
/// are to be gone with it.
#[test]
fn a_particle_dies_when_its_two_alphas_together_have_faded() {
    let mut f = fixture();
    let ramp = [
        ("m_nField", Value::Int(16)),
        ("m_Rate", Value::Float(-4.)),
        ("m_flEndTime", Value::Float(9999.)),
    ];
    let ramp = from_keys("m_Operators", "C_OP_RampScalarLinearSimple", &ramp);
    let decay = from_keys("m_Operators", "C_OP_AlphaDecay", &[]);
    f.0.operators = [ramp.operators, decay.operators].concat();
    f.0.emitters.push(burst(3., 0.));
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    let mut left = |millis: i64| {
        sim.advance(GameTime::from_micros(millis * 1000), &points)
            .unwrap();
        sim.root().particles().len()
    };
    assert_eq!([left(200), left(300)], [3, 0]);
}

/// The game looks at the alpha a particle has when the rule comes to it. A fade further down the
/// list is that of the step before, and no particle dies of the moment it only begins to fade in.
#[test]
fn a_particle_dies_once_it_has_faded_out_wherever_the_rule_stands() {
    let of = |class, keys: &[(&'static str, Value)]| {
        from_keys("m_Operators", class, keys).operators.remove(0)
    };
    let decay = of("C_OP_AlphaDecay", &[]);
    let fades = [of("C_OP_FadeInSimple", &[]), of("C_OP_FadeOutSimple", &[])];
    for place in 0..=fades.len() {
        let mut f = fixture();
        f.0.emitters.push(burst(3., 0.));
        f.0.operators = fades.to_vec();
        f.0.operators.insert(place, decay.clone());
        let points = ControlPoints::default();
        let mut sim = f.start(&points);
        let seen = [10, 500, 990, 1050, 1100].map(|millis: i64| {
            sim.advance(GameTime::from_micros(millis * 1000), &points)
                .unwrap();
            sim.root().particles().len()
        });
        let late = if place == fades.len() { 0 } else { 3 };
        assert_eq!(seen, [3, 3, 3, late, 0], "at place {place}");
    }
}

/// What is left of a crater's scorch hangs on it: by the library of build 7029 only the simple ramp
/// rises slowly at both ends.
#[test]
fn the_rate_of_a_ramp_rises_evenly_over_its_window_unless_it_is_a_simple_one() {
    let added = |class, keys: &[(&'static str, Value)]| {
        let mut f = fixture();
        let field = ("m_nField", Value::Int(18));
        let keys: Vec<_> = keys.iter().cloned().chain([field]).collect();
        f.0.operators = from_keys("m_Operators", class, &keys).operators;
        f.0.emitters.push(burst(1., 0.));
        let points = ControlPoints::default();
        let mut sim = f.start(&points);
        for step in 1..=100 {
            sim.advance(GameTime::from_micros(step * 5000), &points)
                .unwrap();
        }
        sim.root().particles().scratch()[0][0]
    };
    let rate = Value::Float(2.);
    let even = [("m_RateMin", rate.clone()), ("m_RateMax", rate.clone())];
    let even = added("C_OP_RampScalarSpline", &even);
    let smooth = added("C_OP_RampScalarSplineSimple", &[("m_Rate", rate)]);
    // Half a second of a window of one: the integrals of 2t and of 2(3t^2 - 2t^3).
    assert!((even - 0.25).abs() < 0.01, "{even}");
    assert!((smooth - 0.1875).abs() < 0.01, "{smooth}");
}

/// A missile's head shrinks to nothing at its end, by a rule whose limit is nothing.
#[test]
fn a_particle_dies_once_it_has_shrunk_to_the_limit() {
    let mut f = fixture();
    let ramp = [
        ("m_Rate", Value::Float(-40.)),
        ("m_flEndTime", Value::Float(9999.)),
    ];
    let ramp = from_keys("m_Operators", "C_OP_RampScalarLinearSimple", &ramp);
    let limit = [("m_flMinRadius", Value::Float(0.))];
    let decay = from_keys("m_Operators", "C_OP_RadiusDecay", &limit);
    f.0.operators = [ramp.operators, decay.operators].concat();
    f.0.constants.radius = 10.;
    f.0.emitters.push(burst(1., 0.));
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    let seen = [200, 300].map(|millis: i64| {
        sim.advance(GameTime::from_micros(millis * 1000), &points)
            .unwrap();
        sim.root().particles().len()
    });
    assert_eq!(seen, [1, 0]);
}

/// Build 7029 hands on what a control point moved since the last step, which is nothing yet for
/// particles born with their system. The sparks of a launch burst where they are and do not run
/// ahead of the missile.
#[test]
fn particles_born_with_their_system_inherit_no_velocity() {
    let mut f = fixture();
    let keys = [("m_flVelocityScale", Value::Float(5.))];
    f.0.initializers = from_keys("m_Initializers", "C_INIT_InheritVelocity", &keys).initializers;
    f.0.emitters.push(burst(1., 0.));
    f.0.emitters.push(burst(1., 0.1));
    let mut points = ControlPoints::default();
    points.set(
        CpIndex::ORIGIN,
        ControlPoint {
            entity_velocity: Vec3::X * 100.,
            ..ControlPoint::default()
        },
    );
    let mut sim = f.start(&points);
    sim.advance(GameTime::from_micros(200_000), &points)
        .unwrap();
    assert_eq!(sim.root().particles().vel(), [Vec3::ZERO, Vec3::X * 500.]);
}

/// Build 7029 moves a locked particle by its point's travel since the particle was born, so one
/// born with the system or between two frames does not trail the point by a frame's travel.
#[test]
fn locked_particles_stay_on_their_point_from_birth_at_any_frame_rate() {
    let mut f = fixture();
    f.0.operators = from_keys("m_Operators", "C_OP_PositionLock", &[]).operators;
    f.0.emitters.push(burst(1., 0.));
    f.0.emitters.push(continuous(23.));
    for frame in [8_333, 33_333, 250_000] {
        let mut points = ControlPoints::default();
        let mut sim = f.start(&points);
        for time in (frame..=500_000).step_by(frame as usize) {
            let point = Vec3::X * (time as f32 * 0.001);
            points.set_transform(CpIndex::ORIGIN, point, Quat::IDENTITY);
            sim.advance(GameTime::from_micros(time), &points).unwrap();
            for place in sim.root().particles().pos() {
                assert!(
                    place.distance(point) < 0.001,
                    "a particle at {place} left {point} behind at {time} us, {frame} us a frame"
                );
            }
        }
        assert!(sim.root().particles().len() > 10);
    }
}

#[test]
fn repeated_linear_rate_gates_integrate_exactly_across_cadences() {
    let mut f = fixture();
    let mut emitter = continuous(8.);
    emitter.timing.fade_in = [0., 0.5];
    emitter.timing.fade_out = [0.5, 1.];
    emitter.timing.oscillate = 0.5;
    f.0.emitters.push(emitter);
    let points = ControlPoints::default();
    for history in [
        &[1_000_000][..],
        &[90_000, 125_000, 610_000, 950_000, 1_000_000],
    ] {
        let mut sim = f.start(&points);
        for &time in history {
            sim.advance(GameTime::from_micros(time), &points).unwrap();
        }
        // Two triangles, each of area 0.25 s, times eight births per second.
        assert_eq!(sim.root().particles().id(), &[0, 1, 2, 3]);
    }
}

#[test]
fn capacity_of_five_thousand_is_preserved_and_overflow_is_counted() {
    let mut f = fixture();
    f.0.max_particles = source::MAX_PARTICLES;
    f.0.emitters.push(burst(5002., 0.));
    let sim = f.start(&ControlPoints::default());
    assert_eq!(sim.metrics().live, 5_000);
    assert_eq!(sim.metrics().counts.dropped, 2);
    assert_eq!(sim.root().particles().id()[4999], 4_999);
}

#[test]
fn end_cap_only_emitter_runs_once_from_stop_and_never_from_drain() {
    let mut f = fixture();
    let mut emitter = burst(2., 0.25);
    emitter.timing.end_cap = EndCap::On;
    f.0.emitters.push(emitter);
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    sim.advance(GameTime::from_micros(1_000_000), &points)
        .unwrap();
    assert_eq!(sim.metrics().live, 0);
    let mut drain = sim.clone();
    drain.apply(Action::Drain);
    assert_eq!(drain.root().phase(), Phase::Dead);
    sim.apply(Action::EndCap);
    sim.advance(GameTime::from_micros(1_249_999), &points)
        .unwrap();
    assert_eq!(sim.metrics().live, 0);
    sim.advance(GameTime::from_micros(1_250_000), &points)
        .unwrap();
    assert_eq!(sim.root().particles().id(), &[0, 1]);
    sim.apply(Action::EndCap);
    sim.advance(GameTime::from_micros(1_500_000), &points)
        .unwrap();
    assert_eq!(sim.root().counts().emitted, 2);
}

/// A blast at the end of a missile throws pieces that decay by a rule of the end alone.
#[test]
fn what_begins_at_the_end_of_an_effect_is_in_its_end_cap_from_birth_and_all_below_it_too() {
    struct Family;
    impl bridge::Resources for Family {
        fn system(&self, path: &str) -> Result<bridge::Decoded, String> {
            let mut system = fixture().0;
            let at = |end_cap, count| {
                let mut emitter = burst(count, 0.);
                emitter.timing.end_cap = end_cap;
                emitter
            };
            let mut decay = stage(source::Operator::Decay { rope: false });
            decay.timing.end_cap = EndCap::On;
            let child = |path: &str, end_cap| source::Child {
                path: path.into(),
                delay: 0.,
                end_cap,
            };
            system.children = match path {
                "missile" => vec![child("blast", true)],
                "blast" => vec![child("pieces", false)],
                _ => vec![],
            };
            if path != "missile" {
                // Were it still before the end, there would be four of them.
                system.emitters = vec![at(EndCap::Off, 4.), at(EndCap::On, 1.), burst(2., 0.)];
                system.operators = vec![decay];
            }
            Ok(system.into())
        }
        fn resolve(&self, _: bridge::AssetKind, _: &str) -> Option<bridge::AssetId> {
            None
        }
    }
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(1).unwrap(),
        variation: 0,
        held: true,
    };
    let points = ControlPoints::default();
    let missile = bridge::compile("missile", &Family).unwrap();
    let mut sim = CpuParticleSim::new(missile.definition, start, &points);
    let mut seen = |millis: i64, end: bool| {
        let at = GameTime::from_micros(millis * 1000);
        sim.advance(at, &points).unwrap();
        if end {
            sim.apply(Action::EndCap);
        }
        let blast = &sim.root().children()[0];
        [blast, &blast.children()[0]].map(|system| system.particles().len())
    };
    assert_eq!(seen(5000, true), [3, 3]);
    assert_eq!(seen(5900, false), [3, 3]);
    assert_eq!(seen(6100, false), [0, 0]);
}

#[test]
fn radius_and_color_use_the_declared_easing_curve() {
    let mut f = fixture();
    f.0.emitters.push(burst(1., 0.));
    f.0.constants.radius = 8.;
    f.0.constants.color = [1.; 4];
    f.0.operators
        .push(stage(source::Operator::InterpolateRadius {
            time: [0., 1.],
            start_scale: Literal(0.),
            end_scale: Literal(1.),
            ease: true,
            bias: 0.5,
        }));
    f.0.operators
        .push(stage(source::Operator::ColorInterpolate {
            time: [0., 1.],
            fade: [0.; 3],
            ease: true,
            field: source::Field::COLOR,
        }));
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    sim.advance(GameTime::from_micros(250_000), &points)
        .unwrap();
    // smoothstep(1/4) = 5/32.
    assert_eq!(sim.root().particles().radius(), &[1.25]);
    assert_eq!(
        sim.root().particles().color_rgb(),
        &[Vec3::splat(27. / 32.)]
    );
}

#[test]
fn chained_interpolate_radius_skips_later_windows_until_their_start_time() {
    let mut f = fixture();
    f.0.emitters.push(burst(1., 0.));
    f.0.constants.radius = 10.;
    f.0.operators
        .push(stage(source::Operator::InterpolateRadius {
            time: [0., 0.5],
            start_scale: Literal(0.),
            end_scale: Literal(1.),
            ease: false,
            bias: 0.5,
        }));
    f.0.operators
        .push(stage(source::Operator::InterpolateRadius {
            time: [0.5, 1.],
            start_scale: Literal(1.),
            end_scale: Literal(0.),
            ease: false,
            bias: 0.5,
        }));
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    sim.advance(GameTime::from_micros(250_000), &points)
        .unwrap();
    assert!((sim.root().particles().radius()[0] - 5.0).abs() < 1e-4);
    sim.advance(GameTime::from_micros(500_000), &points)
        .unwrap();
    assert!((sim.root().particles().radius()[0] - 10.0).abs() < 1e-4);
    sim.advance(GameTime::from_micros(750_000), &points)
        .unwrap();
    assert!((sim.root().particles().radius()[0] - 5.0).abs() < 1e-4);
}

/// Build 7029 interpolates a radius until the first step past its window, which leaves the last
/// value behind, and lets go of it then. What an end cap shrinks later stays shrunk.
#[test]
fn an_interpolated_radius_is_let_go_once_its_window_has_passed() {
    let mut f = fixture();
    f.0.emitters.push(burst(1., 0.));
    f.0.constants.radius = 10.;
    f.0.operators
        .push(stage(source::Operator::InterpolateRadius {
            time: [0., 0.5],
            start_scale: Literal(0.),
            end_scale: Literal(1.),
            ease: false,
            bias: 0.5,
        }));
    let shrink = from_keys(
        "m_Operators",
        "C_OP_RampScalarLinearSimple",
        &[
            ("m_nField", Value::Int(3)),
            ("m_Rate", Value::Float(-10.)),
            ("m_flStartTime", Value::Float(0.7)),
            ("m_flEndTime", Value::Float(9.)),
        ],
    );
    f.0.operators.extend(shrink.operators);
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    let radii = [250_000, 450_000, 600_000, 700_000, 800_000, 900_000].map(|micros| {
        sim.advance(GameTime::from_micros(micros), &points).unwrap();
        sim.root().particles().radius()[0]
    });
    for (radius, expected) in radii.into_iter().zip([5., 9., 10., 9., 8., 7.]) {
        assert!((radius - expected).abs() < 1e-3, "{radii:?}");
    }
}

#[test]
fn interleaved_emitters_reserve_in_birth_order_and_keep_independent_draws() {
    let mut f = fixture();
    f.0.emitters = vec![continuous(2.), burst(1., 0.25)];
    f.0.initializers
        .push(stage(source::Initializer::RandomColor {
            min: [0.; 3],
            max: [1.; 3],
            field: source::Field::COLOR,
        }));
    let points = ControlPoints::default();
    let mut coarse = f.start(&points);
    coarse
        .advance(GameTime::from_micros(1_000_000), &points)
        .unwrap();
    assert_eq!(coarse.root().particles().age(), &[0.75, 0.5, 0.]);
    let mut fine = f.start(&points);
    for us in [250_000, 500_000, 1_000_000] {
        fine.advance(GameTime::from_micros(us), &points).unwrap();
    }
    assert_eq!(
        coarse.root().particles().color_rgb(),
        fine.root().particles().color_rgb()
    );
    // Changing only the second emitter cannot change the first emitter's colors.
    f.0.emitters[1] = burst(2., 0.25);
    let mut extra = f.start(&points);
    extra
        .advance(GameTime::from_micros(1_000_000), &points)
        .unwrap();
    assert_eq!(
        &extra.root().particles().color_rgb()[2..],
        &fine.root().particles().color_rgb()[1..]
    );
}

#[test]
fn integer_rate_keeps_exact_crossings_after_many_unequal_intervals() {
    let mut f = fixture();
    f.0.emitters.push(continuous(137.));
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    for frame in 1..=241 {
        let us = frame * 1_000_000 / 241;
        sim.advance(GameTime::from_micros(us), &points).unwrap();
        assert_eq!(sim.root().counts().emitted, (137 * us / 1_000_000) as u64);
    }
}

#[test]
fn absent_model_drops_birth_and_a_bound_hitbox_uses_its_bone_pose() {
    use gemdota2_particles::{BonePose, ControlPoint, Hitbox, Hitboxes};
    use source::{OnModel, VectorInput};
    let mut f = fixture();
    f.0.emitters.push(burst(1., 0.));
    let model = source::ControlPoint::new(1).unwrap();
    let cp = CpIndex::new(1).unwrap();
    f.0.initializers
        .push(stage(source::Initializer::CreateOnModel(Box::new(
            OnModel {
                model,
                transform: source::Transform::Identity,
                force_in_model: 0,
                desired_hitbox: Literal(0.),
                hitbox_from_control_point: None,
                scale: VectorInput::Literal([1.; 3]),
                bone_velocity: 0.,
                max_bone_velocity: 0.,
                direction_bias: VectorInput::Literal([0.; 3]),
                set: "exact".into(),
                local: false,
                use_bones: false,
                shell_size: Literal(1.),
                use_mesh: false,
            },
        ))));
    let mut points = ControlPoints::default();
    points.set_transform(cp, Vec3::ONE, Quat::IDENTITY);
    let missing = f.start(&points);
    assert_eq!(missing.metrics().live, 0);
    assert_eq!(missing.metrics().counts.skipped, 1);
    let hitbox = Hitbox {
        bone: 0,
        min: Vec3::X,
        max: Vec3::X,
    };
    let bounds = Hitboxes::new([("exact", hitbox)]).unwrap();
    points.set(
        cp,
        ControlPoint {
            pos: Vec3::ONE,
            hitboxes: Some(bounds),
            ..ControlPoint::default()
        },
    );
    // A model key without its pose still must not substitute a body.
    assert_eq!(f.start(&points).metrics().live, 0);
    points.set_bone_transforms(
        cp,
        vec![BonePose {
            translation: Vec3::Y * 3.,
            orientation: Quat::IDENTITY,
        }]
        .into(),
    );
    assert_eq!(
        f.start(&points).root().particles().pos(),
        &[Vec3::new(2., 4., 1.)]
    );
}

#[test]
fn stop_deadline_splits_ordinary_emission_from_end_cap_time() {
    let mut f = fixture();
    f.0.pre_emission
        .push(stage(source::PreEmission::StopAfterDuration {
            duration: Literal(0.375),
            destroy: false,
            play_end_cap: true,
        }));
    let mut cap = burst(1., 0.125);
    cap.timing.end_cap = EndCap::On;
    f.0.emitters = vec![continuous(4.), cap];
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    sim.advance(GameTime::from_micros(500_000), &points)
        .unwrap();
    // One ordinary birth at 250 ms, then the cap birth at 375 + 125 ms.
    assert_eq!(sim.root().particles().age(), &[0.25, 0.]);
    assert_eq!(sim.root().phase(), Phase::EndCap);
}

#[test]
fn lifetime_decays_at_the_same_instant_with_uniform_and_jittered_frames() {
    let mut f = fixture();
    f.0.emitters = vec![burst(1., 0.)];
    f.0.operators = vec![stage(source::Operator::Decay { rope: false })];
    let points = ControlPoints::default();
    for samples in [1, 240, 241] {
        let mut sim = f.start(&points);
        for frame in 1..samples {
            sim.advance(GameTime::from_micros(frame * 1_000_000 / samples), &points)
                .unwrap();
        }
        sim.advance(GameTime::from_micros(999_999), &points)
            .unwrap();
        assert_eq!(sim.root().particles().len(), 1);
        sim.advance(GameTime::from_micros(1_000_000), &points)
            .unwrap();
        assert_eq!(sim.root().particles().len(), 0);
    }
}

#[test]
fn readback_rows_keep_birth_attributes_separate_from_current_values() {
    use gemdota2_particles::gpu::{self, State};
    let mut f = fixture();
    f.0.constants.radius = 8.;
    f.0.emitters = vec![burst(2., 0.25)];
    f.0.operators
        .push(stage(source::Operator::InterpolateRadius {
            time: [0., 1.],
            start_scale: Literal(1.),
            end_scale: Literal(2.),
            ease: false,
            bias: 0.5,
        }));
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    sim.advance(GameTime::from_micros(500_000), &points)
        .unwrap();
    let mut state = State::default();
    state.capture(sim.root());
    assert_eq!(state.particles.len(), 2);
    assert_eq!(state.history.len(), 2);
    assert_eq!(state.history[1].birth_us, [250_000, 0]);
    assert_eq!(state.history[1].radius, 8.);
    assert_eq!(state.particles[1].radius, 10.);
    assert_eq!(state.emitters[0].requested, [2, 0]);
    assert_eq!(std::mem::size_of::<gpu::Instruction>(), 32);
    assert_eq!(std::mem::size_of::<gpu::System>(), 80);
    assert_eq!(std::mem::size_of::<gpu::Particle>(), 128);
    assert_eq!(std::mem::offset_of!(gpu::Particle, normal), 80);
}

#[test]
fn saved_piecewise_path_follows_its_original_control_point_pair() {
    let mut f = fixture();
    let control = |i| source::ControlPoint::new(i).unwrap();
    let path = source::Path {
        start: control(0),
        mid: None,
        end: control(2),
        bulge_control: 0,
        bulge: 0.,
        mid_point: 0.5,
        start_offset: [0.; 3],
        mid_offset: [0.; 3],
        end_offset: [0.; 3],
    };
    f.0.emitters.push(burst(5., 0.));
    f.0.initializers
        .push(stage(source::Initializer::CreateSequentialPath(Box::new(
            source::SequentialPath {
                max_distance: Literal(0.),
                count: Literal(5.),
                looped: true,
                pairs: true,
                save_offset: true,
                path: path.clone(),
            },
        ))));
    f.0.operators
        .push(stage(source::Operator::LockToSavedSequentialPath {
            pairs: true,
            path,
        }));
    let mut points = ControlPoints::default();
    let middle = CpIndex::new(1).unwrap();
    points.set_transform(middle, Vec3::X * 8., Quat::IDENTITY);
    points.set_transform(
        CpIndex::new(2).unwrap(),
        Vec3::new(8., 8., 0.),
        Quat::IDENTITY,
    );
    let mut sim = f.start(&points);
    assert_eq!(sim.root().particles().pos()[1], Vec3::X * 4.);
    assert_eq!(sim.root().particles().pos()[3], Vec3::new(8., 4., 0.));
    points.set_transform(middle, Vec3::Y * 8., Quat::IDENTITY);
    sim.advance(GameTime::from_micros(10_000), &points).unwrap();
    assert_eq!(sim.root().particles().pos()[1], Vec3::Y * 4.);
    assert_eq!(sim.root().particles().pos()[3], Vec3::new(4., 8., 0.));
}

/// A hero that looks at whom it is linked to holds the link straight, and one that looks past it
/// bends the link to where it looks.
#[test]
fn a_path_bends_the_more_the_less_its_end_faces_along_it() {
    let control = |i| source::ControlPoint::new(i).unwrap();
    let middle_when_facing = |facing: Quat| {
        let mut f = fixture();
        f.0.emitters.push(burst(3., 0.));
        f.0.initializers
            .push(stage(source::Initializer::CreateSequentialPath(Box::new(
                source::SequentialPath {
                    max_distance: Literal(0.),
                    count: Literal(3.),
                    looped: true,
                    pairs: false,
                    save_offset: false,
                    path: source::Path {
                        start: control(0),
                        mid: None,
                        end: control(1),
                        bulge_control: 1,
                        bulge: 0.5,
                        mid_point: 0.5,
                        start_offset: [0.; 3],
                        mid_offset: [0.; 3],
                        end_offset: [0.; 3],
                    },
                },
            ))));
        let mut points = ControlPoints::default();
        points.set_transform(CpIndex::ORIGIN, Vec3::ZERO, facing);
        points.set_transform(CpIndex::new(1).unwrap(), Vec3::X * 8., Quat::IDENTITY);
        f.start(&points).root().particles().pos()[1]
    };
    let up = Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2);
    assert_eq!(middle_when_facing(Quat::IDENTITY), Vec3::X * 4.);
    let bent = middle_when_facing(up);
    assert!(bent.distance(Vec3::new(4., 0., 2.)) < 0.001, "{bent}");
}

#[test]
fn timed_position_warp_scales_a_radius_relative_offset_in_the_cp_frame() {
    let mut f = fixture();
    let cp = source::ControlPoint::new(0).unwrap();
    let literal = source::VectorInput::Literal;
    f.0.constants.radius = 4.;
    f.0.emitters.push(burst(1., 0.5));
    f.0.initializers
        .push(stage(source::Initializer::PositionOffset {
            min: literal([1., 0., 0.]),
            max: literal([1., 0., 0.]),
            transform: source::Transform::Identity,
            local: false,
            proportional: true,
        }));
    f.0.initializers
        .push(stage(source::Initializer::PositionWarp(Box::new(
            source::Warp {
                min: literal([1.; 3]),
                max: literal([3.; 3]),
                control_point: cp,
                scale_control_point: None,
                radius_component: Some(0),
                time: 1.,
                start_time: 0.,
                previous_scale: 1.,
                invert: false,
                use_count: false,
            },
        ))));
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    sim.advance(GameTime::from_micros(500_000), &points)
        .unwrap();
    assert_eq!(sim.root().particles().pos(), &[Vec3::X * 8.]);
    assert_eq!(sim.root().particles().radius(), &[8.]);
}

/// Light Strike Array throws its sparks up the slower, and later down, the older it is.
#[test]
fn a_position_warp_stretches_the_speed_a_particle_already_has() {
    let mut f = fixture();
    let literal = source::VectorInput::Literal;
    f.0.emitters.push(burst(1., 0.5));
    let thrown = |speed: [f32; 3]| {
        stage(source::Initializer::VelocityFromCp {
            velocity: literal(speed),
            transform: source::Transform::Identity,
            scale: 1.,
            direction_only: false,
        })
    };
    f.0.initializers.push(thrown([10., 0., 100.]));
    f.0.initializers
        .push(stage(source::Initializer::PositionWarp(Box::new(
            source::Warp {
                min: literal([1.; 3]),
                max: literal([2., 1., -4.]),
                control_point: source::ControlPoint::new(0).unwrap(),
                scale_control_point: None,
                radius_component: None,
                time: 1.,
                start_time: 0.,
                previous_scale: 1.,
                invert: false,
                use_count: false,
            },
        ))));
    f.0.initializers.push(thrown([0., 7., 0.]));
    let mut points = ControlPoints::default();
    points.set_transform(CpIndex::new(0).unwrap(), Vec3::ONE * 50., Quat::IDENTITY);
    let mut sim = f.start(&points);
    sim.advance(GameTime::from_micros(500_000), &points)
        .unwrap();
    assert_eq!(
        sim.root().particles().vel(),
        &[Vec3::new(15., 7., -150.)],
        "half way to the far corner of the warp, and only what it had before it"
    );
}

/// Build 7029 starts every texture entry out with its base sprite, whatever shape the renderer
/// draws, and passes over the entries that are switched off.
#[test]
fn a_renderer_draws_the_base_sprite_where_it_names_no_texture() {
    const BASE: &str = "materials/particle/base_sprite.vtex";
    let entry = |texture: Option<&str>, on: bool| {
        let name = texture.map(|path| ("m_hTexture", Value::String(path.into())));
        let off = (!on).then_some(("m_bEnabled", Value::Bool(false)));
        Value::from(name.into_iter().chain(off).collect::<Object>())
    };
    let textures = |class: &str, entries: Vec<Value>| {
        let renderer = Object::from([
            ("_class", Value::String(class.into())),
            ("m_vecTexturesInput", Value::Array(entries)),
        ]);
        let root = Object::from([("m_Renderers", Value::Array(vec![renderer.into()]))]);
        let document = Document {
            format: [0; 16],
            root: root.into(),
        };
        let system = bridge::Decoded::from_document(document).unwrap().system;
        let look = match &system.renderers[0].class {
            source::Renderer::Sprites(sprites) => &sprites.look,
            source::Renderer::Trails(trails) => &trails.look,
            source::Renderer::Ropes(ropes) => &ropes.look,
            other => panic!("{other:?}"),
        };
        let layers = look.layers.iter().map(|layer| layer.texture.clone());
        look.texture
            .iter()
            .cloned()
            .chain(layers)
            .collect::<Vec<_>>()
    };
    for class in [
        "C_OP_RenderSprites",
        "C_OP_RenderTrails",
        "C_OP_RenderRopes",
    ] {
        let [glow, flare] = ["glow.vtex", "flare.vtex"];
        assert_eq!(textures(class, vec![]), [BASE]);
        assert_eq!(textures(class, vec![entry(None, true)]), [BASE]);
        assert_eq!(
            textures(class, vec![entry(None, true), entry(Some(glow), true)]),
            [BASE, glow]
        );
        assert_eq!(
            textures(class, vec![entry(None, true), entry(Some(glow), false)]),
            [BASE]
        );
        assert_eq!(
            textures(
                class,
                vec![entry(Some(glow), false), entry(Some(flare), true)]
            ),
            [flare]
        );
        assert_eq!(textures(class, vec![entry(Some(glow), false)]), [BASE]);
    }
}

#[test]
fn dynamic_and_fractional_child_groups_are_rejected_instead_of_truncated() {
    for (kind, value) in [
        ("PF_TYPE_LITERAL", 1.5),
        ("PF_TYPE_CONTROL_POINT_COMPONENT", 1.),
    ] {
        let mut input = Object::new();
        input.insert("m_nType", kind);
        input.insert("m_flLiteralValue", Value::Float(value));
        let mut function = Object::new();
        function.insert("_class", "C_OP_SelectivelyEnableChildren");
        function.insert("m_nChildGroupID", Value::Object(input));
        let mut object = Object::new();
        object.insert(
            "m_PreEmissionOperators",
            Value::Array(vec![Value::Object(function)]),
        );
        let doc = Document {
            format: [0; 16],
            root: Value::Object(object),
        };
        assert_eq!(
            bridge::Decoded::from_document(doc).unwrap_err().to_string(),
            "vpcf: m_nChildGroupID requires an integral literal"
        );
    }
}

#[test]
fn collision_projects_velocity_once_even_with_multiple_constraint_passes() {
    use gemdota2_particles::geometry::{Terrain, Trace};
    use std::sync::Arc;
    #[derive(Debug)]
    struct Ground;
    impl Terrain for Ground {
        fn trace(&self, start: Vec3, end: Vec3) -> Trace {
            if start.z > 0. && end.z <= 0. {
                Trace::Hit {
                    position: Vec3::ZERO,
                    normal: Vec3::Z,
                }
            } else {
                Trace::Miss
            }
        }
    }
    let mut f = fixture();
    f.0.emitters.push(burst(1., 0.05));
    f.0.initializers
        .push(stage(source::Initializer::InheritVelocity {
            control_point: source::ControlPoint::new(0).unwrap(),
            scale: 1.,
        }));
    f.0.operators.push(stage(source::Operator::BasicMovement {
        gravity: source::VectorInput::Literal([0.; 3]),
        drag: Literal(0.),
        max_constraint_passes: 3,
    }));
    f.0.constraints
        .push(stage(source::Constraint::WorldTrace(Box::new(
            source::WorldTrace {
                disabled: false,
                radius_scale: Literal(0.),
                bounce: Literal(0.5),
                slide: Literal(1.),
                random_direction_scale: Literal(0.),
                decay_bounce: false,
                kill_on_contact: false,
                min_speed: -1.,
                bounce_killed: false,
                set_normal: true,
                stick_field: source::Field::DISABLED,
                stop_speed: Literal(-1.),
            },
        ))));
    let mut points = ControlPoints::default();
    points.set(
        CpIndex::ORIGIN,
        gemdota2_particles::ControlPoint {
            pos: Vec3::Z,
            entity_velocity: Vec3::NEG_Z * 8.,
            ..Default::default()
        },
    );
    points.set_terrain(Arc::new(Ground));
    let mut sim = f.start(&points);
    sim.advance(GameTime::from_micros(250_000), &points)
        .unwrap();
    assert_eq!(sim.root().particles().pos(), &[Vec3::ZERO]);
    assert_eq!(sim.root().particles().normal(), &[Vec3::Z]);
    assert_eq!(sim.root().particles().vel(), &[Vec3::Z * 4.]);
}

#[test]
fn alternate_alpha_fade_is_absolute_and_does_not_change_primary_alpha() {
    let mut f = fixture();
    f.0.constants.color = [1., 1., 1., 0.75];
    f.0.emitters.push(burst(1., 0.));
    f.0.operators.push(stage(source::Operator::FadeOutSimple {
        time: 1.,
        field: source::Field::ALPHA_ALTERNATE,
    }));
    let points = ControlPoints::default();
    let mut sim = f.start(&points);
    for time in [250_000, 500_000] {
        sim.advance(GameTime::from_micros(time), &points).unwrap();
    }
    assert_eq!(sim.root().particles().alpha2(), &[0.5]);
    assert_eq!(sim.root().particles().alpha(), &[0.75]);
}

#[test]
fn a_driven_roll_maps_in_degrees_before_converting_to_radians() {
    let mut f = fixture();
    f.0.emitters.push(burst(1., 0.));
    let cp = source::ControlPoint::new(1).unwrap();
    f.0.initializers.push(stage(source::Initializer::InitFloat {
        field: source::Field::ROLL,
        value: source::FloatInput::ControlPointComponent {
            control_point: cp,
            component: 0,
            mapping: source::Mapping::Mult(2.),
        },
        set_method: source::SetMethod::Replace,
        strength: Literal(1.),
    }));
    let mut points = ControlPoints::default();
    points.set_transform(CpIndex::new(1).unwrap(), Vec3::X * 45., Quat::IDENTITY);
    let sim = f.start(&points);
    assert_eq!(
        sim.root().particles().rotation(),
        &[std::f32::consts::FRAC_PI_2]
    );
}

/// Build 7029 moves on a particle's previous position only as `C_OP_BasicMovement` moves the
/// particle. An impact burst has its spikes from that: it gives every trail a previous position far
/// off and never moves it.
#[test]
fn a_particle_that_never_moves_keeps_the_previous_position_it_was_given() {
    let streaked = |operators: &[(&str, &[(&'static str, Value)])]| {
        let literal = Object::from([
            ("m_nType", Value::String("PVEC_TYPE_LITERAL".into())),
            ("m_vLiteralValue", vector([0., 700., 0.])),
        ]);
        let mut f = fixture();
        f.0.initializers = from_keys(
            "m_Initializers",
            "C_INIT_InitVec",
            &[
                ("m_nOutputField", Value::Int(2)),
                ("m_InputValue", literal.into()),
            ],
        )
        .initializers;
        for (class, keys) in operators {
            f.0.operators
                .extend(from_keys("m_Operators", class, keys).operators);
        }
        f.0.emitters.push(burst(1., 0.));
        let points = ControlPoints::default();
        let mut sim = f.start(&points);
        for time in [16_667, 33_333] {
            sim.advance(GameTime::from_micros(time), &points).unwrap();
        }
        sim.root().particles().prev_pos()[0]
    };
    assert_eq!(streaked(&[]), Vec3::Y * 700.);
    assert_eq!(streaked(&[("C_OP_BasicMovement", &[])]), Vec3::ZERO);
}

/// Build 7029 turns only the angles an artist sets (a random rotation, a spin, a set value) from
/// degrees. Whatever ramps, swings or remaps one works in radians, as on any other attribute.
#[test]
fn an_angle_ramps_swings_and_remaps_in_radians() {
    const SCRATCH: i64 = 18;
    const YAW: i64 = 12;
    let ranges = |low, high| {
        [low, high]
            .into_iter()
            .zip([-9., 7.])
            .map(|(key, value)| (key, Value::Float(value)))
            .collect::<Vec<_>>()
    };
    let functions = [
        (
            "C_OP_RampScalarLinear",
            "m_nField",
            ranges("m_RateMin", "m_RateMax"),
        ),
        (
            "C_OP_RampScalarSpline",
            "m_nField",
            ranges("m_RateMin", "m_RateMax"),
        ),
        (
            "C_OP_RampScalarLinearSimple",
            "m_nField",
            ranges("m_Rate", "m_flEndTime"),
        ),
        (
            "C_OP_RampScalarSplineSimple",
            "m_nField",
            ranges("m_Rate", "m_flEndTime"),
        ),
        (
            "C_OP_OscillateScalar",
            "m_nField",
            ranges("m_RateMin", "m_RateMax"),
        ),
        (
            "C_OP_RemapSpeed",
            "m_nFieldOutput",
            ranges("m_flOutputMin", "m_flOutputMax"),
        ),
        (
            "C_OP_PercentageBetweenCPs",
            "m_nFieldOutput",
            ranges("m_flOutputMin", "m_flOutputMax"),
        ),
        (
            "C_INIT_RemapParticleCountToScalar",
            "m_nFieldOutput",
            ranges("m_flOutputMin", "m_flOutputMax"),
        ),
    ];
    for (class, output, keys) in functions {
        let on = |field: i64| {
            let mut f = fixture();
            let keys: Vec<_> = keys
                .iter()
                .cloned()
                .chain([(output, Value::Int(field))])
                .collect();
            if class.starts_with("C_INIT") {
                f.0.initializers = from_keys("m_Initializers", class, &keys).initializers;
            } else {
                f.0.operators = from_keys("m_Operators", class, &keys).operators;
            }
            f.0.emitters.push(burst(1., 0.));
            let mut points = ControlPoints::default();
            points.set_transform(CpIndex::new(1).unwrap(), Vec3::X, Quat::IDENTITY);
            let mut sim = f.start(&points);
            sim.advance(GameTime::from_micros(250_000), &points)
                .unwrap();
            let particles = sim.root().particles();
            (particles.scratch()[0][0], particles.yaw()[0])
        };
        let ((change, _), (_, turn)) = (on(SCRATCH), on(YAW));
        assert_ne!(change, 0., "{class} changed nothing");
        assert_eq!(turn, change, "{class}");
    }
}

/// An arrow is told to live for a fifth of a second and flies on until its spell ends it. All that
/// time it rolls.
#[test]
fn a_ramp_over_the_whole_life_goes_on_for_as_long_as_its_particle_is_there() {
    const SCRATCH: i64 = 18;
    let after_three_lives = |class: &str, rates: &[&'static str]| {
        let rates = rates.iter().map(|key| (*key, Value::Float(2.)));
        let keys: Vec<_> = rates.chain([("m_nField", Value::Int(SCRATCH))]).collect();
        let mut f = fixture();
        f.0.operators = from_keys("m_Operators", class, &keys).operators;
        f.0.emitters.push(burst(1., 0.));
        let points = ControlPoints::default();
        let mut sim = f.start(&points);
        let life = sim.root().particles().lifetime()[0];
        for step in 1..=60 {
            let now = f64::from(step) / 20. * f64::from(life);
            let now = GameTime::from_micros((now * 1e6) as i64);
            sim.advance(now, &points).unwrap();
        }
        sim.root().particles().scratch()[0][0] / (2. * life)
    };
    let range = ["m_RateMin", "m_RateMax"];
    for (class, rates, lives) in [
        ("C_OP_RampScalarLinear", &range[..], 3.),
        // The game closes the window of its kin at the end of the life.
        ("C_OP_RampScalarLinearSimple", &["m_Rate"], 1.),
    ] {
        let ramped = after_three_lives(class, rates);
        assert!((ramped - lives).abs() < 0.06, "{class}: {ramped} lives");
    }
}

#[test]
fn coverage_snapshot_resolves_positive_influences_by_name() {
    use gemdota2_particles::CpSnapshot;
    use source::{Skinning, Snapshot, SnapshotStream, StreamValues};
    let data = Snapshot::Streams {
        positions: vec![[2., 4., 6.]],
        normals: None,
        strings: vec!["arm".into(), "head".into()],
        attributes: vec![SnapshotStream {
            name: "skinning".into(),
            values: StreamValues::Skinning(vec![Skinning {
                bones: [1, 0, 65535, 65535],
                weights: [0.25, 0.75, 0., 0.],
            }]),
        }],
    };
    let snapshot = CpSnapshot::try_from(&data).unwrap();
    assert!(snapshot.bind_bones(|s| (s == "arm").then_some(4)).is_none());
    let bound = snapshot
        .bind_bones(|s| match s {
            "head" => Some(9),
            "arm" => Some(4),
            _ => None,
        })
        .unwrap();
    assert!(bound.bone_names().is_none());
    assert_eq!(bound.points()[0].bone_indices, [9, 4, 65535, 65535]);
    assert_eq!(bound.points()[0].bone_weights, [0.25, 0.75, 0., 0.]);
    assert_eq!(snapshot.points()[0].bone_indices, [1, 0, 65535, 65535]);
}

#[test]
fn coverage_ground_retraces_after_reference_travel_and_cut() {
    use gemdota2_particles::geometry::{Terrain, Trace};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    #[derive(Debug, Default)]
    struct Steps(AtomicUsize);
    impl Terrain for Steps {
        fn trace(&self, start: Vec3, _: Vec3) -> Trace {
            let n = self.0.fetch_add(1, Ordering::Relaxed);
            Trace::Hit {
                position: Vec3::new(start.x, start.y, n as f32 * 8.),
                normal: Vec3::Z,
            }
        }
    }
    let mut f = fixture();
    f.0.emitters.push(burst(1., 0.));
    let reference = source::ControlPoint::new(1).unwrap();
    f.0.operators
        .push(stage(source::Operator::MovementPlaceOnGround(Box::new(
            source::GroundMovement {
                offset: Literal(2.),
                max_trace_length: 128.,
                tolerance: 4.,
                direction: source::VectorInput::Literal([0., 0., -1.]),
                trace_offset: 32.,
                lerp_rate: 0.,
                references: [Some(reference), None],
                lerp_control_point: Some(reference),
                miss: source::TraceMiss::Nothing,
                set_normal: true,
                scale_offset: false,
                preserve_offset: None,
            },
        ))));
    let terrain = Arc::new(Steps::default());
    let mut points = ControlPoints::default();
    points.set_terrain(terrain.clone());
    let cp = CpIndex::new(1).unwrap();
    points.set_transform(cp, Vec3::ZERO, Quat::IDENTITY);
    let mut effect = f.start(&points);
    assert_eq!(effect.root().particles().pos(), &[Vec3::Z * 2.]);
    for (us, x, cut, z, calls) in [
        (1000, 2., false, 2., 1),
        (2000, 4., false, 6., 2),
        (3000, 4., true, 18., 3),
    ] {
        points.set_transform(cp, Vec3::X * x, Quat::IDENTITY);
        if cut {
            points.mark_cut(cp);
        }
        effect.advance(GameTime::from_micros(us), &points).unwrap();
        assert_eq!(effect.root().particles().pos(), &[Vec3::Z * z]);
        assert_eq!(terrain.0.load(Ordering::Relaxed), calls);
    }
}

/// Straight down the game asks how high the ground is and does not search for it: whatever lies
/// under it comes up, and by default nothing lies too deep.
#[test]
fn what_looks_straight_down_lies_on_the_ground_however_high_or_deep_that_is() {
    use gemdota2_particles::geometry::{Terrain, Trace};
    use source::TraceMiss::{Kill, Nothing, TraceEnd};
    use std::sync::Arc;
    #[derive(Debug)]
    struct Level(f32);
    impl Terrain for Level {
        fn trace(&self, start: Vec3, end: Vec3) -> Trace {
            let position = start.with_z(self.0);
            let normal = Vec3::Z;
            if (end.z..=start.z).contains(&self.0) {
                Trace::Hit { position, normal }
            } else {
                Trace::Beside { position, normal }
            }
        }
    }
    let settles = |ground: f32, miss| {
        let mut f = fixture();
        f.0.emitters.push(burst(1., 0.));
        f.0.operators
            .push(stage(source::Operator::MovementPlaceOnGround(Box::new(
                source::GroundMovement {
                    offset: Literal(20.),
                    max_trace_length: 128.,
                    tolerance: 32.,
                    direction: source::VectorInput::Literal([0., 0., -1.]),
                    trace_offset: 64.,
                    lerp_rate: 0.,
                    references: [None; 2],
                    lerp_control_point: None,
                    miss,
                    set_normal: false,
                    scale_offset: false,
                    preserve_offset: None,
                },
            ))));
        let mut points = ControlPoints::default();
        points.set_terrain(Arc::new(Level(ground)));
        let mut effect = f.start(&points);
        for step in 1..=3 {
            let at = GameTime::from_micros(step * 10_000);
            effect.advance(at, &points).unwrap();
        }
        let left = effect.root().particles().pos();
        left.first().map(|at| at.z)
    };
    // One and two steps of the map down and up, and the level of the unit.
    let grounds = [-256., -128., 0., 128., 256.];
    let on_it = grounds.map(|ground| Some(ground + 20.));
    assert_eq!(grounds.map(|ground| settles(ground, TraceEnd)), on_it);
    let [_, _, level, up, high] = on_it;
    let stays = [Some(0.), Some(0.), level, up, high];
    assert_eq!(grounds.map(|ground| settles(ground, Nothing)), stays);
    let dies = [None, None, level, up, high];
    assert_eq!(grounds.map(|ground| settles(ground, Kill)), dies);
}
