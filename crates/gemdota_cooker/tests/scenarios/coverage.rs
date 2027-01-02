use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use gemdota_cooker::{Coverage, Install, ParticleCoverage, ParticleStatus, ParticleSupport};
use gemdota_particles::bridge::{AssetId, AssetKind, Decoded, Resources};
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
    let compiled = gemdota_particles::bridge::compile(system, resources)?;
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

/// Top-level `particles/<dir>/` folders that hold cosmetics, seasonal events, HUD chrome,
/// or non-standard event modes rather than standard match gameplay systems.
const NON_GAMEPLAY_LIBRARY_DIRS: [&str; 18] = [
    "ability_modifier_placeholder",
    "ascension",
    "creatures",
    "dev",
    "econ",
    "error",
    "events",
    "hw_fx",
    "newplayer_fx",
    "prime",
    "rain_fx",
    "siege_fx",
    "sprays",
    "teams",
    "tiny_boat",
    "ui",
    "ui_mouseactions",
    "winter_fx",
];

fn normalize_particle_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim().replace('\\', "/").to_ascii_lowercase();
    let path = trimmed.strip_suffix("_c").unwrap_or(&trimmed);
    if path.starts_with("particles/") && path.ends_with(".vpcf") {
        Some(path.to_owned())
    } else {
        None
    }
}

fn collect_kv3_particles(value: &heatel::kv3::Value, out: &mut BTreeSet<String>) {
    use heatel::kv3::Value;
    match value {
        Value::String(s) => {
            if let Some(path) = normalize_particle_path(s) {
                out.insert(path);
            }
        }
        Value::Flagged(flagged) => collect_kv3_particles(&flagged.value, out),
        Value::Array(items) | Value::TypedArray { items, .. } => {
            for item in items {
                collect_kv3_particles(item, out);
            }
        }
        Value::Object(obj) => {
            for (_, v) in obj.iter() {
                collect_kv3_particles(v, out);
            }
        }
        _ => {}
    }
}

/// Discover every installed particle system referenced by map entities on the standard map
/// (`maps/dota.vpk`) and the hero demo map (`dota_addons/hero_demo/maps/hero_demo_main.vpk`).
fn map_entity_systems(dota_dir: &Path, install: &Install) -> BTreeMap<String, BTreeSet<String>> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut mounts: Vec<(&str, Install, &str)> = Vec::new();
    if let Ok(dota_map) = Install::open(dota_dir).and_then(|i| i.overlay("maps/dota.vpk")) {
        mounts.push(("dota", dota_map, "maps/dota/world.vwrld_c"));
    }
    if let Some(demo_root) = dota_dir.parent().map(|p| p.join("dota_addons/hero_demo"))
        && demo_root.join("maps/hero_demo_main.vpk").is_file()
        && let Ok(demo_map) = Install::open(dota_dir)
            .and_then(|i| i.overlay_at(&demo_root, "maps/hero_demo_main.vpk"))
            .and_then(|i| i.overlay_dir(&demo_root))
    {
        mounts.push(("hero_demo", demo_map, "maps/hero_demo_main/world.vwrld_c"));
    }
    for (label, map_install, world_path) in mounts {
        let lumps = map_install
            .entities(world_path)
            .unwrap_or_else(|e| panic!("read entity lumps for {label}: {e}"));
        for entity in lumps.iter().flat_map(|lump| &lump.entities) {
            let classname = entity
                .get("classname")
                .and_then(heatel::kv3::Value::as_str)
                .unwrap_or("entity");
            let mut paths = BTreeSet::new();
            collect_kv3_particles(entity, &mut paths);
            for path in paths {
                if install.contains_resource(&path) {
                    found
                        .entry(path)
                        .or_default()
                        .insert(format!("{label}:{classname}"));
                }
            }
        }
    }
    found
}

/// Discover every installed particle system referenced by a string literal in non-test Rust code
/// under `crates/*/src/`.
fn repo_code_systems(install: &Install) -> BTreeSet<String> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let crates_dir = workspace_root.join("crates");
    let mut stack = vec![crates_dir];
    let mut found = BTreeSet::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if !matches!(name, "tests" | "benches" | "examples" | "target") {
                    stack.push(path);
                }
                continue;
            }
            if path.extension().and_then(|s| s.to_str()) != Some("rs") {
                continue;
            }
            let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if file_name == "tests.rs" || file_name.ends_with("_test.rs") {
                continue;
            }
            let in_src = path.components().any(|c| c.as_os_str() == "src");
            if !in_src {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed == "#[cfg(test)]" {
                    break;
                }
                if trimmed.starts_with("//") {
                    continue;
                }
                let mut rest = line;
                while let Some(start) = rest.find("\"particles/") {
                    let after = &rest[start + 1..];
                    let Some(end) = after.find('"') else {
                        break;
                    };
                    let candidate = &after[..end];
                    if !candidate.contains('{')
                        && let Some(norm) = normalize_particle_path(candidate)
                        && install.contains_resource(&norm)
                    {
                        found.insert(norm);
                    }
                    rest = &after[end + 1..];
                }
            }
        }
    }
    found
}

