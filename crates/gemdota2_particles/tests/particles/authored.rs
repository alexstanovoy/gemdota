//! Particle functions as build 7029 stores them, each in a small system of its own.
use gemdota2_particles::{
    Action, ControlPoint, ControlPoints, CpIndex, CpuParticleSim, EffectId, GameTime, ModelParts,
    Playing, Primitive, Quat, Sample, Start, Vec3,
    bridge::{self, AssetId, AssetKind, Decoded},
    geometry::{Terrain, Trace},
};
use heatel::kv3::{Document, Object, Value};
use std::{
    collections::BTreeSet,
    f32::consts::{FRAC_PI_2, PI, TAU},
    sync::Arc,
};

type Keys<'a> = &'a [(&'static str, Value)];

const ALPHA_ALTERNATE: i64 = 16;
const RADIUS: i64 = 3;
const SEQUENCE: i64 = 9;
const SCRATCH: i64 = 18;
const UNUSED: i64 = 19;

/// A system of particles that live ten seconds, and the functions that act on them.
#[derive(Clone)]
struct Authored(Object);

impl bridge::Resources for Authored {
    fn system(&self, _: &str) -> Result<Decoded, String> {
        let document = Document {
            format: [0; 16],
            root: self.0.clone().into(),
        };
        Decoded::from_document(document).map_err(|error| error.to_string())
    }
    /// One slot for each letter a name may start with.
    fn resolve(&self, _: AssetKind, path: &str) -> Option<AssetId> {
        AssetId::new(u32::from(*path.as_bytes().first()?))
    }
}

impl Authored {
    fn new(particles: i64) -> Self {
        let emitter: Keys<'_> = &[("m_nParticlesToEmit", Value::Int(particles))];
        let root = [
            ("m_flConstantLifespan", Value::Float(10.)),
            ("m_flMaximumTimeStep", Value::Float(10.)),
            ("m_nBehaviorVersion", Value::Int(12)),
        ];
        Self(root.into()).with("m_Emitters", "C_OP_InstantaneousEmitter", emitter)
    }

    fn with(mut self, list: &str, class: &str, keys: Keys<'_>) -> Self {
        let class = ("_class", Value::from(class));
        let function: Object = keys.iter().cloned().chain([class]).collect();
        let held = self.0.get(list).and_then(Value::as_array);
        let mut functions = held.unwrap_or_default().to_vec();
        functions.push(function.into());
        self.0.insert(list, Value::Array(functions));
        self
    }

    fn start(&self, points: &ControlPoints) -> CpuParticleSim {
        started(self, points)
    }

    /// The system half a second in.
    fn run(&self, points: &ControlPoints) -> CpuParticleSim {
        half_a_second_of(self, points)
    }
}

fn started(resources: &impl bridge::Resources, points: &ControlPoints) -> CpuParticleSim {
    let effect = bridge::compile("authored.vpcf", resources).unwrap();
    assert!(effect.coverage.program_complete(), "{:?}", effect.coverage);
    let start = Start {
        at: GameTime::from_micros(0),
        id: EffectId::new(1).unwrap(),
        variation: 0,
        held: true,
    };
    CpuParticleSim::new(effect.definition, start, points)
}

fn half_a_second_of(resources: &impl bridge::Resources, points: &ControlPoints) -> CpuParticleSim {
    let mut sim = started(resources, points);
    sim.advance(GameTime::from_micros(500_000), points).unwrap();
    sim
}

/// A system and one that runs below it.
struct Family {
    parent: Authored,
    child: Authored,
}

impl Family {
    const CHILD: &str = "child.vpcf";

    fn new(mut parent: Authored, child: Authored) -> Self {
        let below = Object::from([("m_ChildRef", Value::from(Self::CHILD))]);
        parent
            .0
            .insert("m_Children", Value::Array(vec![below.into()]));
        Self { parent, child }
    }
}

impl bridge::Resources for Family {
    fn system(&self, path: &str) -> Result<Decoded, String> {
        let own = if path == Self::CHILD {
            &self.child
        } else {
            &self.parent
        };
        own.system(path)
    }
    fn resolve(&self, kind: AssetKind, path: &str) -> Option<AssetId> {
        self.parent.resolve(kind, path)
    }
}

fn vector([x, y, z]: [f64; 3]) -> Value {
    [x, y, z].into()
}

fn points(set: &[(usize, Vec3)]) -> ControlPoints {
    let mut points = ControlPoints::default();
    for (index, position) in set {
        points.set_transform(CpIndex::new(*index).unwrap(), *position, Quat::IDENTITY);
    }
    points
}

/// The first component of a control point, as the input of a function.
fn component(point: i64) -> Value {
    Object::from([
        ("m_nType", Value::from("PF_TYPE_CONTROL_POINT_COMPONENT")),
        ("m_nControlPoint", Value::Int(point)),
        ("m_nVectorComponent", Value::Int(0)),
    ])
    .into()
}

fn assert_close(found: f32, expected: f32) {
    assert!((found - expected).abs() < 1e-4, "{found} is not {expected}");
}

/// The recolour of a gem reads its colour from one point and whether there is a gem at all from
/// another. The game sets neither for a hero without one, whose particles look as ever.
#[test]
fn a_function_is_off_while_the_point_of_its_strength_is_unset() {
    let system = Authored::new(1).with(
        "m_Initializers",
        "C_INIT_RemapCPtoVector",
        &[
            ("m_nCPInput", Value::Int(15)),
            ("m_nFieldOutput", Value::Int(6)),
            ("m_vInputMax", vector([255., 255., 255.])),
            ("m_vOutputMax", vector([1., 1., 1.])),
            ("m_nSetMethod", "PARTICLE_SET_SCALE_INITIAL_VALUE".into()),
            ("m_flOpStrength", component(16)),
        ],
    );
    let gem = (15, Vec3::new(255., 51., 0.));
    for (set, expected) in [
        (vec![], Vec3::ONE),
        (vec![gem, (16, Vec3::ZERO)], Vec3::ONE),
        (vec![gem, (16, Vec3::X)], Vec3::new(1., 0.2, 0.)),
    ] {
        let sim = system.run(&points(&set));
        assert_eq!(sim.root().particles().color_rgb(), &[expected], "{set:?}");
    }
}

/// Of the point that draws the curve the game adds its distance from the middle of the circle that
/// rolls, so that it sets out from as far as it gets. The crescent of Black King Bar is on the right
/// side of its hero only so.
#[test]
fn a_curve_that_a_rolling_circle_draws_sets_out_from_its_farthest_point() {
    let quarter = f64::from(FRAC_PI_2);
    let system = Authored::new(4).with(
        "m_Initializers",
        "C_INIT_CreateInEpitrochoid",
        &[
            ("m_flParticleDensity", Value::Float(quarter)),
            ("m_flOffset", Value::Float(5.)),
            ("m_flRadius1", Value::Float(20.)),
            ("m_flRadius2", Value::Float(10.)),
            ("m_bUseCount", Value::Bool(true)),
        ],
    );
    let sim = system.run(&points(&[(0, Vec3::ZERO)]));
    let places = [Vec3::X * 35., Vec3::Y * 25., Vec3::X * -35., Vec3::Y * -25.];
    for (found, expected) in sim.root().particles().pos().iter().zip(places) {
        assert!(
            found.abs_diff_eq(expected, 1e-3),
            "{found} is not {expected}"
        );
    }
}

/// Build 7029 turns by as many whole turns as the declared degrees are radians: the head of Pudge's
/// hook, with 80 degrees, goes from lying flat to standing upright in less than two tenths of a
/// second.
#[test]
fn a_spin_takes_its_radians_for_turns() {
    use core::f32::consts::TAU;
    let spun = |degrees: i64| {
        let keys = [("m_nSpinRateDegrees", Value::Int(degrees))];
        let system = Authored::new(1).with("m_Operators", "C_OP_Spin", &keys);
        let sim = system.run(&ControlPoints::default());
        let particles = sim.root().particles();
        particles.rotation()[0] / particles.age()[0]
    };
    assert_close(spun(80), 80_f32.to_radians() * TAU);
    assert_close(spun(-10), -10_f32.to_radians() * TAU);
}

#[test]
fn particles_turn_with_the_point_they_are_tied_to() {
    let turned = |class: &str, keys: Keys<'_>, turn: Quat| {
        let mut points = ControlPoints::default();
        points.set_transform(CpIndex::new(3).unwrap(), Vec3::ZERO, turn);
        let keys: Vec<_> = keys.iter().cloned().chain([("m_nCP", 3.into())]).collect();
        let sim = Authored::new(1)
            .with("m_Operators", class, &keys)
            .run(&points);
        let particles = sim.root().particles();
        [particles.pitch(), particles.yaw(), particles.rotation()].map(|angles| angles[0])
    };
    let level = Quat::from_rotation_z(FRAC_PI_2);
    let yaw = "C_OP_RemapCPOrientationToYaw";
    // From its back on, so that half a turn more is the way the point faces.
    let ahead = turned(yaw, &[("m_flRotOffset", Value::Float(180.))], level);
    assert_close(ahead[1].rem_euclid(TAU), FRAC_PI_2);
    assert_close(turned(yaw, &[], level)[1], FRAC_PI_2 + PI);

    let tilted =
        Quat::from_rotation_z(0.5) * Quat::from_rotation_y(0.3) * Quat::from_rotation_x(0.2);
    let rotations = "C_OP_RemapCPOrientationToRotations";
    let own = turned(rotations, &[], tilted);
    let offset = [("m_vecRotation", vector([0., -90., 45.]))];
    let turned = turned(rotations, &offset, tilted);
    for (axis, (angle, more)) in [(0.3, 0.), (0.5, -FRAC_PI_2), (0.2, PI / 4.)]
        .into_iter()
        .enumerate()
    {
        assert_close(own[axis], angle);
        assert_close(turned[axis], angle + more);
    }
}

/// Troll Warlord's trail lets go of the axe at its end: the newest particles, nearest to it,
/// fade out from the tip.
#[test]
fn the_end_cap_counts_a_trail_from_its_newest_particle_once() {
    let system = Authored::new(6).with(
        "m_Operators",
        "C_OP_RemapParticleCountOnScalarEndCap",
        &[
            ("m_bBackwards", Value::Bool(true)),
            ("m_nInputMax", Value::Int(2)),
            ("m_nFieldOutput", Value::Int(ALPHA_ALTERNATE)),
        ],
    );
    let points = ControlPoints::default();
    let mut sim = system.run(&points);
    assert_eq!(sim.root().particles().alpha2(), &[1.; 6]);
    sim.apply(Action::EndCap);
    for time in [600_000, 700_000] {
        sim.advance(GameTime::from_micros(time), &points).unwrap();
        let expected = [1., 1., 1., 1., 0.5, 0.];
        assert_eq!(sim.root().particles().alpha2(), &expected);
    }
}

#[test]
fn the_end_cap_draws_an_attribute_anew_once() {
    let ramp: Keys<'_> = &[
        ("m_Rate", Value::Float(-100.)),
        ("m_flEndTime", Value::Float(99_999.)),
        ("m_nOpEndCapState", "PARTICLE_ENDCAP_ENDCAP_ON".into()),
    ];
    let drawn = [("m_flOutputMin", 40.into()), ("m_flOutputMax", 40.into())];
    let system = Authored::new(1)
        .with("m_Operators", "C_OP_RampScalarLinearSimple", ramp)
        .with("m_Operators", "C_OP_ReinitializeScalarEndCap", &drawn);
    let points = ControlPoints::default();
    let mut sim = system.run(&points);
    assert_eq!(sim.root().particles().radius(), &[5.]);
    sim.apply(Action::EndCap);
    for (time, radius) in [(600_000, 40.), (700_000, 30.), (800_000, 20.)] {
        sim.advance(GameTime::from_micros(time), &points).unwrap();
        assert_close(sim.root().particles().radius()[0], radius);
    }
}

