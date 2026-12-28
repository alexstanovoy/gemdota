use std::collections::BTreeSet;

use gemdota2_cooker::{Coverage, ParticleCoverage, ParticleStatus};

fn coverage(results: &[(&str, Option<&str>)]) -> String {
    let mut metrics = Coverage::default();
    for &(id, reason) in results {
        metrics
            .observe("items", id, reason.map(str::to_owned))
            .unwrap();
    }
    metrics.report()
}

#[test]
fn ratchet_rejects_swapped_failures_shrunken_sets_and_lower_counts() {
    let before = coverage(&[("x", None), ("y", Some("absent"))]);
    assert!(Coverage::check(&before, &before).is_ok());
    assert!(Coverage::check(&before, &coverage(&[("x", None), ("y", None)])).is_ok());
    for later in [
        coverage(&[("x", Some("invalid")), ("y", None)]),
        coverage(&[("x", None)]),
        coverage(&[("x", Some("invalid")), ("y", Some("absent"))]),
    ] {
        assert!(Coverage::check(&before, &later).is_err());
    }
}

#[test]
fn newly_discovered_dependencies_must_be_explicit_and_leave_the_old_set_intact() {
    let before = coverage(&[("x", None), ("y", Some("absent"))]);
    let rows = || {
        let mut data = Coverage::default();
        for name in ["x", "y", "new"] {
            data.observe("items", name, None).unwrap();
        }
        data
    };
    assert!(rows().check_growth(&before, &[("items", "new")]).is_ok());
    assert!(rows().check_growth(&before, &[("items", "x")]).is_err());
    let mut bad = rows();
    bad.observe("items", "new", Some("unresolved".into()))
        .unwrap();
    assert!(bad.check_growth(&before, &[("items", "new")]).is_err());
    let mut lost = rows();
    lost.observe("items", "x", Some("lost".into())).unwrap();
    assert!(lost.check_growth(&before, &[("items", "new")]).is_err());
}

#[test]
fn checked_in_particle_coverage_matches_effects_table_and_client_constants() {
    let report = ParticleCoverage::parse(include_str!("../../coverage/particles.tsv"))
        .expect("parse coverage/particles.tsv");

    let mut bound = BTreeSet::new();
    for row in gemdota2_assets::tsv::rows(include_str!("../../data/effects_7029.tsv")) {
        bound.insert(row.cols[3].to_owned());
    }
    for path in gemdota2_assets::dota_7029_constants::SELECTION_PARTICLE_PATHS {
        bound.insert(path.to_owned());
    }
    for path in [
        gemdota2_assets::dota_7029_constants::TOWER_ANTICIPATION_PARTICLE,
        gemdota2_assets::dota_7029_constants::TOWER_ANTICIPATION_DIRE_PARTICLE,
        gemdota2_assets::dota_7029_constants::TREE_FALL_PARTICLE,
        gemdota2_assets::dota_7029_constants::TOWER_RANGE_PARTICLE,
        gemdota2_assets::dota_7029_constants::CAMP_BOX_PARTICLE,
        gemdota2_assets::dota_7029_constants::LAST_HIT_COINS_PARTICLE,
    ] {
        bound.insert(path.to_owned());
    }

    report
        .verify_bindings(&bound)
        .expect("coverage/particles.tsv must match bound cue and constant sets");
    assert_eq!(report.count_status(ParticleStatus::Bound), bound.len());
    assert!(report.rows.len() > 2500);
}

#[test]
fn particle_coverage_ratchet_rejects_regressions_and_unclassified_rows() {
    let base = "\
# max_unbound_needed: 1
# max_unbound_open: 1
# max_missing_ops: 1
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes\tb cast
particles/c.vpcf\tunbound_open\tplayable\tneeds_triage
";
    let improved = "\
# max_unbound_needed: 0
# max_unbound_open: 1
# max_missing_ops: 0
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tbound\tplayable\teffects_7029: b cast
particles/c.vpcf\tunbound_open\tplayable\tneeds_triage
";
    assert!(ParticleCoverage::check(base, base).is_ok());
    assert!(ParticleCoverage::check(base, improved).is_ok());

    // Binding b without tightening the ceiling fails closed.
    let loose_ceiling = "\
# max_unbound_needed: 1
# max_unbound_open: 1
# max_missing_ops: 0
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tbound\tplayable\teffects_7029: b cast
particles/c.vpcf\tunbound_open\tplayable\tneeds_triage
";
    assert!(ParticleCoverage::parse(loose_ceiling).is_err());

    // Regressing a bound system back to unbound fails closed.
    let regressed_bound = "\
# max_unbound_needed: 1
# max_unbound_open: 1
# max_missing_ops: 0
particles/a.vpcf\tunbound_needed\tplayable\ta cast
particles/b.vpcf\tbound\tplayable\teffects_7029: b cast
particles/c.vpcf\tunbound_open\tplayable\tneeds_triage
";
    assert!(ParticleCoverage::check(base, regressed_bound).is_err());

    // Adding a new missing operator fails closed.
    let regressed_ops = "\
# max_unbound_needed: 1
# max_unbound_open: 1
# max_missing_ops: 1
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes,Trails\tb cast
particles/c.vpcf\tunbound_open\tplayable\tneeds_triage
";
    assert!(ParticleCoverage::check(base, regressed_ops).is_err());

    // Adding a new unbound system fails closed.
    let new_unbound = "\
# max_unbound_needed: 2
# max_unbound_open: 1
# max_missing_ops: 1
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes\tb cast
particles/c.vpcf\tunbound_open\tplayable\tneeds_triage
particles/d.vpcf\tunbound_needed\tplayable\td cast
";
    assert!(ParticleCoverage::check(base, new_unbound).is_err());

    // Runtime-bound system marked unbound_needed fails verify_bindings.
    let parsed = ParticleCoverage::parse(base).unwrap();
    let mut bound = BTreeSet::from(["particles/a.vpcf".to_owned(), "particles/b.vpcf".to_owned()]);
    assert!(parsed.verify_bindings(&bound).is_err());
    bound.remove("particles/b.vpcf");
    assert!(parsed.verify_bindings(&bound).is_ok());
}