/// Expand all transitive enabled child particle paths (`m_Children`) reachable from `roots`.
fn transitive_children(install: &Install, roots: &BTreeSet<String>) -> BTreeSet<String> {
    let mut visited: BTreeSet<String> = roots.clone();
    let mut children = BTreeSet::new();
    let mut frontier: Vec<String> = roots.iter().cloned().collect();
    while !frontier.is_empty() {
        let discovered: Vec<Vec<String>> = frontier
            .par_iter()
            .map(|path| {
                let mut out = Vec::new();
                let Ok(bytes) = install.read(&format!("{path}_c")) else {
                    return out;
                };
                let Ok(resource) = Resource::parse(&bytes) else {
                    return out;
                };
                let Some(Ok(doc)) = resource.kv3(b"DATA") else {
                    return out;
                };
                for child in doc
                    .root
                    .get("m_Children")
                    .map(heatel::kv3::Value::slice)
                    .unwrap_or_default()
                {
                    if child
                        .get("m_bDisableChild")
                        .and_then(heatel::kv3::Value::as_bool)
                        == Some(true)
                    {
                        continue;
                    }
                    if let Some(raw) = child.str_field("m_ChildRef")
                        && let Some(norm) = normalize_particle_path(raw)
                    {
                        out.push(norm);
                    }
                }
                out
            })
            .collect();
        let mut next = Vec::new();
        for group in discovered {
            for child in group {
                children.insert(child.clone());
                if visited.insert(child.clone()) {
                    next.push(child);
                }
            }
        }
        frontier = next;
    }
    children
}