#[test]
fn a_random_fade_ends_on_a_colour_of_each_particles_own() {
    let system = Authored::new(32).with(
        "m_Operators",
        "C_OP_ColorInterpolateRandom",
        &[
            ("m_ColorFadeMin", vector([51., 0., 0.])),
            ("m_ColorFadeMax", vector([51., 255., 0.])),
            ("m_flFadeEndTime", Value::Float(0.1)),
        ],
    );
    let points = ControlPoints::default();
    let mut sim = system.run(&points);
    let halfway = sim.root().particles().color_rgb().to_vec();
    assert!(halfway.iter().all(|color| (color.x - 0.6).abs() < 1e-4));
    sim.advance(GameTime::from_micros(1_000_000), &points)
        .unwrap();
    let faded = sim.root().particles().color_rgb().to_vec();
    assert!(faded.iter().all(|color| (color.x - 0.2).abs() < 1e-4));
    assert!(faded.iter().all(|color| color.z.abs() < 1e-4));
    let greens: BTreeSet<_> = faded
        .iter()
        .map(|color| (color.y * 1_000.) as i32)
        .collect();
    assert!(greens.len() > 16, "{greens:?}");
    sim.advance(GameTime::from_micros(1_500_000), &points)
        .unwrap();
    assert_eq!(sim.root().particles().color_rgb(), faded);
}

/// The glow of Bex's missile runs from one colour to another over the life of each particle.
#[test]
fn a_blend_of_two_vectors_goes_from_the_first_to_the_second() {
    let vector_at = |point: i64| {
        Value::from(Object::from([
            ("m_nType", Value::from("PVEC_TYPE_CP_VALUE")),
            ("m_nControlPoint", Value::Int(point)),
        ]))
    };
    let age = Object::from([("m_nType", "PF_TYPE_PARTICLE_AGE_NORMALIZED")]);
    let system = Authored::new(1).with(
        "m_Operators",
        "C_OP_SetVectorAttributeToVectorExpression",
        &[
            ("m_nExpression", "VECTOR_EXPRESSION_LERP".into()),
            ("m_nOutputField", Value::Int(6)),
            ("m_vInput1", vector_at(15)),
            ("m_vInput2", vector_at(16)),
            ("m_flLerp", age.into()),
        ],
    );
    let points = points(&[(15, Vec3::X), (16, Vec3::new(0., 0.8, 0.4))]);
    let mut sim = system.start(&points);
    for (seconds, expected) in [
        (1, Vec3::new(0.9, 0.08, 0.04)),
        (5, Vec3::new(0.5, 0.4, 0.2)),
        (9, Vec3::new(0.1, 0.72, 0.36)),
    ] {
        sim.advance(GameTime::from_micros(seconds * 1_000_000), &points)
            .unwrap();
        let color = sim.root().particles().color_rgb()[0];
        assert!(color.abs_diff_eq(expected, 1e-4), "{color} at {seconds} s");
    }
}

/// The ghosts behind Luna's glaive turn with it, by a point that holds how far it has.
#[test]
fn the_mean_of_an_attribute_moves_a_point() {
    let random = Object::from([
        ("m_nType", Value::from("PF_TYPE_RANDOM_UNIFORM")),
        ("m_flRandomMin", Value::Float(10.)),
        ("m_flRandomMax", Value::Float(30.)),
    ]);
    let system = Authored::new(5)
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &[("m_InputValue", random.into())],
        )
        .with(
            "m_PreEmissionOperators",
            "C_OP_RemapAverageScalarValuetoCP",
            &[
                ("m_nField", Value::Int(RADIUS)),
                ("m_flInputMax", Value::Float(100.)),
                ("m_flOutputMax", Value::Float(10.)),
                ("m_nOutControlPointNumber", Value::Int(5)),
                ("m_nOutVectorField", Value::Int(1)),
            ],
        );
    let sim = system.run(&points(&[(5, Vec3::ONE)]));
    let radii = sim.root().particles().radius();
    assert_ne!(radii[0], radii[1]);
    let moved = sim.root().control_points()[CpIndex::new(5).unwrap()].pos;
    assert_close(moved.y, radii.iter().sum::<f32>() / 5. / 10.);
    assert_eq!((moved.x, moved.z), (1., 1.));
}

/// The fountain's shot is over half a second before its parts would start again.
#[test]
fn a_restart_that_comes_after_the_end_is_none() {
    let born = |restart: f64| {
        let due = Value::Float(restart);
        let system = Authored::new(1)
            .with(
                "m_PreEmissionOperators",
                "C_OP_StopAfterCPDuration",
                &[("m_flDuration", Value::Float(1.5))],
            )
            .with(
                "m_Operators",
                "C_OP_RestartAfterDuration",
                &[("m_flDurationMin", due.clone()), ("m_flDurationMax", due)],
            );
        let points = ControlPoints::default();
        let mut sim = system.start(&points);
        for tenth in 1..=40 {
            sim.advance(GameTime::from_micros(tenth * 100_000), &points)
                .unwrap();
        }
        sim.root().particles().emitted()
    };
    assert_eq!(born(2.), 1);
    assert_eq!(born(1.), 2);
}

#[test]
fn a_scalar_maps_onto_another_and_onto_a_colour() {
    let system = Authored::new(1)
        .with(
            "m_Initializers",
            "C_INIT_RemapScalarToVector",
            &[
                ("m_nFieldInput", Value::Int(RADIUS)),
                ("m_flInputMax", Value::Float(10.)),
                ("m_nFieldOutput", Value::Int(6)),
                ("m_vecOutputMax", vector([1., 0.5, 0.])),
            ],
        )
        .with(
            "m_Operators",
            "C_OP_RemapScalar",
            &[
                ("m_nFieldInput", Value::Int(RADIUS)),
                ("m_flInputMin", Value::Float(4.)),
                ("m_flInputMax", Value::Float(8.)),
                ("m_nFieldOutput", Value::Int(SCRATCH)),
                ("m_flOutputMax", Value::Float(2.)),
            ],
        );
    let sim = system.run(&ControlPoints::default());
    let particles = sim.root().particles();
    assert_eq!(particles.radius(), &[5.]);
    assert_eq!(particles.color_rgb(), &[Vec3::new(0.5, 0.25, 0.)]);
    assert_eq!(particles.scratch()[0][0], 0.5);
}

#[test]
fn the_seeds_of_a_sunflower_turn_and_spread_with_their_number() {
    let at = Vec3::new(10., 20., 30.);
    let class = "C_INIT_CreatePhyllotaxis";
    let system = Authored::new(16).with(
        "m_Initializers",
        class,
        &[("m_nControlPointNumber", 1.into())],
    );
    let sim = system.run(&points(&[(1, at)]));
    let particles = sim.root().particles();
    for number in [0, 1, 4, 9] {
        let turn = number as f32 * 137.508_f32.to_radians();
        let seed = Quat::from_rotation_z(turn) * Vec3::X * (number as f32).sqrt() * 15.;
        let found = particles.pos()[number];
        assert!(found.abs_diff_eq(at + seed, 1e-2), "{number}: {found}");
        let grown = 0.25 + (TAU * 0.1 * number as f32).sqrt();
        assert_close(particles.radius()[number], 5. * grown);
    }
}

/// How the game lays particles down a sphere: each a golden angle on and a step lower, from the top
/// to the bottom and then from the top again.
#[test]
fn a_spiral_down_a_sphere_goes_on_with_every_particle_born() {
    let spiral = |keys: Keys<'_>, emitted: Authored| {
        emitted.with("m_Initializers", "C_INIT_CreateSpiralSphere", keys)
    };
    let check = |system: Authored, given: Vec3, steps: usize, born: usize| {
        let at = Vec3::new(10., 20., 30.);
        let sim = system.run(&points(&[(0, at), (1, given)]));
        let found = sim.root().particles().pos();
        assert_eq!(found.len(), born);
        for (number, found) in found.iter().enumerate() {
            let step = (number % (steps + 1)) as f32;
            let height = 1. - (2. * step + 1.) / steps as f32;
            let across = (1. - height * height).max(0.).sqrt();
            let turned = Quat::from_rotation_z(step * 2.399_963_1) * Vec3::X * across;
            let place = at + (turned + Vec3::Z * height) * 200.;
            assert!(
                found.abs_diff_eq(place, 0.05),
                "{number}: {found}, not {place}"
            );
        }
    };
    // One after another, by a density and a radius that a point scales.
    let one_by_one = Authored::new(0).with(
        "m_Emitters",
        "C_OP_ContinuousEmitter",
        &[("m_flEmitRate", Value::Float(20.))],
    );
    let scaled: Keys<'_> = &[
        ("m_nOverrideCP", Value::Int(1)),
        ("m_nDensity", Value::Int(3)),
        ("m_flInitialRadius", Value::Float(2.)),
    ];
    let given = Vec3::new(100., 2., 0.);
    check(spiral(scaled, one_by_one), given, 6, 10);
    // At once, by as many as there are.
    let counted: Keys<'_> = &[
        ("m_bUseParticleCount", Value::Bool(true)),
        ("m_nDensity", Value::Int(1)),
        ("m_flInitialRadius", Value::Float(200.)),
    ];
    check(spiral(counted, Authored::new(16)), given, 16, 16);
}

#[test]
fn a_particle_picks_a_mesh_group_by_the_number_in_its_name() {
    let names = ["default_@3", "default_@7"].map(Value::from);
    let system = Authored::new(32).with(
        "m_Initializers",
        "C_INIT_RandomNamedModelMeshGroup",
        &[
            ("m_bModelFromRenderer", Value::Bool(true)),
            ("m_names", names.into()),
        ],
    );
    let sim = system.run(&ControlPoints::default());
    let groups: BTreeSet<_> = sim.root().particles().sequence().iter().copied().collect();
    assert_eq!(groups.into_iter().collect::<Vec<_>>(), [3, 7]);
}

/// One particle that shows a model, of a system with the constants, whose renderer has the keys.
fn modelled(constants: Keys<'_>, renderer: Keys<'_>) -> Authored {
    let list = Object::from([("m_model", "model.vmdl")]);
    let mut keys = renderer.to_vec();
    keys.push(("m_ModelList", Value::Array(vec![list.into()])));
    let mut system = Authored::new(1).with("m_Renderers", "C_OP_RenderModels", &keys);
    for (key, value) in constants {
        system.0.insert(*key, value.clone());
    }
    system
}

fn model_of(system: &Authored) -> (ModelParts<u32>, Option<Playing>) {
    let samples = drawn(&system.run(&ControlPoints::default()));
    let [
        Sample {
            primitive: Primitive::Model { parts, playing, .. },
            ..
        },
    ] = samples[..]
    else {
        panic!("{samples:?}");
    };
    (parts, playing)
}

/// A simple fade-in is over before it has come to the end: build 7029 gives a particle no more of it
/// from then on, and leaves it a little fainter than it was made. What is not whole casts no shadow.
#[test]
fn a_model_casts_a_shadow_unless_told_not_to_or_still_faded_in() {
    let casts = |renderer: Keys<'_>, fade: Option<Keys<'_>>| {
        let mut system = modelled(&[], renderer);
        if let Some(fade) = fade {
            system = system.with("m_Operators", "C_OP_FadeInSimple", fade);
        }
        let samples = drawn(&system.run(&ControlPoints::default()));
        let Primitive::Model { casts_shadow, .. } = samples[0].primitive else {
            panic!("{samples:?}");
        };
        casts_shadow
    };
    let at_the_end = Value::String("PARTICLE_ENDCAP_ENDCAP_ON".into());
    assert!(casts(&[], None));
    assert!(!casts(&[("m_bDisableShadows", Value::Bool(true))], None));
    assert!(!casts(&[], Some(&[])));
    assert!(casts(&[], Some(&[("m_nFieldOutput", Value::Int(16))])));
    assert!(casts(&[], Some(&[("m_nOpEndCapState", at_the_end)])));
}

