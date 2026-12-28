use std::collections::BTreeSet;

use gemdota2_cooker::{Coverage, Install, ParticleCoverage, ParticleStatus, ParticleSupport};
use gemdota2_particles::bridge::{AssetId, AssetKind, Decoded, Resources};
use heatel::Resource;
use rayon::prelude::*;

fn coverage(results: &[(&str, Option<&str>)]) -> String {
    let mut metrics = Coverage::default();
    for &(id, reason) in results {
        metrics
            .observe("items", id, reason.map(str::to_owned))
            .unwrap();
    }
    metrics.report()
}

struct InstallResources<'a>(&'a Install);

impl Resources for InstallResources<'_> {
    fn system(&self, path: &str) -> Result<Decoded, String> {
        let compiled = format!("{path}_c");
        let bytes = self.0.read(&compiled).map_err(|e| e.to_string())?;
        let resource = Resource::parse(&bytes).map_err(|e| e.to_string())?;
        let mut decoded = Decoded::read(&resource).map_err(|e| e.to_string())?;
        if let Some(snap_path) = &decoded.system.snapshot_file {
            let compiled_snap = format!("{snap_path}_c");
            if let Ok(snap_bytes) = self.0.read(&compiled_snap)
                && let Ok(snap_res) = Resource::parse(&snap_bytes)
            {
                decoded.system.snapshot = heatel::particle::Snapshot::read(&snap_res).ok();
            }
        }
        Ok(decoded)
    }

    fn sequence_frames(&self, path: &str) -> Option<Vec<u32>> {
        let bytes = self.0.read(&format!("{path}_c")).ok()?;
        let texture = heatel::Texture::parse(&bytes).ok()?;
        Some(
            texture
                .sheet()?
                .sequences
                .iter()
                .map(|s| s.frames.len() as u32)
                .collect(),
        )
    }

    fn model_sequences(&self, model: &str, names: &[String]) -> Option<Vec<u32>> {
        let bytes = self.0.read(&format!("{model}_c")).ok()?;
        let resource = Resource::parse(&bytes).ok()?;
        let set = heatel::anim::AnimationSet::read(&resource).ok()?;
        names
            .iter()
            .map(|name| {
                set.sequences
                    .iter()
                    .position(|seq| seq.name.eq_ignore_ascii_case(name))
                    .map(|i| i as u32)
            })
            .collect()
    }

    fn resolve(&self, _: AssetKind, path: &str) -> Option<AssetId> {
        self.0
            .contains_resource(path)
            .then(|| AssetId::new(1).expect("non-zero"))
    }
}