/// Scan `libserver.so` and `libclient.so` for installed gameplay particle root paths that are
/// not already transitive children of tracked ledger systems.
fn library_gameplay_systems(
    dota_dir: &Path,
    install: &Install,
    tracked_roots: &BTreeSet<String>,
) -> BTreeMap<String, BTreeSet<&'static str>> {
    let bin_dir = dota_dir.join("bin/linuxsteamrt64");
    let mut hits: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for lib in ["libserver.so", "libclient.so"] {
        let Ok(bytes) = std::fs::read(bin_dir.join(lib)) else {
            continue;
        };
        let needle = b"particles/";
        let mut pos = 0;
        while let Some(rel) = bytes[pos..]
            .windows(needle.len())
            .position(|window| window == needle)
        {
            let start = pos + rel;
            let mut end = start + needle.len();
            while end < bytes.len() {
                let b = bytes[end];
                if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'/' | b'-' | b'.') {
                    end += 1;
                } else {
                    break;
                }
            }
            if let Ok(raw) = std::str::from_utf8(&bytes[start..end])
                && let Some(norm) = normalize_particle_path(raw)
            {
                let top_dir = norm
                    .strip_prefix("particles/")
                    .and_then(|s| s.split('/').next())
                    .unwrap_or("");
                if !NON_GAMEPLAY_LIBRARY_DIRS.contains(&top_dir) && install.contains_resource(&norm)
                {
                    hits.entry(norm).or_default().insert(lib);
                }
            }
            pos = end.max(start + 1);
        }
    }
    let child_set = transitive_children(install, tracked_roots);
    hits.retain(|path, _| tracked_roots.contains(path) || !child_set.contains(path));
    hits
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
    for row in gemdota_assets::tsv::rows(include_str!("../../data/effects.tsv")) {
        bound.insert(row.cols[3].to_owned());
    }
    for path in gemdota_assets::constants::SELECTION_PARTICLE_PATHS {
        bound.insert(path.to_owned());
    }
    for path in gemdota_assets::constants::WORLD_PARTICLE_PATHS {
        bound.insert(path.to_owned());
    }
    for path in gemdota_assets::constants::WORLD_PROP_PARTICLE_PATHS {
        bound.insert(path.to_owned());
    }
    for path in [
        gemdota_assets::constants::TOWER_ANTICIPATION_PARTICLE,
        gemdota_assets::constants::TOWER_ANTICIPATION_DIRE_PARTICLE,
        gemdota_assets::constants::TREE_FALL_PARTICLE,
    ] {
        bound.insert(path.to_owned());
    }

    report
        .verify_bindings(&bound)
        .expect("coverage/particles.tsv must match bound cue and constant sets");
    assert_eq!(report.count_status(ParticleStatus::Bound), bound.len());

    // Verify EVERY tracked system exists in the real Dota 7029 install (including `../core`) and
    // matches live `gemdota_particles::bridge::compile` / `program_complete` support.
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
    let mut live_bound_missing = BTreeSet::new();
    let mut live = report.clone();
    for (system, exists, support) in results {
        if !exists {
            missing_from_install.push(system.clone());
            continue;
        }
        match support {
            Err(err) => compile_errors.push(format!("{system}: {err}")),
            Ok(actual) => {
                if report.rows[system].status == ParticleStatus::Bound && !actual.is_playable() {
                    live_bound_missing.insert(system.clone());
                }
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

    report
        .verify_bound_missing_ops(&live_bound_missing)
        .expect("bound particle missing_ops must match coverage/particles.tsv");

    // Verify every system named by a map entity, repository source code, or stock game library
    // stands in `coverage/particles.tsv` (or is an enabled child of a tracked system).
    let tracked_roots: BTreeSet<String> = report.rows.keys().cloned().collect();
    let map_systems = map_entity_systems(&dota_dir, &install);
    let code_systems = repo_code_systems(&install);
    let library_systems = library_gameplay_systems(&dota_dir, &install, &tracked_roots);

    let map_keys: BTreeSet<String> = map_systems.keys().cloned().collect();
    let library_keys: BTreeSet<String> = library_systems.keys().cloned().collect();
    report
        .verify_required_systems(&map_keys, "map entities")
        .expect("every map-entity particle system must stand in coverage/particles.tsv");
    report
        .verify_required_systems(&code_systems, "repository source")
        .expect("every code-referenced particle system must stand in coverage/particles.tsv");
    report
        .verify_required_systems(&library_keys, "game libraries")
        .expect("every game-library gameplay particle root must stand in coverage/particles.tsv");

    // Run monotonic ratchet check against live-derived report.
    let live_text = live.render();
    ParticleCoverage::check(committed_text, &live_text)
        .expect("live-derived particle coverage must satisfy monotonic ratchet");
    println!(
        "particle_coverage: tracked={}, bound={}, unbound_needed={}, unbound_open={}, deprecated={}, seasonal={}, missing_ops={}, bound_missing_ops={}, unread_settings={}",
        report.rows.len(),
        report.count_status(ParticleStatus::Bound),
        report.count_status(ParticleStatus::UnboundNeeded),
        report.count_status(ParticleStatus::UnboundOpen),
        report.count_status(ParticleStatus::Deprecated),
        report.count_status(ParticleStatus::Seasonal),
        report.count_missing_ops(),
        report.count_bound_missing_ops(),
        report.unread_settings.len(),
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
# max_bound_missing_ops: 0
# max_unread_settings: 1
particles/a.vpcf\tbound\tplayable\teffects: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes\tb cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
# unread_setting\tC_OP_FadeOut\tm_flFadeBias\t128 systems, e.g. blink_dagger_end.vpcf
";
    let improved = "\
# tracked_systems: 3
# max_unbound_needed: 0
# max_unbound_open: 1
# max_deprecated: 0
# max_seasonal: 0
# max_missing_ops: 0
# max_bound_missing_ops: 0
# max_unread_settings: 0
particles/a.vpcf\tbound\tplayable\teffects: a cast
particles/b.vpcf\tbound\tplayable\teffects: b cast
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
# max_bound_missing_ops: 0
# max_unread_settings: 1
particles/a.vpcf\tbound\tplayable\teffects: a cast
particles/b.vpcf\tbound\tplayable\teffects: b cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
# unread_setting\tC_OP_FadeOut\tm_flFadeBias\t128 systems, e.g. blink_dagger_end.vpcf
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
# max_bound_missing_ops: 0
# max_unread_settings: 1
particles/a.vpcf\tunbound_needed\tplayable\ta cast
particles/b.vpcf\tbound\tplayable\teffects: b cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
# unread_setting\tC_OP_FadeOut\tm_flFadeBias\t128 systems, e.g. blink_dagger_end.vpcf
";
    assert!(ParticleCoverage::check(base, regressed_bound).is_err());

    // Binding a system that still lacks an operator fails closed.
    let bound_missing_op = "\
# tracked_systems: 3
# max_unbound_needed: 0
# max_unbound_open: 1
# max_deprecated: 0
# max_seasonal: 0
# max_missing_ops: 1
# max_bound_missing_ops: 1
# max_unread_settings: 1
particles/a.vpcf\tbound\tplayable\teffects: a cast
particles/b.vpcf\tbound\tmissing_ops:Ropes\teffects: b cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
# unread_setting\tC_OP_FadeOut\tm_flFadeBias\t128 systems, e.g. blink_dagger_end.vpcf
";
    assert!(ParticleCoverage::check(base, bound_missing_op).is_err());

    // Relabeling unbound_needed as deprecated fails closed.
    let relabelled = "\
# tracked_systems: 3
# max_unbound_needed: 0
# max_unbound_open: 1
# max_deprecated: 1
# max_seasonal: 0
# max_missing_ops: 1
# max_bound_missing_ops: 0
# max_unread_settings: 1
particles/a.vpcf\tbound\tplayable\teffects: a cast
particles/b.vpcf\tdeprecated\tmissing_ops:Ropes\tb cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
# unread_setting\tC_OP_FadeOut\tm_flFadeBias\t128 systems, e.g. blink_dagger_end.vpcf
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
# max_bound_missing_ops: 0
# max_unread_settings: 1
particles/a.vpcf\tbound\tplayable\teffects: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes,Trails\tb cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
# unread_setting\tC_OP_FadeOut\tm_flFadeBias\t128 systems, e.g. blink_dagger_end.vpcf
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
# max_bound_missing_ops: 0
# max_unread_settings: 1
particles/a.vpcf\tbound\tplayable\teffects: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes\tb cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
particles/d.vpcf\tunbound_needed\tplayable\td cast
# unread_setting\tC_OP_FadeOut\tm_flFadeBias\t128 systems, e.g. blink_dagger_end.vpcf
";
    assert!(ParticleCoverage::check(base, new_unbound).is_err());

    // Adding a new unread stage setting fails closed.
    let new_unread = "\
# tracked_systems: 3
# max_unbound_needed: 1
# max_unbound_open: 1
# max_deprecated: 0
# max_seasonal: 0
# max_missing_ops: 1
# max_bound_missing_ops: 0
# max_unread_settings: 2
particles/a.vpcf\tbound\tplayable\teffects: a cast
particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes\tb cast
particles/c.vpcf\tunbound_open\tplayable\thero death effect (libclient.so)
# unread_setting\tC_OP_FadeOut\tm_flFadeBias\t128 systems, e.g. blink_dagger_end.vpcf
# unread_setting\tC_OP_RenderSprites\tm_nAnimationType\t233 systems, e.g. orchid_pop.vpcf
";
    assert!(ParticleCoverage::check(base, new_unread).is_err());

    // Two-way checks on bound missing ops, required systems, and unread stage settings.
    let parsed = ParticleCoverage::parse(base).unwrap();
    let mut bound = BTreeSet::from(["particles/a.vpcf".to_owned(), "particles/b.vpcf".to_owned()]);
    assert!(parsed.verify_bindings(&bound).is_err());
    bound.remove("particles/b.vpcf");
    assert!(parsed.verify_bindings(&bound).is_ok());

    // Bound missing ops: fails when an observed bound system lacks an op or when baseline is stale.
    let one_bound_missing = BTreeSet::from(["particles/a.vpcf".to_owned()]);
    assert!(parsed.verify_bound_missing_ops(&one_bound_missing).is_err());
    assert!(parsed.verify_bound_missing_ops(&BTreeSet::new()).is_ok());
    let parsed_with_bound_missing = ParticleCoverage::parse(bound_missing_op).unwrap();
    assert!(
        parsed_with_bound_missing
            .verify_bound_missing_ops(&BTreeSet::new())
            .is_err()
    );
    assert!(
        parsed_with_bound_missing
            .verify_bound_missing_ops(&BTreeSet::from(["particles/b.vpcf".to_owned()]))
            .is_ok()
    );

    // Required systems (map entities / code / libraries): fails when a required system is absent.
    let required_ok =
        BTreeSet::from(["particles/a.vpcf".to_owned(), "particles/c.vpcf".to_owned()]);
    assert!(parsed.verify_required_systems(&required_ok, "map").is_ok());
    let required_missing = BTreeSet::from(["particles/missing.vpcf".to_owned()]);
    assert!(
        parsed
            .verify_required_systems(&required_missing, "map")
            .is_err()
    );

    // Unread stage settings: fails BOTH when 1 baseline row is missing AND when 1 extra row exists.
    let observed_ok = BTreeSet::from([("C_OP_FadeOut".to_owned(), "m_flFadeBias".to_owned())]);
    assert!(parsed.verify_unread_settings(&observed_ok).is_ok());
    // Removing 1 row from baseline (observed has 2, baseline has 1) -> fails.
    let observed_more = BTreeSet::from([
        ("C_OP_FadeOut".to_owned(), "m_flFadeBias".to_owned()),
        (
            "C_OP_RenderSprites".to_owned(),
            "m_nAnimationType".to_owned(),
        ),
    ]);
    assert!(parsed.verify_unread_settings(&observed_more).is_err());
    // Adding 1 extra/unneeded row in baseline (observed has 0, baseline has 1) -> fails.
    assert!(parsed.verify_unread_settings(&BTreeSet::new()).is_err());
}