/// Razor's cloud takes its colour from the middle of a smoke, 24 times as large, and once took that of
/// all of it with the black around. The air around a Chronosphere was not drawn at all.
#[test]
fn a_card_says_how_large_its_textures_are_and_how_far_it_bends_the_view() {
    let read = |texture: Keys<'_>, renderer: Keys<'_>| {
        let plain = Object::from([("m_hTexture", "smoke.vtex")]);
        let controls = texture.iter().cloned().collect::<Object>();
        let over = Object::from([
            ("m_hTexture", Value::from("smoke.vtex")),
            ("m_TextureControls", controls.into()),
        ]);
        let textures = Value::Array(vec![plain.into(), over.into()]);
        let mut keys = renderer.to_vec();
        keys.push(("m_vecTexturesInput", textures));
        let system = Authored::new(1).with("m_Renderers", "C_OP_RenderSprites", &keys);
        let sim = system.run(&ControlPoints::default());
        let mut read = None;
        let mut see = |zoom, refraction| read = Some((zoom, refraction));
        sim.root().render(|batch| {
            see(batch.renderer.extras.zoom, batch.renderer.extras.refraction);
        });
        read.expect("a card")
    };
    assert_eq!(read(&[], &[]), ([1.0; 2], None));
    let literal = Object::from([
        ("m_nType", Value::from("PF_TYPE_LITERAL")),
        ("m_flLiteralValue", Value::Float(24.0)),
    ]);
    let zoomed = [("m_flZoomScale", literal.into())];
    assert_eq!(read(&zoomed, &[]), ([1.0, 24.0], None));
    let bends = ("m_bRefract", Value::Bool(true));
    let amount = ("m_flRefractAmount", Value::Float(0.0075));
    assert_eq!(read(&[], &[bends.clone(), amount]).1, Some(0.0075));
    assert_eq!(read(&[], &[bends]).1, Some(1.0));
}

/// The shell of a mine's blast wears away as its particle tells its material, and once hid the whole
/// fight for as long as it lived.
#[test]
fn a_particle_tells_the_material_of_its_model_the_numbers_it_holds() {
    const ALPHA: u32 = 0x1527_C91C;
    const OPACITY: u32 = 0x0000_0001;
    let radius = [("m_flConstantRadius", Value::Float(3.0))];
    let variable = |keys: &[(&'static str, Value)]| {
        let name = [("m_strVariable", Value::from("$ALPHA"))];
        let keys = name.iter().chain(keys).cloned();
        let listed = keys.collect::<Object>();
        let told = [("m_MaterialVars", Value::Array(vec![listed.into()]))];
        let samples = drawn(&modelled(&radius, &told).run(&ControlPoints::default()));
        let Primitive::Model { variables, .. } = samples[0].primitive else {
            panic!("{samples:?}");
        };
        assert_eq!(variables.get(OPACITY), None);
        variables.get(ALPHA)
    };
    let of_radius = ("m_nVariableField", Value::Int(RADIUS));
    assert_eq!(variable(std::slice::from_ref(&of_radius)), Some(3.0));
    let scaled = [of_radius, ("m_flScale", Value::Float(1.5))];
    assert_eq!(variable(&scaled), Some(4.5));
    // One that names no attribute reads the first of those an author may use as they like.
    assert_eq!(variable(&[]), Some(0.0));
}

/// A model points its X axis along its particle's normal, or its Z when told to. How build 7029
/// rolls it about that hangs on where the normal points: Huskar's spear flies along X with its blade
/// upright, which lies flat in the model.
#[test]
fn a_model_rolls_about_its_normal_as_build_7029_has_it() {
    let axes = |normal: [f32; 3], renderer: Keys<'_>| {
        let normal = normal.map(|v| Value::Float(v.into()));
        let constant = [("m_ConstantNormal", Value::Array(normal.into()))];
        let samples = drawn(&modelled(&constant, renderer).run(&ControlPoints::default()));
        let Primitive::Model { rotation, .. } = samples[0].primitive else {
            panic!("{samples:?}");
        };
        [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| rotation * axis)
    };
    let assert_axes = |drawn: [Vec3; 3], wanted: [[f32; 3]; 3]| {
        for (axis, wanted) in drawn.into_iter().zip(wanted.map(Vec3::from_array)) {
            assert!(axis.abs_diff_eq(wanted, 1e-3), "{drawn:?} {wanted:?}");
        }
    };
    let ahead = axes([1., 0., 0.], &[]);
    assert_axes(ahead, [[1., 0., 0.], [0., 0., -1.], [0., 1., 0.]]);
    let left = axes([0., 1., 0.], &[]);
    assert_axes(left, [[0., 1., 0.], [1., 0., 0.], [0., 0., -1.]]);
    let slanted = axes([0.6, 0.8, 0.], &[]);
    let [side, up] = [[0.519, -0.389, -0.761], [-0.609, 0.456, -0.649]];
    assert_axes(slanted, [[0.6, 0.8, 0.], side, up]);
    let on_end = axes([0., 0., 1.], &[("m_bOrientZ", Value::Bool(true))]);
    assert_axes(on_end, [[0., 1., 0.], [-1., 0., 0.], [0., 0., 1.]]);
    let as_it_is = axes([1., 0., 0.], &[("m_bIgnoreNormal", Value::Bool(true))]);
    assert_axes(as_it_is, [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]);
}

/// Huskar's spear is the second choice of its body group, the first is empty. Nothing in his
/// missile names either.
#[test]
fn a_model_shows_the_second_choice_of_its_first_body_group_unless_told_otherwise() {
    let (parts, playing) = model_of(&modelled(&[], &[]));
    assert_eq!(
        parts,
        ModelParts::Choice {
            group: 0,
            choice: 1
        }
    );
    assert_eq!(playing, None);
}

/// The boulders of the Dire tower: the sequence number is taken, so another field that nothing
/// writes stands for the group, and each boulder draws which of the shapes it has.
#[test]
fn a_particle_picks_the_choice_a_function_gives_it() {
    let constant = [("m_nConstantSequenceNumber", Value::Int(5))];
    let given = |field: i64| {
        let value = Object::from([
            ("m_nType", Value::from("PF_TYPE_LITERAL")),
            ("m_flLiteralValue", Value::Float(3.9)),
        ]);
        let keys = [
            ("m_InputValue", value.into()),
            ("m_nOutputField", field.into()),
        ];
        modelled(&constant, &[("m_nBodyGroupField", 26.into())]).with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &keys,
        )
    };
    let choice = |choice| ModelParts::Choice { group: 0, choice };
    assert_eq!(model_of(&given(SCRATCH)).0, choice(3));
    // What is written elsewhere is not the choice.
    assert_eq!(model_of(&given(RADIUS)).0, choice(1));
    let group = model_of(&modelled(&constant, &[])).0;
    assert_eq!(
        group,
        ModelParts::Choice {
            group: 5,
            choice: 1
        }
    );
}

/// Most debris counts its shapes by the sequence number. A constant one is no particle's own.
#[test]
fn a_sequence_number_is_a_choice_only_if_a_function_gives_it() {
    let keys = [
        ("m_nBodyGroupField", UNUSED.into()),
        ("m_nSubModelField", SEQUENCE.into()),
    ];
    let system = modelled(&[("m_nConstantSequenceNumber", 4.into())], &keys);
    let choice = |choice| ModelParts::Choice { group: 0, choice };
    assert_eq!(model_of(&system).0, choice(1));
    let drawn = system.with(
        "m_Initializers",
        "C_INIT_RandomSequence",
        &[("m_nSequenceMin", 7.into()), ("m_nSequenceMax", 7.into())],
    );
    assert_eq!(model_of(&drawn).0, choice(7));
}

#[test]
fn a_renderer_may_pick_a_mesh_group_or_a_mask_instead_of_a_choice() {
    let picked = |way: (&'static str, Value)| {
        let named = [
            ("m_bModelFromRenderer", Value::Bool(true)),
            ("m_names", Value::Array(vec!["default_@6".into()])),
        ];
        let system = modelled(&[], &[way, ("m_nSubModelField", SEQUENCE.into())]);
        let class = "C_INIT_RandomNamedModelMeshGroup";
        model_of(&system.with("m_Initializers", class, &named)).0
    };
    let kind = |kind: &'static str| ("m_nSubModelFieldType", Value::from(kind));
    let index = ModelParts::MeshGroup(6);
    assert_eq!(picked(("m_bUseRawMeshGroup", true.into())), index);
    assert_eq!(picked(kind("SUBMODEL_AS_MESHGROUP_INDEX")), index);
    assert_eq!(
        picked(kind("SUBMODEL_AS_MESHGROUP_MASK")),
        ModelParts::Mask(6)
    );
}

/// Skywrath Mage's bird and Weaver's beetle beat their wings in their second animation. The first
/// is the pose they were modelled in.
#[test]
fn a_model_plays_the_animation_its_system_names_for_all() {
    let renderer = [("m_bAnimated", Value::Bool(true))];
    let sequence = |constants: Keys<'_>| {
        let (_, playing) = model_of(&modelled(constants, &renderer));
        playing.unwrap().sequence
    };
    assert_eq!(sequence(&[]), 0);
    assert_eq!(sequence(&[("m_nConstantSequenceNumber1", 1.into())]), 1);
    // The first sequence number is that of a sprite.
    assert_eq!(sequence(&[("m_nConstantSequenceNumber", 1.into())]), 0);
}

/// A thrown weapon is the one its thrower has in the slot, or else the default the renderer
/// lists. The list of a renderer that shows a unit is there for an editor alone: whose shape a
/// marker takes is not for it to say.
#[test]
fn only_a_slots_default_stands_in_for_the_model_of_a_point() {
    let shown = |slot: Option<&str>, holds: Option<ControlPoint>| {
        let list = Object::from([("m_model", "default.vmdl")]);
        let input = Object::from([
            ("m_nType", Value::from("PM_TYPE_CONTROL_POINT")),
            ("m_nControlPoint", Value::Int(9)),
        ]);
        let keys: Vec<_> = [
            ("m_modelInput", input.into()),
            ("m_ModelList", Value::Array(vec![list.into()])),
        ]
        .into_iter()
        .chain(slot.map(|slot| ("m_EconSlotName", slot.into())))
        .collect();
        let system = Authored::new(1).with("m_Renderers", "C_OP_RenderModels", &keys);
        let mut points = ControlPoints::default();
        if let Some(point) = holds {
            points.set(CpIndex::new(9).unwrap(), point);
        }
        let mut shown = Vec::new();
        system.run(&points).root().render(|batch| {
            shown.extend(batch.samples().filter_map(|sample| match sample.primitive {
                Primitive::Model { asset, .. } => Some(asset.get() as u8),
                _ => None,
            }));
        });
        shown
    };
    let id = |name: u8| AssetId::new(name.into()).unwrap();
    let unit = ControlPoint {
        model: Some(id(b'u')),
        equipment: Some([("weapon".into(), id(b'w'))].into()),
        ..ControlPoint::default()
    };
    assert_eq!(shown(Some("weapon"), None), b"d");
    assert_eq!(shown(Some("weapon"), Some(ControlPoint::default())), b"d");
    assert_eq!(shown(Some("weapon"), Some(unit.clone())), b"w");
    assert_eq!(shown(Some("shoulder"), Some(unit.clone())), b"d");
    assert_eq!(shown(None, None), b"");
    assert_eq!(shown(None, Some(ControlPoint::default())), b"");
    assert_eq!(shown(None, Some(unit)), b"u");
}

