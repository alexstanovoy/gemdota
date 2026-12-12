mod support;

use gemdota2_particles::bridge;
use support::install;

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
    archive: &'a support::Install,
    unavailable: String,
    cycle: bool,
}

impl bridge::Resources for WithMissing<'_> {
    fn system(&self, path: &str) -> Result<heatel::particle::System, String> {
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
