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