/// What the only renderer of a system draws.
fn drawn(sim: &CpuParticleSim) -> Vec<Sample> {
    let mut samples = Vec::new();
    sim.root().render(|batch| samples.extend(batch.samples()));
    samples
}

fn flying_at(speed: f64) -> Authored {
    let along = [
        ("m_LocalCoordinateSystemSpeedMin", vector([speed, 0., 0.])),
        ("m_LocalCoordinateSystemSpeedMax", vector([speed, 0., 0.])),
    ];
    Authored::new(1).with("m_Initializers", "C_INIT_CreateWithinSphere", &along)
}

/// A light reaches as far as its particle's radius and is as strong as its alpha, each times a scale
/// of the renderer's, and keeps to a quarter of its reach before it fades.
#[test]
fn a_light_takes_its_reach_and_its_strength_from_its_particle() {
    let half = ("m_InputValue", Value::Float(0.5));
    let light = |keys: Keys<'_>| {
        let system = Authored::new(1)
            .with(
                "m_Initializers",
                "C_INIT_InitFloat",
                &[half.clone(), ("m_nOutputField", ALPHA_ALTERNATE.into())],
            )
            .with("m_Renderers", "C_OP_RenderDeferredLight", keys);
        let [sample] = drawn(&system.run(&ControlPoints::default()))[..] else {
            panic!("a light a particle");
        };
        let Primitive::Light { start_falloff } = sample.primitive else {
            panic!("{sample:?}");
        };
        [sample.radius, sample.alpha, start_falloff]
    };
    assert_eq!(light(&[]), [5., 0.5, 0.25]);
    let scaled = [
        ("m_flRadiusScale", Value::Float(7.)),
        ("m_flAlphaScale", Value::Float(15.)),
        ("m_flStartFalloff", Value::Float(0.)),
    ];
    assert_eq!(light(&scaled), [35., 7.5, 0.]);
}

/// Build 7029 keeps a light for each number a particle has, and gives them numbers only where
/// something asks for them, as what is random does. A trail of alike particles has one light, which
/// stays with the eldest and fades with it.
#[test]
fn particles_that_nothing_tells_apart_share_the_light_of_the_eldest() {
    let lights = |lifetime: Value| {
        let lifetime = [("m_InputValue", lifetime), ("m_nOutputField", 1.into())];
        let system = Authored::new(4)
            .with("m_Initializers", "C_INIT_InitFloat", &lifetime)
            .with("m_Renderers", "C_OP_RenderDeferredLight", &[]);
        let samples = drawn(&system.run(&ControlPoints::default()));
        samples.iter().map(|light| light.birth).collect::<Vec<_>>()
    };
    let between = Object::from([
        ("m_nType", Value::from("PF_TYPE_RANDOM_UNIFORM")),
        ("m_flRandomMin", Value::Float(1.)),
        ("m_flRandomMax", Value::Float(2.)),
    ]);
    assert_eq!(lights(Value::Float(1.)), [0]);
    assert_eq!(lights(between.into()), [0, 1, 2, 3]);
}

/// The game keeps the speed of a particle as the way it came in the step before, which it takes
/// to be a twentieth of a second at first. A blade or a spike that never moves shows that way.
#[test]
fn a_streak_that_never_moves_is_as_long_as_its_speed_made_it() {
    let streak: Keys<'_> = &[("m_bIgnoreDT", true.into())];
    let length = (
        "m_InputValue",
        Object::from([
            ("m_nType", Value::from("PF_TYPE_LITERAL")),
            ("m_flLiteralValue", Value::Float(2.)),
        ])
        .into(),
    );
    let system = flying_at(200.)
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &[length, ("m_nOutputField", 10.into())],
        )
        .with("m_Renderers", "C_OP_RenderTrails", streak);
    let samples = drawn(&system.run(&points(&[])));
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].position, Vec3::ZERO);
    let Primitive::Trail { tail, .. } = samples[0].primitive else {
        panic!("{samples:?}");
    };
    assert!((tail - Vec3::NEG_X * 20.).length() < 1e-3, "{tail}");
}

/// The beam of a ping is one particle that is thrown and then held to the ground.
#[test]
fn a_streak_that_is_held_in_place_points_the_way_it_was_thrown() {
    let streak: Keys<'_> = &[("m_bIgnoreDT", true.into())];
    let system = flying_at(200.)
        .with("m_Operators", "C_OP_PositionLock", &[])
        .with("m_Renderers", "C_OP_RenderTrails", streak);
    let samples = drawn(&system.run(&points(&[])));
    assert_eq!(samples.len(), 1);
    let Primitive::Trail { tail, .. } = samples[0].primitive else {
        panic!("{samples:?}");
    };
    let way = (samples[0].position - tail).normalize();
    assert!((way - Vec3::X).length() < 1e-3, "{way}");
}

/// The beam of a ping reaches its sign long before the time its length takes to grow is over.
#[test]
fn a_streak_longer_than_its_bound_is_whole_before_it_has_grown() {
    let reach = |length: f64| {
        let system = flying_at(200.).with(
            "m_Renderers",
            "C_OP_RenderTrails",
            &[
                ("m_bIgnoreDT", true.into()),
                ("m_flLengthFadeInTime", Value::Float(1.)),
                ("m_flLengthScale", Value::Float(length)),
                ("m_flMaxLength", Value::Float(8.)),
            ],
        );
        let samples = drawn(&system.run(&points(&[])));
        let Primitive::Trail { tail, .. } = samples[0].primitive else {
            panic!("{samples:?}");
        };
        (samples[0].position - tail).length()
    };
    // Twenty units and ten at full length, and half a second is half of the growth.
    assert_close(reach(20.), 8.);
    assert_close(reach(10.), 5.);
}

/// A ping shows whole from its first frame.
#[test]
fn an_effect_with_a_head_start_begins_as_old_as_that() {
    let mut system = flying_at(200.).with("m_Operators", "C_OP_BasicMovement", &[]);
    let begun = |system: &Authored| {
        let mut sim = system.start(&points(&[]));
        sim.advance(GameTime::from_micros(0), &points(&[])).unwrap();
        sim.root().particles().pos()[0].x
    };
    assert_close(begun(&system), 0.);
    system.0.insert("m_flPreSimulationTime", Value::Float(0.5));
    assert_close(begun(&system), 100.);
}

/// Troll Warlord's axe bursts into spokes, from the point it hit to a ring around it.
#[test]
fn a_streak_starts_where_a_point_tells_it_the_particle_was() {
    let system = flying_at(200.)
        .with(
            "m_Initializers",
            "C_INIT_RemapCPtoVector",
            &[
                ("m_nCPInput", 3.into()),
                ("m_nFieldOutput", 2.into()),
                ("m_vInputMax", vector([100., 100., 100.])),
                ("m_vOutputMax", vector([100., 100., 100.])),
            ],
        )
        .with("m_Renderers", "C_OP_RenderTrails", &[]);
    let sim = system.run(&points(&[(3, Vec3::Y * 40.)]));
    assert_eq!(sim.root().particles().prev_pos(), &[Vec3::Y * 40.]);
    assert_eq!(drawn(&sim).len(), 1);
}

/// The flash of Huskar's spear gives its texture no length at all.
#[test]
fn a_rope_whose_texture_has_no_length_still_shows() {
    let rope = |length: f64| {
        let system = Authored::new(3).with(
            "m_Renderers",
            "C_OP_RenderRopes",
            &[("m_flTextureVWorldSize", Value::Float(length))],
        );
        drawn(&system.run(&points(&[]))).len()
    };
    assert_eq!([rope(10.), rope(0.)], [3, 3]);
}

/// Old trails still follow a point that no game code sets any more. In the game it stays where
/// it is. Here the trail waits for it, unless all there will ever be is known to be set.
#[test]
fn a_function_waits_for_a_point_until_all_of_them_are_set() {
    let system = Authored::new(1).with(
        "m_Initializers",
        "C_INIT_InheritVelocity",
        &[("m_nControlPointNumber", 5.into())],
    );
    let mut set = points(&[]);
    assert_eq!(system.run(&set).root().particles().len(), 0);
    set.complete();
    let sim = system.run(&set);
    assert_eq!(sim.root().particles().vel(), &[Vec3::ZERO]);
}

/// A side of the box around a camp of neutrals, from `bounding_area_view_a.vpcf`. Its colour goes
/// through as it is, so the point has parts of one and not of 255.
#[test]
fn a_side_of_a_box_runs_between_two_points_in_the_colour_of_a_third() {
    let path = Object::from([("m_nStartControlPointNumber", Value::Int(1))]);
    let whole = vector([255., 255., 255.]);
    let system = Authored::new(3)
        .with(
            "m_Initializers",
            "C_INIT_CreateSequentialPath",
            &[
                ("m_flNumToAssign", Value::Float(3.)),
                ("m_PathParams", path.into()),
            ],
        )
        .with(
            "m_Operators",
            "C_OP_RemapCPtoVector",
            &[
                ("m_nCPInput", Value::Int(15)),
                ("m_nFieldOutput", Value::Int(6)),
                ("m_vInputMax", whole.clone()),
                ("m_vOutputMax", whole),
            ],
        );
    let yellow = Vec3::new(1., 1., 0.);
    let sim = system.run(&points(&[(1, Vec3::new(100., 0., 0.)), (15, yellow)]));
    let particles = sim.root().particles();
    assert_eq!(
        particles.pos().iter().map(|at| at.x).collect::<Vec<_>>(),
        [100., 50., 0.]
    );
    assert_eq!(particles.color_rgb(), &[yellow; 3]);
}

/// The body of the preview of a dragged cast, `range_finder_cone_body.vpcf`, goes from one point to
/// another, also once they move, and is as wide at each as a component of a third.
#[test]
fn a_way_between_two_points_is_as_wide_as_a_third_says_and_goes_with_them() {
    let ends = [
        ("m_nStartControlPointNumber", Value::Int(1)),
        ("m_nEndControlPointNumber", Value::Int(2)),
    ];
    let end = |cp| Value::from(Object::from([("m_nControlPoint", Value::Int(cp))]));
    let scaled = Value::from("PARTICLE_SET_SCALE_INITIAL_VALUE");
    let system = Authored::new(3)
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &[("m_InputValue", Value::Float(0.5))],
        )
        .with(
            "m_Operators",
            "C_OP_MaintainSequentialPath",
            &[
                ("m_flTolerance", Value::Float(2.)),
                ("m_flNumToAssign", Value::Float(3.)),
                ("m_PathParams", Object::from(ends).into()),
            ],
        )
        .with(
            "m_Operators",
            "C_OP_PercentageBetweenTransformLerpCPs",
            &[
                ("m_bRadialCheck", Value::Bool(false)),
                ("m_nOutputStartCP", Value::Int(3)),
                ("m_nOutputStartField", Value::Int(1)),
                ("m_nOutputEndCP", Value::Int(3)),
                ("m_nSetMethod", scaled),
                ("m_TransformStart", end(1)),
                ("m_TransformEnd", end(2)),
            ],
        );
    let widths = (3, Vec3::new(200., 100., 0.));
    let place = |along: f32| {
        let set = points(&[(1, Vec3::Y * 10.), (2, Vec3::Y * along), widths]);
        let sim = system.run(&set);
        let particles = sim.root().particles();
        let at = particles.pos().iter().map(|at| at.y).collect::<Vec<_>>();
        (at, particles.radius().to_vec())
    };
    assert_eq!(place(110.), (vec![10., 60., 110.], vec![50., 75., 100.]));
    assert_eq!(place(210.), (vec![10., 110., 210.], vec![50., 75., 100.]));
}

