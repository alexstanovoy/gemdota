//! Small analytic inputs isolate scheduling from the build 6997 tree scenarios.
use gemdota2_particles::{
    Action, ControlPoints, CpIndex, CpuParticleSim, EffectId, GameTime, Phase, Quat, Start, Vec3,
    bridge,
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
        let effect = bridge::compile("analytic.vpcf", self).unwrap();
        assert!(effect.coverage.program_complete(), "{:?}", effect.coverage);
        CpuParticleSim::new(
            effect.definition,
            Start {
                at: GameTime::from_micros(0),
                id: EffectId::new(1).unwrap(),
                variation: 0,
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
    let bounds = Hitboxes::new(
        "exact",
        vec![Hitbox {
            bone: 0,
            min: Vec3::X,
            max: Vec3::X,
        }],
    )
    .unwrap();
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
