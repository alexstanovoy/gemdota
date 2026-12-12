use gemdota2_assets::cook::Coverage;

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