/// A strength that is all or nothing holds a function to a range of what a point has.
#[test]
fn a_function_runs_only_while_a_point_is_within_its_notch() {
    let Value::Object(mut strength) = component(16) else {
        unreachable!()
    };
    strength.insert("m_nMapType", "PF_MAP_TYPE_NOTCHED");
    strength.insert("m_flNotchedRangeMin", Value::Float(2.));
    strength.insert("m_flNotchedRangeMax", Value::Float(4.));
    strength.insert("m_flNotchedOutputInside", Value::Float(1.));
    strength.insert("m_flNotchedOutputOutside", Value::Float(0.));
    let system = Authored::new(1).with(
        "m_Initializers",
        "C_INIT_InitFloat",
        &[
            ("m_nOutputField", Value::Int(RADIUS)),
            ("m_InputValue", Value::Float(7.)),
            ("m_flOpStrength", strength.into()),
        ],
    );
    for (value, expected) in [(1., 5.), (2., 7.), (3., 7.), (4.5, 5.)] {
        let sim = system.run(&points(&[(16, Vec3::X * value)]));
        assert_close(sim.root().particles().radius()[0], expected);
    }
}

/// The engine takes the way a point faces from the offset, but adds it in systems from before it
/// had a choice of the angle, and half a turn more in the oldest.
#[test]
fn a_particle_is_turned_by_the_way_a_point_faces() {
    let system = Authored::new(1).with(
        "m_Initializers",
        "C_INIT_RemapInitialCPDirectionToRotation",
        &[
            ("m_nCP", Value::Int(3)),
            ("m_flOffsetRot", Value::Float(90.)),
        ],
    );
    let mut points = ControlPoints::default();
    let turn = Quat::from_rotation_z(0.25);
    points.set_transform(CpIndex::new(3).unwrap(), Vec3::ONE, turn);
    for (version, expected) in [
        (12, FRAC_PI_2 - 0.25),
        (6, FRAC_PI_2 + 0.25),
        (3, FRAC_PI_2 + 0.25 + PI),
    ] {
        let mut system = system.clone();
        system.0.insert("m_nBehaviorVersion", Value::Int(version));
        assert_close(system.run(&points).root().particles().yaw()[0], expected);
    }
}

fn attribute(field: i64) -> Value {
    Object::from([
        ("m_nType", Value::from("PF_TYPE_PARTICLE_FLOAT")),
        ("m_nScalarAttribute", Value::Int(field)),
    ])
    .into()
}

fn position() -> Value {
    Object::from([
        ("m_nType", Value::from("PVEC_TYPE_PARTICLE_VECTOR")),
        ("m_nVectorAttribute", Value::Int(0)),
    ])
    .into()
}

fn place(point: i64) -> Value {
    Object::from([
        ("m_nType", Value::from("PVEC_TYPE_CP_VALUE")),
        ("m_nControlPoint", Value::Int(point)),
    ])
    .into()
}

#[test]
fn a_number_is_what_two_others_come_to() {
    for (expression, expected) in [
        (None, 8.),
        (Some("SCALAR_EXPRESSION_SUBTRACT"), 2.),
        (Some("SCALAR_EXPRESSION_MUL"), 15.),
        (Some("SCALAR_EXPRESSION_MAX"), 5.),
    ] {
        let mut keys = vec![
            ("m_nOutputField", Value::Int(SCRATCH)),
            ("m_flInput1", attribute(RADIUS)),
            ("m_flInput2", component(16)),
        ];
        keys.extend(expression.map(|name| ("m_nExpression", name.into())));
        let points = points(&[(16, Vec3::X * 3.)]);
        for (list, class) in [
            ("m_Initializers", "C_INIT_SetAttributeToScalarExpression"),
            ("m_Operators", "C_OP_SetAttributeToScalarExpression"),
        ] {
            let sim = Authored::new(1).with(list, class, &keys).run(&points);
            assert_close(sim.root().particles().scratch()[0][0], expected);
        }
    }
}

#[test]
fn a_vector_is_what_two_others_come_to_and_its_length_a_number() {
    let points = points(&[(0, Vec3::new(3., 0., 0.)), (16, Vec3::new(0., 4., 0.))]);
    let away: Keys<'_> = &[
        ("m_nExpression", "VECTOR_EXPRESSION_SUBTRACT".into()),
        ("m_nOutputField", Value::Int(21)),
        ("m_vInput1", position()),
        ("m_vInput2", place(16)),
        ("m_bNormalizedOutput", Value::Bool(true)),
    ];
    let distance: Keys<'_> = &[
        ("m_nExpression", "VECTOR_FLOAT_EXPRESSION_DISTANCE".into()),
        ("m_nOutputField", Value::Int(SCRATCH)),
        ("m_vInput1", position()),
        ("m_vInput2", place(16)),
    ];
    let sim = Authored::new(1)
        .with(
            "m_Initializers",
            "C_INIT_SetVectorAttributeToVectorExpression",
            away,
        )
        .with(
            "m_Operators",
            "C_OP_SetFloatAttributeToVectorExpression",
            distance,
        )
        .run(&points);
    let normal = sim.root().particles().normal()[0];
    assert!(
        normal.abs_diff_eq(Vec3::new(0.6, -0.8, 0.), 1e-5),
        "{normal}"
    );
    assert_close(sim.root().particles().scratch()[0][0], 5.);
}

/// The engine's cycle goes there and back within its time. One that does not repeat only goes.
#[test]
fn a_cycle_goes_there_and_back() {
    let keys = |once: bool| {
        Authored::new(1).with(
            "m_Operators",
            "C_OP_CycleScalar",
            &[
                ("m_nDestField", Value::Int(SCRATCH)),
                ("m_flStartValue", Value::Float(1.)),
                ("m_flEndValue", Value::Float(3.)),
                ("m_flCycleTime", Value::Float(4.)),
                ("m_bDoNotRepeatCycle", Value::Bool(once)),
            ],
        )
    };
    for (once, expected) in [(false, [2., 3., 2., 2.]), (true, [1.5, 2., 2.5, 3.])] {
        let mut sim = keys(once).start(&ControlPoints::default());
        for (second, expected) in [1, 2, 3, 5].into_iter().zip(expected) {
            sim.advance(
                GameTime::from_micros(second * 1_000_000),
                &ControlPoints::default(),
            )
            .unwrap();
            assert_close(sim.root().particles().scratch()[0][0], expected);
        }
    }
}

#[test]
fn a_colour_goes_with_the_way_between_two_points() {
    let system = Authored::new(1).with(
        "m_Operators",
        "C_OP_PercentageBetweenCPsVector",
        &[
            ("m_nStartCP", Value::Int(1)),
            ("m_nEndCP", Value::Int(2)),
            ("m_vecOutputMin", vector([1., 0., 0.])),
            ("m_vecOutputMax", vector([0., 0., 1.])),
        ],
    );
    let points = points(&[(0, Vec3::X * 25.), (1, Vec3::ZERO), (2, Vec3::X * 100.)]);
    let color = system.run(&points).root().particles().color_rgb()[0];
    assert!(
        color.abs_diff_eq(Vec3::new(0.75, 0., 0.25), 1e-5),
        "{color}"
    );
}

#[test]
fn a_plane_culls_what_is_further_behind_it_than_its_offset() {
    let system = Authored::new(1).with(
        "m_Operators",
        "C_OP_PlaneCull",
        &[
            ("m_nPlaneControlPoint", Value::Int(6)),
            ("m_flPlaneOffset", Value::Float(16.)),
        ],
    );
    for (height, left) in [(1., 1), (-15., 1), (-17., 0)] {
        let sim = system.run(&points(&[(0, Vec3::Z * height), (6, Vec3::ZERO)]));
        assert_eq!(sim.root().particles().len(), left, "{height}");
    }
}

#[test]
fn a_particle_flies_at_the_velocity_its_point_holds() {
    let system = Authored::new(1)
        .with(
            "m_Operators",
            "C_OP_RemapTransformToVelocity",
            &[(
                "m_TransformInput",
                Object::from([("m_nControlPoint", Value::Int(1))]).into(),
            )],
        )
        .with("m_Operators", "C_OP_BasicMovement", &[]);
    let sim = system.run(&points(&[(0, Vec3::ZERO), (1, Vec3::X * 1200.)]));
    let particles = sim.root().particles();
    let expected = Vec3::X * 1200. * particles.age()[0];
    assert!(expected.x > 0.);
    assert!(particles.pos()[0].abs_diff_eq(expected, 1e-2));
}

/// Particles that burst every way from one place.
fn burst(particles: i64) -> Authored {
    Authored::new(particles)
        .with(
            "m_Initializers",
            "C_INIT_CreateWithinSphere",
            &[
                ("m_fSpeedMin", Value::Float(50.)),
                ("m_fSpeedMax", Value::Float(150.)),
            ],
        )
        .with("m_Operators", "C_OP_BasicMovement", &[])
}

#[test]
fn a_flock_goes_one_way_at_one_speed() {
    let system = burst(8).with(
        "m_Operators",
        "C_OP_VelocityMatchingForce",
        &[
            ("m_flDirScale", Value::Float(1.)),
            ("m_flSpdScale", Value::Float(1.)),
        ],
    );
    let sim = system.run(&points(&[(0, Vec3::ZERO)]));
    let particles = sim.root().particles();
    let [first, others @ ..] = particles.vel() else {
        panic!("no particles");
    };
    assert!((50.0..150.).contains(&first.length()), "{first}");
    assert!(others.iter().all(|own| own.abs_diff_eq(*first, 0.01)));
    assert!(
        particles
            .pos()
            .iter()
            .all(|own| own.abs_diff_eq(*first * 0.5, 0.01))
    );
}

#[test]
fn a_particle_is_dragged_the_more_the_nearer_it_is_to_a_plane() {
    let slowed = |plane: f32| {
        let system = burst(1).with(
            "m_Operators",
            "C_OP_DragRelativeToPlane",
            &[
                ("m_nControlPointNumber", Value::Int(2)),
                ("m_vecPlaneNormal", vector([0., 0., -1.])),
                ("m_flDragAtPlane", Value::Float(0.5)),
                ("m_flFalloff", Value::Float(1_000.)),
                ("m_bDirectional", Value::Bool(true)),
            ],
        );
        let points = points(&[(0, Vec3::ZERO), (2, Vec3::Z * plane)]);
        let start = system.start(&points).root().particles().vel()[0];
        let end = system.run(&points).root().particles().vel()[0];
        end.length() / start.length()
    };
    assert!((slowed(500.) - 0.5).abs() < 1e-3, "{}", slowed(500.));
    let halfway = slowed(-500.);
    assert!((0.7..0.8).contains(&halfway), "{halfway}");
    assert_eq!(slowed(-2_000.), 1.);
}

#[test]
fn the_attribute_that_stands_for_none_is_read_as_zero_and_never_written() {
    let none = 19;
    let system = Authored::new(1)
        .with(
            "m_Operators",
            "C_OP_RemapScalar",
            &[
                ("m_nFieldInput", Value::Int(none)),
                ("m_nFieldOutput", Value::Int(3)),
                ("m_flOutputMin", Value::Float(7.)),
                ("m_flOutputMax", Value::Float(9.)),
            ],
        )
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &[
                ("m_nOutputField", Value::Int(none)),
                ("m_InputValue", Value::Float(5.)),
            ],
        );
    let sim = system.run(&points(&[(0, Vec3::ZERO)]));
    assert_eq!(sim.root().particles().radius(), &[7.]);
}

