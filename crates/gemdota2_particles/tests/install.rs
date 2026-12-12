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