fn live_support(system: &str, resources: &InstallResources<'_>) -> Result<ParticleSupport, String> {
    let compiled = gemdota2_particles::bridge::compile(system, resources)?;
    let cov = &compiled.coverage;
    if cov.program_complete() {
        return Ok(ParticleSupport::Playable);
    }
    let mut missing = BTreeSet::new();
    for key in cov
        .unsupported
        .keys()
        .chain(cov.renderer_gaps.keys())
        .chain(cov.unresolved.keys())
    {
        let label = if key.trim().is_empty() {
            "unresolved_empty".to_owned()
        } else {
            key.clone()
        };
        missing.insert(label);
    }
    for key in cov.missing_children.keys() {
        missing.insert(format!("missing_child:{key}"));
    }
    Ok(ParticleSupport::MissingOps(missing))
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
fn checked_in_particle_coverage_matches_live_install_and_player() {
    let committed_text = include_str!("../../coverage/particles.tsv");
    let report = ParticleCoverage::parse(committed_text).expect("parse coverage/particles.tsv");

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

    // Verify EVERY tracked system exists in the real Dota 7029 install (including `../core`) and
    // matches live `gemdota2_particles::bridge::compile` / `program_complete` support.
    let dota_dir = super::dota_dir();
    let core_dir = dota_dir.parent().expect("dota parent").join("core");
    let mut install = Install::open(&dota_dir).expect("open install");
    if core_dir.join("pak01_dir.vpk").is_file() {
        install = install.with_core(&core_dir).expect("mount core pak01");
    }
    let resources = InstallResources(&install);
    let systems: Vec<&String> = report.rows.keys().collect();
    let results: Vec<(&String, bool, Result<ParticleSupport, String>)> = systems
        .par_iter()
        .map(|&system| {
            let exists = install.contains_resource(system);
            let support = if exists {
                live_support(system, &resources)
            } else {
                Err("missing from Dota 7029 install".to_owned())
            };
            (system, exists, support)
        })
        .collect();

    let mut missing_from_install = Vec::new();
    let mut compile_errors = Vec::new();
    let mut support_mismatches = Vec::new();
    let mut live = report.clone();
    for (system, exists, support) in results {
        if !exists {
            missing_from_install.push(system.clone());
            continue;
        }
        match support {
            Err(err) => compile_errors.push(format!("{system}: {err}")),
            Ok(actual) => {
                let declared = &report.rows[system].support;
                if *declared != actual {
                    support_mismatches.push(format!(
                        "{system}: table={} live={}",
                        declared.format_tsv(),
                        actual.format_tsv()
                    ));
                }
                live.rows.get_mut(system).expect("row").support = actual;
            }
        }
    }

    assert!(
        missing_from_install.is_empty(),
        "coverage/particles.tsv lists non-Dota system(s) ({}): {:?}",
        missing_from_install.len(),
        &missing_from_install[..missing_from_install.len().min(15)]
    );
    assert!(
        compile_errors.is_empty(),
        "bridge::compile failed on tracked system(s) ({}): {:?}",
        compile_errors.len(),
        &compile_errors[..compile_errors.len().min(15)]
    );
    assert!(
        support_mismatches.is_empty(),
        "coverage/particles.tsv support column drifted from live bridge::compile ({} mismatch(es)):\n{}",
        support_mismatches.len(),
        support_mismatches
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );

    // Run monotonic ratchet check against live-derived report and verify build-7029 universe size.
    let live_text = live.render();
    ParticleCoverage::check(committed_text, &live_text)
        .expect("live-derived particle coverage must satisfy monotonic ratchet");
    assert_eq!(
        report.rows.len(),
        2608,
        "build 7029 tracked particle denominator must stay at 2,608 systems"
    );
    assert!(
        report.count_status(ParticleStatus::UnboundOpen) <= 190,
        "unbound_open count must not absorb unbound_needed systems"
    );
    assert!(
        report.count_status(ParticleStatus::Deprecated) <= 128,
        "deprecated count must not absorb unbound_needed systems"
    );
    assert!(
        report.count_status(ParticleStatus::Seasonal) <= 26,
        "seasonal count must not absorb unbound_needed systems"
    );
    println!(
        "particle_coverage: tracked={}, bound={}, unbound_needed={}, unbound_open={}, deprecated={}, seasonal={}, missing_ops={}",
        report.rows.len(),
        report.count_status(ParticleStatus::Bound),
        report.count_status(ParticleStatus::UnboundNeeded),
        report.count_status(ParticleStatus::UnboundOpen),
        report.count_status(ParticleStatus::Deprecated),
        report.count_status(ParticleStatus::Seasonal),
        report.count_missing_ops(),
    );
}

#[test]
fn particle_coverage_ratchet_rejects_regressions_and_unclassified_rows() {
    let base = "\
# tracked_systems: 3
# max_unbound_needed: 1
# max_unbound_open: 1
# max_deprecated: 0
# max_seasonal: 0
# max_missing_ops: 1
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes\tb cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
";
    let improved = "\
# tracked_systems: 3
# max_unbound_needed: 0
# max_unbound_open: 1
# max_deprecated: 0
# max_seasonal: 0
# max_missing_ops: 0
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tbound\tplayable\teffects_7029: b cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
";
    assert!(ParticleCoverage::check(base, base).is_ok());
    assert!(ParticleCoverage::check(base, improved).is_ok());

    // Binding b without tightening the ceiling fails closed.
    let loose_ceiling = "\
# tracked_systems: 3
# max_unbound_needed: 1
# max_unbound_open: 1
# max_deprecated: 0
# max_seasonal: 0
# max_missing_ops: 0
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tbound\tplayable\teffects_7029: b cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
";
    assert!(ParticleCoverage::parse(loose_ceiling).is_err());

    // Placeholder reason fails closed.
    let placeholder = base.replace("hero death effect (libclient.so)", "needs_triage");
    assert!(ParticleCoverage::parse(&placeholder).is_err());

    // Regressing a bound system back to unbound fails closed.
    let regressed_bound = "\
# tracked_systems: 3
# max_unbound_needed: 1
# max_unbound_open: 1
# max_deprecated: 0
# max_seasonal: 0
# max_missing_ops: 0
particles/a.vpcf\tunbound_needed\tplayable\ta cast
particles/b.vpcf\tbound\tplayable\teffects_7029: b cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
";
    assert!(ParticleCoverage::check(base, regressed_bound).is_err());

    // Relabeling unbound_needed as deprecated fails closed.
    let relabelled = "\
# tracked_systems: 3
# max_unbound_needed: 0
# max_unbound_open: 1
# max_deprecated: 1
# max_seasonal: 0
# max_missing_ops: 1
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tdeprecated\tmissing_ops:Ropes\tb cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
";
    assert!(ParticleCoverage::check(base, relabelled).is_err());

    // Adding a new missing operator fails closed.
    let regressed_ops = "\
# tracked_systems: 3
# max_unbound_needed: 1
# max_unbound_open: 1
# max_deprecated: 0
# max_seasonal: 0
# max_missing_ops: 1
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes,Trails\tb cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
";
    assert!(ParticleCoverage::check(base, regressed_ops).is_err());

    // Adding a new unbound system fails closed.
    let new_unbound = "\
# tracked_systems: 4
# max_unbound_needed: 2
# max_unbound_open: 1
# max_deprecated: 0
# max_seasonal: 0
# max_missing_ops: 1
particles/a.vpcf\tbound\tplayable\teffects_7029: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes\tb cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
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