#[test]
fn a_particle_is_as_large_as_the_object_of_its_point_is_drawn() {
    let system = Authored::new(1).with(
        "m_Initializers",
        "C_INIT_RadiusFromCPObject",
        &[("m_nControlPoint", Value::Int(7))],
    );
    let radius = |scale| {
        let mut points = points(&[(0, Vec3::ZERO), (7, Vec3::ZERO)]);
        points.set_object_scale(CpIndex::new(7).unwrap(), scale);
        system.run(&points).root().particles().radius()[0]
    };
    assert_eq!(radius(Some(1.25)), 1.25);
    assert_eq!(radius(None), 1.);
}

#[test]
fn a_particle_taken_from_where_it_was_born_was_there_before() {
    let moved = |previous_too: bool| {
        let system = Authored::new(1).with(
            "m_Initializers",
            "C_INIT_InitVec",
            &[
                ("m_nOutputField", Value::Int(0)),
                ("m_InputValue", vector([0., 0., -3.])),
                ("m_bWritePreviousPosition", Value::Bool(previous_too)),
            ],
        );
        let sim = system.run(&points(&[(0, Vec3::X)]));
        let particles = sim.root().particles();
        (particles.pos()[0], particles.prev_pos()[0])
    };
    let below = Vec3::Z * -3.;
    assert_eq!(moved(false), (below, Vec3::X));
    assert_eq!(moved(true), (below, below));
}

#[test]
fn a_point_holds_the_particle_that_is_pinned_to_it() {
    let system = Authored::new(3).with(
        "m_Operators",
        "C_OP_PinParticleToCP",
        &[
            ("m_nControlPointNumber", Value::Int(5)),
            ("m_nParticleSelection", "PARTICLE_SELECTION_LAST".into()),
            ("m_vecOffset", vector([0., 0., 2.])),
        ],
    );
    let sim = system.run(&points(&[(0, Vec3::ZERO), (5, Vec3::X * 9.)]));
    let expected = [Vec3::ZERO, Vec3::ZERO, Vec3::new(9., 0., 2.)];
    assert_eq!(sim.root().particles().pos(), &expected);
}

#[test]
fn a_scattered_point_stays_where_it_was_drawn() {
    let system = Authored::new(1)
        .with(
            "m_PreEmissionOperators",
            "C_OP_SetRandomControlPointPosition",
            &[
                ("m_nCP1", Value::Int(4)),
                ("m_vecCPMinPos", vector([1., 1., 1.])),
                ("m_vecCPMaxPos", vector([5., 5., 5.])),
            ],
        )
        .with(
            "m_Operators",
            "C_OP_SetVec",
            &[
                ("m_nOutputField", Value::Int(0)),
                ("m_InputValue", place(4)),
            ],
        );
    let points = points(&[(0, Vec3::X * 100.)]);
    let mut sim = system.start(&points);
    let mut seen = Vec::new();
    for second in 1..4 {
        sim.advance(GameTime::from_micros(second * 1_000_000), &points)
            .unwrap();
        seen.push(sim.root().particles().pos()[0]);
    }
    let offset = seen[0] - Vec3::X * 100.;
    assert!(offset.cmpge(Vec3::ONE).all() && offset.cmple(Vec3::splat(5.)).all());
    assert_eq!(seen, [seen[0]; 3]);
}

/// The reader has no such input, so a function of its own puts the speed at a point.
#[test]
fn what_a_function_reads_of_the_speed_of_a_point_is_its_speed() {
    let speed = Object::from([
        ("m_nType", Value::from("PF_TYPE_CONTROL_POINT_SPEED")),
        ("m_nControlPoint", Value::Int(1)),
        ("m_nMapType", "PF_MAP_TYPE_MULT".into()),
        ("m_flMultFactor", Value::Float(0.5)),
    ]);
    let system = Authored::new(1).with(
        "m_Operators",
        "C_OP_SetFloat",
        &[
            ("m_nOutputField", Value::Int(RADIUS)),
            ("m_InputValue", speed.into()),
        ],
    );
    let mut points = ControlPoints::default();
    let moving = ControlPoint {
        entity_velocity: Vec3::new(30., 40., 0.),
        ..ControlPoint::default()
    };
    points.set(CpIndex::new(1).unwrap(), moving);
    let mut sim = system.run(&points);
    sim.advance(GameTime::from_micros(600_000), &points)
        .unwrap();
    let radius = sim.root().particles().radius()[0];
    assert!((radius - 25.).abs() < 1e-2, "{radius}");
}

#[test]
fn particles_start_at_one_point_after_another() {
    let system = Authored::new(5).with(
        "m_Initializers",
        "C_INIT_CreateFromCPs",
        &[("m_nMinCP", Value::Int(2)), ("m_nMaxCP", Value::Int(4))],
    );
    let three = [2, 3, 4].map(|point| (point, Vec3::X * point as f32));
    let sim = system.run(&points(&three));
    let along = sim.root().particles().pos().iter().map(|place| place.x);
    assert_eq!(along.collect::<Vec<_>>(), [2., 3., 4., 2., 3.]);
}

/// A sweep that struck two has a splash on each of them, of the sixteen it has points for.
#[test]
fn particles_start_only_at_as_many_points_as_a_point_counts() {
    let count = Object::from([
        ("m_nType", Value::from("PF_TYPE_CONTROL_POINT_COMPONENT")),
        ("m_nControlPoint", 1.into()),
        ("m_nVectorComponent", 2.into()),
    ]);
    let system = Authored::new(5).with(
        "m_Initializers",
        "C_INIT_CreateFromCPs",
        &[
            ("m_nMinCP", Value::Int(2)),
            ("m_nMaxCP", Value::Int(17)),
            ("m_nDynamicCPCount", count.into()),
        ],
    );
    let struck = [(1, Vec3::splat(2.)), (2, Vec3::X * 2.), (3, Vec3::X * 3.)];
    let sim = system.run(&points(&struck));
    let along = sim.root().particles().pos().iter().map(|place| place.x);
    assert_eq!(along.collect::<Vec<_>>(), [2., 3., 2., 3., 2.]);
}

/// What a function of one kind does that only the editor of Valve runs, beside one that only the game
/// runs.
#[test]
fn what_only_the_editor_runs_does_nothing() {
    let only_in = |place: &str| {
        (
            "m_nToolsState",
            Value::from(format!("PARTICLE_TOOLS_STATE_{place}")),
        )
    };
    let radius = |to: f64, place: &str| {
        let keys = [
            ("m_nOutputField", Value::Int(RADIUS)),
            ("m_InputValue", Value::Float(to)),
            only_in(place),
        ];
        keys.to_vec()
    };
    let many = [("m_nParticlesToEmit", Value::Int(7)), only_in("TOOLS_ONLY")];
    let preview = [
        ("m_nCP1", Value::Int(0)),
        ("m_vecCP1Pos", vector([9., 9., 9.])),
        only_in("TOOLS_ONLY"),
    ];
    let system = Authored::new(2)
        .with("m_Emitters", "C_OP_InstantaneousEmitter", &many)
        .with(
            "m_PreEmissionOperators",
            "C_OP_SetSingleControlPointPosition",
            &preview,
        )
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &radius(3., "GAME_ONLY"),
        )
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &radius(50., "TOOLS_ONLY"),
        )
        .with("m_Operators", "C_OP_SetFloat", &radius(80., "TOOLS_ONLY"))
        .with("m_Renderers", "C_OP_RenderDeferredLight", &[])
        .with(
            "m_Renderers",
            "C_OP_RenderDeferredLight",
            &[only_in("TOOLS_ONLY")],
        );
    let sim = system.run(&points(&[(0, Vec3::X)]));
    assert_eq!(sim.root().particles().radius(), &[3., 3.]);
    assert_eq!(sim.root().particles().pos(), &[Vec3::X, Vec3::X]);
    // They share one light, and only one of the renderers draws it.
    assert_eq!(drawn(&sim).len(), 1);
}

/// Ground that rises to the east by one for each two.
#[derive(Debug)]
struct Slope;

impl Slope {
    const UP: Vec3 = Vec3::new(-1., 0., 2.);

    fn under(place: Vec3) -> f32 {
        place.x / 2.
    }
}

impl Terrain for Slope {
    fn trace(&self, start: Vec3, end: Vec3) -> Trace {
        let [above, below] = [start, end].map(|place| place.z - Self::under(place));
        if above < 0. || below > 0. {
            return Trace::Miss;
        }
        Trace::Hit {
            position: start.lerp(end, above / (above - below)),
            normal: Self::UP.normalize(),
        }
    }
}

/// The trail of an arrow is born 120 above the ground. Where that slopes its particles look along
/// the normal, and still are straight above: the game takes the offset back along its trace.
#[test]
fn a_particle_is_born_straight_above_ground_that_slopes() {
    let system = Authored::new(1).with(
        "m_Initializers",
        "C_INIT_PositionPlaceOnGround",
        &[
            ("m_flOffset", Value::Float(120.)),
            ("m_bSetNormal", Value::Bool(true)),
        ],
    );
    let mut points = points(&[(0, Vec3::new(40., 0., 60.))]);
    points.set_terrain(Arc::new(Slope));
    let sim = system.run(&points);
    let [place] = sim.root().particles().pos() else {
        panic!("one particle");
    };
    assert!(place.distance(Vec3::new(40., 0., 140.)) < 1e-2, "{place}");
    let [normal] = sim.root().particles().normal() else {
        panic!("one particle");
    };
    assert!(normal.distance(Slope::UP.normalize()) < 1e-4, "{normal}");
}

/// Rain falls all over a circle, and splashes where it comes down. The splashes ask their parent
/// for those places: without them they would all be in the middle.
#[test]
fn what_splashes_is_born_where_the_drops_of_its_parent_come_down() {
    let drops = Authored::new(24)
        .with(
            "m_Initializers",
            "C_INIT_CreateWithinSphere",
            &[("m_fRadiusMax", Value::Float(200.))],
        )
        .with(
            "m_Initializers",
            "C_INIT_InitialVelocityNoise",
            &[
                ("m_vecOutputMin", vector([0., 0., -500.])),
                ("m_vecOutputMax", vector([0., 0., -500.])),
            ],
        )
        .with(
            "m_Initializers",
            "C_INIT_LifespanFromVelocity",
            &[("m_flMaxTraceLength", Value::Float(1024.))],
        );
    let splashes = Authored::new(24).with("m_Initializers", "C_INIT_CreateFromPlaneCache", &[]);
    let mut points = points(&[(0, Vec3::Z * 400.)]);
    points.set_terrain(Arc::new(Slope));
    let sim = half_a_second_of(&Family::new(drops, splashes), &points);
    let drops = sim.root().particles().pos();
    let landings: Vec<_> = drops
        .iter()
        .map(|at| at.with_z(Slope::under(*at)))
        .collect();
    let [child] = sim.root().children() else {
        panic!("one system below it");
    };
    let splashes = child.particles().pos();
    assert_eq!(splashes.len(), 24);
    let is_one_of = |place: &Vec3| landings.iter().any(|at| at.distance(*place) < 0.1);
    assert!(
        splashes.iter().all(is_one_of),
        "{splashes:?} for {landings:?}"
    );
    let mut places: Vec<Vec3> = Vec::new();
    for splash in splashes {
        if places.iter().all(|other| other.distance(*splash) > 1.) {
            places.push(*splash);
        }
    }
    assert!(places.len() >= 8, "only {} places", places.len());
}

/// A particle that was put anywhere takes the box of the model nearest to it, and goes with it.
#[test]
fn a_particle_follows_the_nearest_box_of_a_model() {
    use gemdota2_particles::{BonePose, Hitbox, Hitboxes};
    let system = Authored::new(1)
        .with("m_Initializers", "C_INIT_SetHitboxToClosest", &[])
        .with(
            "m_Operators",
            "C_OP_LockToBone",
            &[("m_bRigid", Value::Bool(true))],
        );
    let boxes = [0, 1].map(|bone| Hitbox {
        bone,
        min: -Vec3::ONE,
        max: Vec3::ONE,
    });
    let bone = |x: f32| BonePose {
        translation: Vec3::X * x,
        ..BonePose::default()
    };
    let posed = |second: f32| {
        let mut points = ControlPoints::default();
        let model = ControlPoint {
            hitboxes: Hitboxes::new(boxes.map(|hitbox| ("default", hitbox))),
            ..ControlPoint::default()
        };
        points.set(CpIndex::ORIGIN, model);
        points.set_model_origin(CpIndex::ORIGIN, Vec3::X * -9., Quat::IDENTITY);
        points.set_bone_transforms(CpIndex::ORIGIN, [bone(0.), bone(second)].into());
        points
    };
    let mut sim = system.run(&posed(10.));
    assert_eq!(sim.root().particles().pos(), &[Vec3::ZERO]);
    sim.advance(GameTime::from_micros(1_000_000), &posed(16.))
        .unwrap();
    assert_close(sim.root().particles().pos()[0].x, 6.);
}

/// Most heroes have sets of boxes for the hands, the feet and the head beside the one for all of
/// them, and hundreds of systems burn at the hands alone.
#[test]
fn a_particle_lands_only_on_the_boxes_of_the_set_that_is_named() {
    use gemdota2_particles::{BonePose, Hitbox, Hitboxes};
    let boxes = ["default", "hands", "default", "hands"]
        .into_iter()
        .zip(0..);
    let boxes = boxes.map(|(set, bone)| {
        let [min, max] = [Vec3::ZERO; 2];
        (set, Hitbox { bone, min, max })
    });
    let model = ControlPoint {
        hitboxes: Hitboxes::new(boxes),
        ..ControlPoint::default()
    };
    let mut points = ControlPoints::default();
    points.set(CpIndex::ORIGIN, model);
    let bones = [0., 1., 2., 3.].map(|x| BonePose {
        translation: Vec3::X * x,
        ..BonePose::default()
    });
    points.set_bone_transforms(CpIndex::ORIGIN, bones.into());
    let landed = |set: &str| {
        let name = [("m_HitboxSetName", Value::from(set))];
        let system = Authored::new(40).with("m_Initializers", "C_INIT_CreateOnModel", &name);
        let sim = system.run(&points);
        let along = sim.root().particles().pos().iter().map(|at| at.x as u32);
        along.collect::<BTreeSet<_>>()
    };
    assert_eq!(landed("default"), BTreeSet::from([0, 2]));
    assert_eq!(landed("hands"), BTreeSet::from([1, 3]));
    assert_eq!(landed("tail"), BTreeSet::new());
}

#[test]
fn a_colour_moves_by_its_hue_saturation_and_lightness() {
    let shifted = |keys: Keys<'_>, from: [f64; 3]| {
        let colored: Keys<'_> = &[
            ("m_nOutputField", Value::Int(6)),
            ("m_InputValue", vector(from)),
        ];
        let system = Authored::new(1)
            .with("m_Operators", "C_OP_SetVec", colored)
            .with("m_Operators", "C_OP_ColorAdjustHSL", keys);
        let sim = system.run(&ControlPoints::default());
        sim.root().particles().color_rgb()[0]
    };
    for (key, amount, from, expected) in [
        ("m_flHueAdjust", 120., [1., 0., 0.], Vec3::Y),
        ("m_flHueAdjust", -60., [1., 0., 0.], Vec3::new(1., 0., 1.)),
        ("m_flSaturationAdjust", -1., [1., 0., 0.], Vec3::splat(0.5)),
        (
            "m_flLightnessAdjust",
            0.25,
            [1., 0., 0.],
            Vec3::new(1., 0.5, 0.5),
        ),
        (
            "m_flLightnessAdjust",
            0.25,
            [0.2, 0.2, 0.2],
            Vec3::splat(0.45),
        ),
    ] {
        let found = shifted(&[(key, Value::Float(amount))], from);
        assert!(
            found.abs_diff_eq(expected, 1e-5),
            "{key}: {found} is not {expected}"
        );
    }
}

/// The beam of a ping would run through all colours otherwise.
#[test]
fn a_hue_shifted_in_every_step_moves_from_the_colour_of_birth_once() {
    let system = Authored::new(1)
        .with(
            "m_Initializers",
            "C_INIT_InitVec",
            &[
                ("m_nOutputField", Value::Int(6)),
                ("m_InputValue", vector([1., 0., 0.])),
            ],
        )
        .with(
            "m_Operators",
            "C_OP_ColorAdjustHSL",
            &[("m_flHueAdjust", Value::Float(120.))],
        );
    let mut sim = system.start(&ControlPoints::default());
    for step in 1..=5 {
        let now = GameTime::from_micros(step * 100_000);
        sim.advance(now, &ControlPoints::default()).unwrap();
        let color = sim.root().particles().color_rgb()[0];
        assert!(color.abs_diff_eq(Vec3::Y, 1e-5), "{color} at step {step}");
    }
}

/// The splashes along the river come again every few seconds this way.
#[test]
fn a_restart_has_the_emitters_begin_again_and_leaves_what_lives() {
    let system = Authored::new(2).with(
        "m_Operators",
        "C_OP_RestartAfterDuration",
        &[
            ("m_flDurationMin", Value::Float(2.)),
            ("m_flDurationMax", Value::Float(2.)),
        ],
    );
    let points = ControlPoints::default();
    let mut sim = system.start(&points);
    let mut counted = Vec::new();
    for half in 1..=14 {
        sim.advance(GameTime::from_micros(half * 500_000), &points)
            .unwrap();
        counted.push(sim.root().particles().len());
    }
    // It starts over once more than two seconds have passed, and the emitters give in the step
    // after.
    assert_eq!(counted, [2, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6]);
    let births = sim.root().particles().age().iter().map(|age| 7. - age);
    assert_eq!(births.collect::<Vec<_>>(), [0., 0., 2.5, 2.5, 5., 5.]);
}

/// Two numbers for the radius of a particle, as rope `_e` of Shadow Wave has them.
fn two_radii(version: i64, first_that_overrides: Option<i64>) -> Authored {
    let radius = |value| [("m_InputValue", Value::Float(value))];
    let mut system = Authored::new(1)
        .with("m_Initializers", "C_INIT_InitFloat", &radius(3.))
        .with("m_Initializers", "C_INIT_InitFloat", &radius(100.));
    let place = first_that_overrides.map(|place| {
        let key = "m_nFirstMultipleOverride_BackwardCompat";
        (key, Value::Int(place))
    });
    let version = ("m_nBehaviorVersion", Value::Int(version));
    for (key, value) in place.into_iter().chain([version]) {
        system.0.insert(key, value);
    }
    system
}

fn radius_of(system: &Authored) -> f32 {
    let sim = system.run(&ControlPoints::default());
    sim.root().particles().radius()[0]
}

#[test]
fn the_first_to_give_a_field_wins_in_an_old_system_and_the_last_in_a_new_one() {
    assert_close(radius_of(&two_radii(5, None)), 3.);
    assert_close(radius_of(&two_radii(5, Some(-1))), 3.);
    assert_close(radius_of(&two_radii(5, Some(2))), 3.);
    assert_close(radius_of(&two_radii(6, None)), 100.);
}

#[test]
fn an_old_system_names_the_place_from_which_its_initializers_override() {
    assert_close(radius_of(&two_radii(5, Some(1))), 100.);
    assert_close(radius_of(&two_radii(5, Some(0))), 100.);
}

/// One that is off gives nothing, and the place counts it.
#[test]
fn an_initializer_that_is_off_leaves_its_field_to_the_next() {
    let mut system = two_radii(5, Some(2));
    let held = system.0.get("m_Initializers").and_then(Value::as_array);
    let mut functions = held.unwrap().to_vec();
    let Value::Object(first) = &mut functions[0] else {
        panic!("a function");
    };
    first.insert("m_bDisableOperator", Value::Bool(true));
    system.0.insert("m_Initializers", Value::Array(functions));
    assert_close(radius_of(&system), 100.);
}

/// A ring gives a place and a speed, after which the speed is given but a radius is not.
#[test]
fn an_initializer_of_an_old_system_runs_if_one_of_its_fields_is_not_given_yet() {
    let ring: Keys<'_> = &[("m_flInitialRadius", Value::Float(50.))];
    let away: Keys<'_> = &[
        ("m_vecOutputMin", vector([0., 0., 600.])),
        ("m_vecOutputMax", vector([0., 0., 600.])),
    ];
    let place = |ahead: &str, keys, behind: &str, others| {
        let mut system = Authored::new(1)
            .with("m_Initializers", ahead, keys)
            .with("m_Initializers", behind, others)
            .with("m_Operators", "C_OP_BasicMovement", &[]);
        system.0.insert("m_nBehaviorVersion", Value::Int(5));
        let sim = system.run(&points(&[]));
        sim.root().particles().pos()[0]
    };
    let speed_last = place("C_INIT_RingWave", ring, "C_INIT_InitialVelocityNoise", away);
    assert_close(speed_last.z, 0.);
    assert_close(speed_last.length(), 50.);
    let speed_first = place("C_INIT_InitialVelocityNoise", away, "C_INIT_RingWave", ring);
    assert_close(speed_first.with_z(0.).length(), 50.);
}

fn advance_to(sim: &mut CpuParticleSim, milliseconds: i64, points: &ControlPoints) {
    let at = GameTime::from_micros(milliseconds * 1000);
    sim.advance(at, points).unwrap();
}

/// The front of Tidebringer's water: what moves the points it is strung between goes by the share
/// of a life that has gone by, which the engine takes from the first particle of the system.
#[test]
fn a_point_goes_from_one_place_to_another_in_the_life_of_the_eldest_particle() {
    let share = Object::from([("m_nType", Value::from("PF_TYPE_PARTICLE_AGE_NORMALIZED"))]);
    let system = Authored::new(1)
        .with(
            "m_PreEmissionOperators",
            "C_OP_SetControlPointToVectorExpression",
            &[
                ("m_nExpression", "VECTOR_EXPRESSION_LERP".into()),
                ("m_nOutputCP", Value::Int(3)),
                ("m_vInput1", place(1)),
                ("m_vInput2", place(2)),
                ("m_flLerp", share.into()),
            ],
        )
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &[
                ("m_nOutputField", Value::Int(1)),
                ("m_InputValue", Value::Float(1.)),
            ],
        )
        .with("m_Operators", "C_OP_Decay", &[]);
    let points = points(&[(1, Vec3::X * 100.), (2, Vec3::X * 500.)]);
    let mut sim = system.start(&points);
    let mut seen = Vec::new();
    for milliseconds in [0, 250, 500, 750, 1500, 1750] {
        advance_to(&mut sim, milliseconds, &points);
        let point = CpIndex::new(3).unwrap();
        seen.push(sim.root().control_points()[point].pos.x);
    }
    assert_eq!(seen, [100., 200., 300., 400., 500., 500.]);
}

/// Spray is born between where its parent was and where it is. One that a path carries was on the
/// path as well: the engine puts both of its places there.
#[test]
fn what_a_path_carries_lets_its_spray_go_where_the_path_is_now() {
    let ends = [
        ("m_nStartControlPointNumber", Value::Int(1)),
        ("m_nEndControlPointNumber", Value::Int(2)),
    ];
    let front = Authored::new(4).with(
        "m_Operators",
        "C_OP_MaintainSequentialPath",
        &[
            ("m_flNumToAssign", Value::Float(4.)),
            ("m_PathParams", Object::from(ends).into()),
        ],
    );
    let mut spray = Authored::new(1);
    let burst = Object::from([
        ("_class", Value::from("C_OP_InstantaneousEmitter")),
        ("m_nParticlesToEmit", Value::Int(16)),
        ("m_flStartTime", Value::Float(0.4)),
    ]);
    spray
        .0
        .insert("m_Emitters", Value::Array(vec![burst.into()]));
    let spray = spray.with(
        "m_Initializers",
        "C_INIT_CreateFromParentParticles",
        &[("m_bRandomDistribution", Value::Bool(true))],
    );
    let across = |x: f32| points(&[(1, Vec3::X * x), (2, Vec3::new(x, 300., 0.))]);
    let mut sim = started(&Family::new(front, spray), &across(0.));
    advance_to(&mut sim, 250, &across(0.));
    // The spray comes on the way there.
    advance_to(&mut sim, 500, &across(100.));
    let [spray] = sim.root().children() else {
        panic!("one system below it");
    };
    let places = spray.particles().pos();
    assert_eq!(places.len(), 16);
    assert!(
        places.iter().all(|at| (at.x - 100.).abs() < 1e-3),
        "{places:?}"
    );
}

const FROM: usize = 4;
const HIT: usize = 3;

/// What keeps the strands of Shadow Wave off the ground: the point under their middle.
fn impact(keys: Keys<'_>) -> Authored {
    let points = [
        ("m_nCPIn", Value::Int(FROM as i64)),
        ("m_nCPOut", Value::Int(HIT as i64)),
    ];
    let keys: Vec<_> = points.into_iter().chain(keys.iter().cloned()).collect();
    let class = "C_OP_SetControlPointToImpactPoint";
    Authored::new(1).with("m_PreEmissionOperators", class, &keys)
}

fn over_slope(set: &[(usize, Vec3)]) -> ControlPoints {
    let mut points = points(set);
    points.set_terrain(Arc::new(Slope));
    points
}

fn hit(sim: &CpuParticleSim) -> (Vec3, Vec3) {
    let point = &sim.root().control_points()[CpIndex::new(HIT).unwrap()];
    (point.pos, point.forward)
}

#[test]
fn an_impact_point_is_over_the_ground_below_another_and_faces_off_it() {
    let system = impact(&[
        ("m_vecTraceDir", vector([0., 0., -1.])),
        ("m_flOffset", Value::Float(12.)),
    ]);
    let points = over_slope(&[(FROM, Vec3::new(40., 8., 100.))]);
    let (place, forward) = hit(&system.run(&points));
    // The slope is 20 high there, and the offset goes back along the way.
    assert!(place.distance(Vec3::new(40., 8., 32.)) < 1e-2, "{place}");
    assert!(forward.distance(Slope::UP.normalize()) < 1e-4, "{forward}");
}

#[test]
fn an_impact_point_goes_the_way_its_point_faces_unless_it_has_one_of_its_own() {
    let points = over_slope(&[(FROM, Vec3::new(-100., 0., 10.))]);
    let (place, _) = hit(&impact(&[]).run(&points));
    assert!(place.distance(Vec3::new(20., 0., 10.)) < 1e-2, "{place}");
}

#[test]
fn an_impact_point_stays_if_the_way_meets_nothing_and_faces_back_along_it() {
    let down = ("m_vecTraceDir", vector([0., 0., -1.]));
    let short = ("m_flTraceLength", Value::Float(50.));
    let points = over_slope(&[(FROM, Vec3::Z * 100.), (HIT, Vec3::ONE)]);
    let (place, forward) = hit(&impact(&[down.clone(), short.clone()]).run(&points));
    assert_eq!(place, Vec3::ONE);
    assert!(forward.distance(Vec3::Z) < 1e-4, "{forward}");
    let to_the_end = ("m_bSetToEndpoint", Value::Bool(true));
    let (place, _) = hit(&impact(&[down, short, to_the_end]).run(&points));
    assert!(place.distance(Vec3::Z * 50.) < 1e-3, "{place}");
}

#[test]
fn an_impact_point_looks_again_only_after_its_time() {
    let system = impact(&[
        ("m_vecTraceDir", vector([0., 0., -1.])),
        ("m_flUpdateRate", Value::Float(0.25)),
    ]);
    let from = |x: f32| over_slope(&[(FROM, Vec3::new(x, 0., 100.))]);
    let mut sim = system.start(&from(0.));
    let mut seen = Vec::new();
    for (milliseconds, x) in [(10, 0.), (150, 40.), (300, 40.)] {
        advance_to(&mut sim, milliseconds, &from(x));
        seen.push(hit(&sim).0.x.round());
    }
    assert_eq!(seen, [0., 0., 40.]);
}

#[test]
fn a_scattered_point_with_orient_copies_rotated_head_orientation() {
    let system = Authored::new(1).with(
        "m_PreEmissionOperators",
        "C_OP_SetRandomControlPointPosition",
        &[
            ("m_nCP1", Value::Int(1)),
            ("m_nHeadLocation", Value::Int(0)),
            ("m_bOrient", Value::Bool(true)),
            ("m_vecCPMinPos", vector([0., 250., 0.])),
            ("m_vecCPMaxPos", vector([0., 350., 0.])),
        ],
    );
    let mut pts = ControlPoints::default();
    let turned = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    pts.set_transform(CpIndex::ORIGIN, Vec3::new(10., 20., 0.), turned);
    let sim = system.run(&pts);
    let cp1 = &sim.root().control_points()[CpIndex::new(1).unwrap()];
    // +Y rotated +90 deg around Z points along -X.
    assert!(
        (-340.0..=-240.0).contains(&cp1.pos.x) && (cp1.pos.y - 20.0).abs() < 1e-3,
        "unexpected rotated scatter position: {:?}",
        cp1.pos
    );
    assert!(
        cp1.orientation.dot(turned).abs() > 0.9999,
        "expected CP1 orientation {:?} to match CP0 {:?}",
        cp1.orientation,
        turned
    );
}

#[test]
fn enable_children_from_parent_particle_count_unlocks_progressively_and_finishes() {
    let mut parent = Authored::new(4).with(
        "m_PreEmissionOperators",
        "C_OP_EnableChildrenFromParentParticleCount",
        &[("m_nNumChildrenToEnable", Value::Int(2))],
    );
    let steady = Object::from([
        ("_class", Value::from("C_OP_ContinuousEmitter")),
        ("m_flEmitRate", Value::Float(2.0)),
        ("m_flEmissionDuration", Value::Float(1.5)),
    ]);
    parent
        .0
        .insert("m_Emitters", Value::Array(vec![steady.into()]));
    let children: Vec<Value> = [0.5, 0.0, 0.0, 0.0]
        .into_iter()
        .map(|delay| {
            Object::from([
                ("m_ChildRef", Value::from(Family::CHILD)),
                ("m_flDelay", Value::Float(delay)),
            ])
            .into()
        })
        .collect();
    parent.0.insert("m_Children", Value::Array(children));
    let parent = parent
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &[
                ("m_nOutputField", Value::Int(1)),
                ("m_InputValue", Value::Float(0.8)),
            ],
        )
        .with("m_Operators", "C_OP_Decay", &[]);
    let child = Authored::new(1)
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &[
                ("m_nOutputField", Value::Int(1)),
                ("m_InputValue", Value::Float(0.4)),
            ],
        )
        .with("m_Operators", "C_OP_Decay", &[]);
    let family = Family { parent, child };
    let pts = points(&[(0, Vec3::ZERO)]);
    let mut sim = started(&family, &pts);

    // Before first parent particle is emitted (rate=2/s -> first at 500ms), zero children start,
    // even those authored with `m_flDelay: 0.0`.
    advance_to(&mut sim, 250, &pts);
    assert_eq!(sim.root().particles().len(), 0);
    let active = |sim: &CpuParticleSim| {
        sim.root()
            .children()
            .iter()
            .filter(|c| !c.particles().is_empty())
            .count()
    };
    assert_eq!(active(&sim), 0);

    // At 550ms one parent particle exists -> child 0 unlocks immediately despite delay=0.5.
    advance_to(&mut sim, 550, &pts);
    assert_eq!(sim.root().particles().len(), 1);
    assert_eq!(active(&sim), 1);
    assert_eq!(sim.root().children()[0].particles().len(), 1);
    assert_eq!(sim.root().children()[1].particles().len(), 0);

    // At 1050ms two parent particles exist -> child 1 unlocks; children 2..4 remain capped.
    advance_to(&mut sim, 1050, &pts);
    assert_eq!(sim.root().children()[1].particles().len(), 1);
    assert_eq!(sim.root().children()[2].particles().len(), 0);
    assert_eq!(sim.root().children()[3].particles().len(), 0);

    // Even after a third parent particle spawns at 1500ms, cap=2 keeps children 2..4 disabled.
    advance_to(&mut sim, 1550, &pts);
    assert_eq!(sim.root().children()[2].particles().len(), 0);
    assert_eq!(sim.root().children()[3].particles().len(), 0);

    // After parent emission finishes and all particles decay, parent must not hang on capped children.
    sim.apply(gemdota2_particles::Action::Release);
    advance_to(&mut sim, 3500, &pts);
    assert!(
        !sim.is_alive(),
        "parent hung on un-enabled count-gated children"
    );
}

#[test]
fn enable_children_from_parent_particle_count_disables_children_when_count_drops() {
    let mut parent = Authored::new(2).with(
        "m_PreEmissionOperators",
        "C_OP_EnableChildrenFromParentParticleCount",
        &[
            ("m_bDisableChildren", Value::Bool(true)),
            ("m_bPlayEndcapOnStop", Value::Bool(false)),
            ("m_bDestroyImmediately", Value::Bool(true)),
        ],
    );
    parent.0.insert(
        "m_Children",
        Value::Array(vec![
            Object::from([("m_ChildRef", Value::from(Family::CHILD))]).into(),
        ]),
    );
    let parent = parent
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &[
                ("m_nOutputField", Value::Int(1)),
                ("m_InputValue", Value::Float(0.2)),
            ],
        )
        .with("m_Operators", "C_OP_Decay", &[]);
    let child = Authored::new(1)
        .with(
            "m_Initializers",
            "C_INIT_InitFloat",
            &[
                ("m_nOutputField", Value::Int(1)),
                ("m_InputValue", Value::Float(5.0)),
            ],
        )
        .with("m_Operators", "C_OP_Decay", &[]);
    let family = Family { parent, child };
    let pts = points(&[(0, Vec3::ZERO)]);
    let mut sim = started(&family, &pts);

    advance_to(&mut sim, 100, &pts);
    assert_eq!(sim.root().particles().len(), 2);
    assert_eq!(sim.root().children()[0].particles().len(), 1);

    // Parent particle decays at 200ms -> child is immediately destroyed even though its own lifetime is 5s.
    advance_to(&mut sim, 300, &pts);
    assert_eq!(sim.root().particles().len(), 0);
    assert_eq!(sim.root().children()[0].particles().len(), 0);
}
