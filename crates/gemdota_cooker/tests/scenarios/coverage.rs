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
const NON_GAMEPLAY_LIBRARY_DIRS: [&str; 17] = [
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
    "sprays",
    "teams",
    "tiny_boat",
    "ui",
    "ui_mouseactions",
    "winter_fx",
];

fn collect_kv3_particles(value: &heatel::kv3::Value, out: &mut BTreeSet<String>) {
    use heatel::kv3::Value;
    match value {
        Value::String(s) => {
            if let Some(path) = ParticleCoverage::normalize_path(s) {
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
/// Panics if either map archive cannot be opened or yields zero particle systems.
fn map_entity_systems(dota_dir: &Path, install: &Install) -> BTreeMap<String, BTreeSet<String>> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let dota_map = Install::open(dota_dir)
        .and_then(|i| i.overlay("maps/dota.vpk"))
        .unwrap_or_else(|e| panic!("open dota map under {}: {e}", dota_dir.display()));
    let demo_root = dota_dir
        .parent()
        .expect("dota parent")
        .join("dota_addons/hero_demo");
    let demo_map = Install::open(dota_dir)
        .and_then(|i| i.overlay_at(&demo_root, "maps/hero_demo_main.vpk"))
        .and_then(|i| i.overlay_dir(&demo_root))
        .unwrap_or_else(|e| panic!("open hero_demo map under {}: {e}", demo_root.display()));
    let mounts = [
        ("dota", dota_map, "maps/dota/world.vwrld_c"),
        ("hero_demo", demo_map, "maps/hero_demo_main/world.vwrld_c"),
    ];
    for (label, map_install, world_path) in mounts {
        let lumps = map_install
            .entities(world_path)
            .unwrap_or_else(|e| panic!("read entity lumps for {label}: {e}"));
        let mut map_count = 0usize;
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
                    map_count += 1;
                }
            }
        }
        assert!(
            map_count > 0,
            "expected at least one installed particle system in {label} map entities"
        );
    }
    found
}

/// Skip a Rust normal string literal starting at `bytes[i] == b'"'`, returning the index after the
/// closing quote along with the unescaped slice between quotes.
fn scan_quoted_string(bytes: &[u8], start: usize) -> (usize, Option<&str>) {
    let mut i = start + 1;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            let inner = std::str::from_utf8(&bytes[start + 1..i]).ok();
            return (i + 1, inner);
        }
        i += 1;
    }
    (bytes.len(), None)
}

/// Try to skip a Rust raw string literal (`r"..."` or `r#"..."#`) starting at `bytes[i] == b'r'`.
fn try_scan_raw_string(bytes: &[u8], start: usize) -> Option<(usize, Option<&str>)> {
    if bytes.get(start) != Some(&b'r') {
        return None;
    }
    let mut j = start + 1;
    while j < bytes.len() && bytes[j] == b'#' {
        j += 1;
    }
    if bytes.get(j) != Some(&b'"') {
        return None;
    }
    let hashes = j - (start + 1);
    let content_start = j + 1;
    let mut i = content_start;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut k = 0;
            while k < hashes && bytes.get(i + 1 + k) == Some(&b'#') {
                k += 1;
            }
            if k == hashes {
                let inner = std::str::from_utf8(&bytes[content_start..i]).ok();
                return Some((i + 1 + hashes, inner));
            }
        }
        i += 1;
    }
    Some((bytes.len(), None))
}

/// Skip whitespace and Rust comments (`//...` and nested `/*...*/`) starting at `i`.
fn skip_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if bytes.get(i..i + 2) == Some(b"//") {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes.get(i..i + 2) == Some(b"/*") {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes.get(i..i + 2) == Some(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes.get(i..i + 2) == Some(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else {
            break;
        }
    }
    i
}

/// Skip one Rust outer attribute (`#[...]`) starting at `bytes[i] == b'#'`. Returns `None` if not
/// an attribute; otherwise returns `(next_index, attribute_inner_slice)`.
fn try_scan_attribute(bytes: &[u8], start: usize) -> Option<(usize, &str)> {
    if bytes.get(start..start + 2) != Some(b"#[") {
        return None;
    }
    let mut i = start + 2;
    let mut depth = 1usize;
    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'"' => i = scan_quoted_string(bytes, i).0,
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    let end = i.saturating_sub(1);
    let inner = std::str::from_utf8(&bytes[start + 2..end]).unwrap_or("");
    Some((i, inner))
}

fn is_cfg_test_attribute(inner: &str) -> bool {
    let compact: String = inner.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    compact == "cfg(test)"
}

/// Skip the single Rust item, statement, or struct field decorated by `#[cfg(test)]` starting
/// immediately after the `#[cfg(test)]` attribute, so non-test code later in the file is still
/// scanned.
fn skip_decorated_item(bytes: &[u8], mut i: usize) -> usize {
    loop {
        i = skip_ws_and_comments(bytes, i);
        if let Some((next, _)) = try_scan_attribute(bytes, i) {
            i = next;
        } else {
            break;
        }
    }
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut saw_brace = false;
    while i < bytes.len() {
        let next = skip_ws_and_comments(bytes, i);
        if next != i {
            i = next;
            continue;
        }
        if let Some((after, _)) = try_scan_raw_string(bytes, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'"' => i = scan_quoted_string(bytes, i).0,
            b'\'' => {
                // Skip char literal (`'a'`, `'\''`) without confusing lifetimes (`'a`).
                if bytes.get(i + 1) == Some(&b'\\') {
                    i += 2;
                    while i < bytes.len() && bytes[i] != b'\'' {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                } else if bytes.get(i + 2) == Some(&b'\'') {
                    i += 3;
                } else {
                    i += 1;
                }
            }
            b'{' => {
                brace_depth += 1;
                saw_brace = true;
                i += 1;
            }
            b'}' => {
                i += 1;
                if brace_depth == 0 {
                    // Closed an enclosing block (e.g. final `#[cfg(test)]` struct field without
                    // trailing comma). Back up so the caller sees `}`.
                    return i - 1;
                }
                brace_depth -= 1;
                if saw_brace && brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                    return i;
                }
            }
            b'(' => {
                paren_depth += 1;
                i += 1;
            }
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                i += 1;
            }
            b'[' => {
                bracket_depth += 1;
                i += 1;
            }
            b']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                i += 1;
            }
            b';' | b',' if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                return i + 1;
            }
            _ => i += 1,
        }
    }
    bytes.len()
}

/// Extract normalized `particles/.../*.vpcf` string literals from non-test Rust source text,
/// skipping comments and individual `#[cfg(test)]`-annotated items without dropping later
/// non-test code in the same file.
fn extract_non_test_particle_literals(text: &str) -> BTreeSet<String> {
    let bytes = text.as_bytes();
    let mut found = BTreeSet::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let next = skip_ws_and_comments(bytes, i);
        if next != i {
            i = next;
            continue;
        }
        if let Some((after, inner)) = try_scan_attribute(bytes, i) {
            if is_cfg_test_attribute(inner) {
                i = skip_decorated_item(bytes, after);
            } else {
                i = after;
            }
            continue;
        }
        if let Some((after, inner)) = try_scan_raw_string(bytes, i) {
            if let Some(candidate) = inner
                && !candidate.contains('{')
                && let Some(norm) = ParticleCoverage::normalize_path(candidate)
            {
                found.insert(norm);
            }
            i = after;
            continue;
        }
        if bytes[i] == b'"' {
            let (after, inner) = scan_quoted_string(bytes, i);
            if let Some(candidate) = inner
                && !candidate.contains('{')
                && let Some(norm) = ParticleCoverage::normalize_path(candidate)
            {
                found.insert(norm);
            }
            i = after;
            continue;
        }
        i += 1;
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
        let entries = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("read source directory {}: {e}", dir.display()));
        for entry in entries {
            let entry =
                entry.unwrap_or_else(|e| panic!("read dir entry in {}: {e}", dir.display()));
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
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read Rust source {}: {e}", path.display()));
            for norm in extract_non_test_particle_literals(&text) {
                if install.contains_resource(&norm) {
                    found.insert(norm);
                }
            }
        }
    }
    found
}

/// Scan `libserver.so` and `libclient.so` for installed gameplay particle root paths that are
/// not already transitive children of tracked ledger systems. Panics if either library cannot
/// be read or yields zero installed gameplay particle paths.
fn library_gameplay_systems(
    dota_dir: &Path,
    install: &Install,
    tracked_roots: &BTreeSet<String>,
) -> BTreeMap<String, BTreeSet<&'static str>> {
    let bin_dir = dota_dir.join("bin/linuxsteamrt64");
    let mut hits: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for lib in ["libserver.so", "libclient.so"] {
        let path = bin_dir.join(lib);
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("read game library {}: {e}", path.display()));
        let mut lib_hits = 0usize;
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
                && let Some(norm) = ParticleCoverage::normalize_path(raw)
            {
                let top_dir = norm
                    .strip_prefix("particles/")
                    .and_then(|s| s.split('/').next())
                    .unwrap_or("");
                if !NON_GAMEPLAY_LIBRARY_DIRS.contains(&top_dir) && install.contains_resource(&norm)
                {
                    hits.entry(norm).or_default().insert(lib);
                    lib_hits += 1;
                }
            }
            pos = end.max(start + 1);
        }
        assert!(
            lib_hits > 0,
            "expected at least one installed gameplay particle path in {}",
            path.display()
        );
    }
    let tree = ParticleCoverage::expand_tree(install, tracked_roots)
        .expect("expand tracked particle child trees");
    hits.retain(|path, _| tracked_roots.contains(path) || !tree.contains(path));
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
    assert!(
        !map_keys.is_empty(),
        "map entity particle scan must be non-empty"
    );
    assert!(
        !code_systems.is_empty(),
        "repository source particle scan must be non-empty"
    );
    assert!(
        !library_keys.is_empty(),
        "game library gameplay particle scan must be non-empty"
    );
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
# max_untested_settings: 2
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
# max_untested_settings: 1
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
# max_untested_settings: 2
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
# max_untested_settings: 2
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
# max_untested_settings: 2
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
# max_untested_settings: 2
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
# max_untested_settings: 2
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
# max_untested_settings: 2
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

    // Untested stage settings count fails both ways (regression and tighten ratchet).
    assert!(parsed.verify_untested_settings(2).is_ok());
    assert!(parsed.verify_untested_settings(3).is_err());
    assert!(parsed.verify_untested_settings(1).is_err());
    let regressed_untested =
        base.replace("# max_untested_settings: 2", "# max_untested_settings: 3");
    assert!(ParticleCoverage::check(base, &regressed_untested).is_err());
}

#[test]
fn source_scan_skips_cfg_test_items_without_dropping_following_code() {
    let sample = r##"
        pub struct Stage {
            #[cfg(test)]
            pub test_only_field: &'static str,
            pub real_field: &'static str,
        }
        #[cfg(test)]
        #[path = "effects/tests/dummy.rs"]
        mod dummy;
        #[cfg(test)]
        fn helper() {
            let _ = "particles/test_only_inside_fn.vpcf";
        }
        pub const REAL_AFTER_TESTS: &str = "particles/generic_gameplay/real_after.vpcf";
        #[cfg(test)]
        mod tests {
            const SKIP: &str = "particles/test_only_inside_mod.vpcf";
        }
        pub const REAL_AFTER_MOD: &str = r#"particles/generic_gameplay/real_raw.vpcf"#;
    "##;
    let found = extract_non_test_particle_literals(sample);
    assert_eq!(
        found,
        BTreeSet::from([
            "particles/generic_gameplay/real_after.vpcf".to_owned(),
            "particles/generic_gameplay/real_raw.vpcf".to_owned(),
        ])
    );
}

fn value_to_i64(value: &heatel::kv3::Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|u| i64::try_from(u).ok()))
}

fn cp_field(stage: &heatel::kv3::Value, key: &str, default: i64) -> Option<u8> {
    let value = stage.get(key).and_then(value_to_i64).unwrap_or(default);
    u8::try_from(value).ok().filter(|&cp| cp < 64)
}

fn i64_field(stage: &heatel::kv3::Value, key: &str, default: i64) -> i64 {
    stage.get(key).and_then(value_to_i64).unwrap_or(default)
}

fn insert_cp_range(out: &mut BTreeSet<u8>, first: i64, count: i64) {
    let capped = count.clamp(0, 64);
    for offset in 0..capped {
        if let Ok(cp) = u8::try_from(first.saturating_add(offset))
            && cp < 64
        {
            out.insert(cp);
        }
    }
}

fn written_control_points(
    root: &heatel::kv3::Value,
) -> (BTreeSet<u8>, BTreeMap<i64, BTreeSet<u8>>) {
    use heatel::kv3::Value;
    let mut own = BTreeSet::new();
    let mut children: BTreeMap<i64, BTreeSet<u8>> = BTreeMap::new();
    for list in ["m_PreEmissionOperators", "m_Operators"] {
        for stage in root.get(list).map(Value::slice).unwrap_or_default() {
            if stage.get("m_bDisableOperator").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(class) = stage.str_field("_class") else {
                continue;
            };
            match class {
                "C_OP_SetControlPointPositions" => {
                    for (key, default) in
                        [("m_nCP1", 1), ("m_nCP2", 2), ("m_nCP3", 3), ("m_nCP4", 4)]
                    {
                        if let Some(cp) = cp_field(stage, key, default) {
                            own.insert(cp);
                        }
                    }
                }
                "C_OP_SetSingleControlPointPosition"
                | "C_OP_SetControlPointToCenter"
                | "C_OP_SetRandomControlPointPosition" => {
                    if let Some(cp) = cp_field(stage, "m_nCP1", 1) {
                        own.insert(cp);
                    }
                }
                "C_OP_SetControlPointFromObjectScale" | "C_OP_SetControlPointToCPVelocity" => {
                    if let Some(cp) = cp_field(stage, "m_nCPOutput", 1) {
                        own.insert(cp);
                    }
                }
                "C_OP_HSVShiftToCP" => {
                    if let Some(cp) = cp_field(stage, "m_nOutputCP", 62) {
                        own.insert(cp);
                    }
                }
                "C_OP_RemapCPtoCP" => {
                    if let Some(cp) = cp_field(stage, "m_nOutputControlPoint", 0) {
                        own.insert(cp);
                    }
                }
                "C_OP_SetControlPointFieldToScalarExpression"
                | "C_OP_DistanceBetweenCPsToCP"
                | "C_OP_SetControlPointToVectorExpression"
                | "C_OP_CPOffsetToPercentageBetweenCPs" => {
                    if let Some(cp) = cp_field(stage, "m_nOutputCP", 2) {
                        own.insert(cp);
                    }
                }
                "C_OP_RemapSpeedtoCP" => {
                    if let Some(cp) = cp_field(stage, "m_nOutControlPointNumber", -1) {
                        own.insert(cp);
                    }
                }
                "C_OP_RemapAverageScalarValuetoCP" | "C_OP_RemapVectortoCP" => {
                    if let Some(cp) = cp_field(stage, "m_nOutControlPointNumber", 0) {
                        own.insert(cp);
                    }
                }
                "C_OP_SetControlPointToImpactPoint" => {
                    if let Some(cp) = cp_field(stage, "m_nCPOut", 1) {
                        own.insert(cp);
                    }
                }
                "C_OP_SetControlPointToWaterSurface" => {
                    if let Some(cp) = cp_field(stage, "m_nDestCP", 1) {
                        own.insert(cp);
                    }
                }
                "C_OP_ForceControlPointStub" => {
                    if let Some(cp) = cp_field(stage, "m_ControlPoint", 0) {
                        own.insert(cp);
                    }
                }
                "C_OP_SetControlPointsToParticle" => {
                    let first = i64_field(stage, "m_nFirstControlPoint", 0);
                    let count = i64_field(stage, "m_nNumControlPoints", 1);
                    insert_cp_range(&mut own, first, count);
                }
                "C_OP_SetControlPointsToModelParticles" => {
                    let first = i64_field(stage, "m_nFirstControlPoint", 0);
                    insert_cp_range(&mut own, first, 16);
                }
                "C_OP_SetParentControlPointsToChildCP" => {
                    let group = i64_field(stage, "m_nChildGroupID", 0);
                    let first = i64_field(stage, "m_nChildControlPoint", 0);
                    let count = i64_field(stage, "m_nNumControlPoints", 1);
                    insert_cp_range(children.entry(group).or_default(), first, count);
                }
                "C_OP_SetChildControlPoints" | "C_OP_SetPerChildControlPoint" => {
                    let group = i64_field(stage, "m_nChildGroupID", 0);
                    let first = i64_field(stage, "m_nFirstControlPoint", 0);
                    let count = i64_field(stage, "m_nNumControlPoints", 1);
                    insert_cp_range(children.entry(group).or_default(), first, count);
                }
                _ => {}
            }
        }
    }
    (own, children)
}

fn extract_input_cps(value: &heatel::kv3::Value, out: &mut BTreeSet<u8>) {
    let Some(obj) = value.as_object() else {
        return;
    };
    if let Some(ty) = value.str_field("m_nType") {
        match ty {
            "PF_TYPE_CONTROL_POINT_COMPONENT"
            | "PF_TYPE_CONTROL_POINT_CHANGE_AGE"
            | "PF_TYPE_CONTROL_POINT_SPEED"
            | "PF_TYPE_CONTROL_POINT_COUNT"
            | "PVEC_TYPE_CP_DELTA"
            | "PVEC_TYPE_CP_VALUE"
            | "PVEC_TYPE_CP_RELATIVE_POSITION"
            | "PVEC_TYPE_CP_RELATIVE_DIR"
            | "PVEC_TYPE_CP_RELATIVE_RANDOM_POSITION" => {
                if let Some(cp) = cp_field(value, "m_nControlPoint", 0) {
                    out.insert(cp);
                }
            }
            "PVEC_TYPE_FLOAT_COMPONENTS" => {
                for key in [
                    "m_FloatComponentX",
                    "m_FloatComponentY",
                    "m_FloatComponentZ",
                ] {
                    if let Some(sub) = obj.get(key) {
                        extract_input_cps(sub, out);
                    }
                }
            }
            ty if ty.starts_with("PVEC_TYPE_FLOAT_INTERP_") => {
                if let Some(sub) = obj.get("m_FloatInterp") {
                    extract_input_cps(sub, out);
                }
            }
            _ => {}
        }
    }
}

fn record_cp_read(
    out: &mut BTreeMap<u8, (BTreeSet<&'static str>, BTreeSet<String>)>,
    cp: u8,
    kind: &'static str,
    class: &str,
) {
    let entry = out.entry(cp).or_default();
    entry.0.insert(kind);
    entry.1.insert(class.to_owned());
}

fn check_stage_inputs(
    out: &mut BTreeMap<u8, (BTreeSet<&'static str>, BTreeSet<String>)>,
    stage: &heatel::kv3::Value,
    keys: &[&str],
    kind: &'static str,
    class: &str,
) {
    for key in keys {
        if let Some(val) = stage.get(key) {
            let mut cps = BTreeSet::new();
            extract_input_cps(val, &mut cps);
            for cp in cps {
                record_cp_read(out, cp, kind, class);
            }
        }
    }
}

fn stage_size_count_life_reads(
    root: &heatel::kv3::Value,
    out: &mut BTreeMap<u8, (BTreeSet<&'static str>, BTreeSet<String>)>,
) {
    use heatel::kv3::Value;

    for list in [
        "m_PreEmissionOperators",
        "m_Emitters",
        "m_Initializers",
        "m_Operators",
        "m_ForceGenerators",
        "m_Constraints",
        "m_Renderers",
    ] {
        for stage in root.get(list).map(Value::slice).unwrap_or_default() {
            if stage.get("m_bDisableOperator").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(class) = stage.str_field("_class") else {
                continue;
            };
            match class {
                "C_OP_InstantaneousEmitter" => {
                    check_stage_inputs(out, stage, &["m_nParticlesToEmit"], "count", class);
                    if let Some(cp) = cp_field(stage, "m_nSnapshotControlPoint", -1) {
                        record_cp_read(out, cp, "count", class);
                    }
                }
                "C_OP_ContinuousEmitter" => {
                    check_stage_inputs(out, stage, &["m_flEmitRate"], "count", class);
                    check_stage_inputs(out, stage, &["m_flEmissionDuration"], "life", class);
                    if let Some(cp) = cp_field(stage, "m_nSnapshotControlPoint", -1) {
                        record_cp_read(out, cp, "count", class);
                    }
                }
                "C_OP_MaintainEmitter" => {
                    check_stage_inputs(
                        out,
                        stage,
                        &["m_nParticlesToMaintain", "m_flScale", "m_flEmissionRate"],
                        "count",
                        class,
                    );
                    check_stage_inputs(out, stage, &["m_flEmissionDuration"], "life", class);
                    if let Some(cp) = cp_field(stage, "m_nSnapshotControlPoint", -1) {
                        record_cp_read(out, cp, "count", class);
                    }
                }
                "C_OP_StopAfterCPDuration" => {
                    check_stage_inputs(out, stage, &["m_flDuration"], "life", class);
                }
                "C_OP_EndCapTimedDecay" => {
                    check_stage_inputs(out, stage, &["m_flDecayTime"], "life", class);
                }
                "C_INIT_RandomLifeTime" => {
                    check_stage_inputs(
                        out,
                        stage,
                        &["m_fLifetimeMin", "m_fLifetimeMax"],
                        "life",
                        class,
                    );
                }
                "C_INIT_RadiusFromCPObject" => {
                    if let Some(cp) = cp_field(stage, "m_nControlPoint", 0) {
                        record_cp_read(out, cp, "size", class);
                    }
                }
                "C_INIT_RingWave" => {
                    check_stage_inputs(
                        out,
                        stage,
                        &["m_flInitialRadius", "m_flThickness"],
                        "size",
                        class,
                    );
                    check_stage_inputs(out, stage, &["m_flParticlesPerOrbit"], "count", class);
                }
                "C_INIT_CreateWithinSphereTransform" | "C_INIT_CreateWithinSphere" => {
                    check_stage_inputs(
                        out,
                        stage,
                        &["m_fRadiusMin", "m_fRadiusMax", "m_vecDistanceBias"],
                        "size",
                        class,
                    );
                }
                "C_INIT_CreateWithinBox" => {
                    check_stage_inputs(out, stage, &["m_vecMin", "m_vecMax"], "size", class);
                }
                "C_INIT_RandomRadius" => {
                    check_stage_inputs(
                        out,
                        stage,
                        &["m_flRadiusMin", "m_flRadiusMax"],
                        "size",
                        class,
                    );
                }
                "C_OP_InterpolateRadius" => {
                    check_stage_inputs(
                        out,
                        stage,
                        &["m_flStartScale", "m_flEndScale"],
                        "size",
                        class,
                    );
                }
                "C_INIT_InitFloat" | "C_OP_SetFloat" => {
                    let field = i64_field(stage, "m_nOutputField", 3);
                    if field == 1 {
                        check_stage_inputs(out, stage, &["m_InputValue"], "life", class);
                    } else if field == 3 || field == 10 {
                        check_stage_inputs(out, stage, &["m_InputValue"], "size", class);
                    }
                }
                "C_INIT_RemapCPtoScalar" | "C_OP_RemapCPtoScalar" => {
                    let field = i64_field(stage, "m_nFieldOutput", 3);
                    let kind = if field == 1 {
                        Some("life")
                    } else if field == 3 || field == 10 {
                        Some("size")
                    } else {
                        None
                    };
                    if let Some(kind) = kind
                        && let Some(cp) = cp_field(stage, "m_nCPInput", 0)
                    {
                        record_cp_read(out, cp, kind, class);
                    }
                }
                "C_INIT_SetAttributeToScalarExpression" | "C_OP_SetAttributeToScalarExpression" => {
                    let field = i64_field(stage, "m_nOutputField", 3);
                    if field == 1 {
                        check_stage_inputs(
                            out,
                            stage,
                            &["m_flInput1", "m_flInput2"],
                            "life",
                            class,
                        );
                    } else if field == 3 || field == 10 {
                        check_stage_inputs(
                            out,
                            stage,
                            &["m_flInput1", "m_flInput2"],
                            "size",
                            class,
                        );
                    }
                }
                "C_OP_RampScalarLinear"
                | "C_OP_RampScalarLinearSimple"
                | "C_OP_RampScalarSpline" => {
                    let field = i64_field(stage, "m_nField", 3);
                    let kind = if field == 1 {
                        Some("life")
                    } else if field == 3 || field == 10 {
                        Some("size")
                    } else {
                        None
                    };
                    if let Some(kind) = kind {
                        check_stage_inputs(
                            out,
                            stage,
                            &["m_RateMin", "m_RateMax", "m_Rate"],
                            kind,
                            class,
                        );
                    }
                }
                "C_OP_RenderSprites"
                | "C_OP_RenderRopes"
                | "C_OP_RenderTrails"
                | "C_OP_RenderProjected"
                | "C_OP_RenderDeferredLight"
                | "C_OP_RenderModels" => {
                    check_stage_inputs(
                        out,
                        stage,
                        &[
                            "m_flRadiusScale",
                            "m_flLengthScale",
                            "m_flMinSize",
                            "m_flMaxSize",
                            "m_flSizeScale",
                            "m_flLightRadius",
                        ],
                        "size",
                        class,
                    );
                }
                _ => {}
            }
        }
    }
}

struct CachedNode {
    group_id: i64,
    own_written: BTreeSet<u8>,
    child_written: BTreeMap<i64, BTreeSet<u8>>,
    reads: BTreeMap<u8, (BTreeSet<&'static str>, BTreeSet<String>)>,
    children: Vec<String>,
}

fn load_system_graph_cache(
    install: &Install,
    roots: &BTreeSet<String>,
) -> BTreeMap<String, CachedNode> {
    let mut cache: BTreeMap<String, CachedNode> = BTreeMap::new();
    let mut frontier: Vec<String> = roots.iter().cloned().collect();
    let mut queued: BTreeSet<String> = roots.clone();
    while !frontier.is_empty() {
        let loaded: Vec<(String, Option<CachedNode>)> = frontier
            .par_iter()
            .map(|path| {
                let Ok(bytes) = install.read(&format!("{path}_c")) else {
                    return (path.clone(), None);
                };
                let Ok(resource) = Resource::parse(&bytes) else {
                    return (path.clone(), None);
                };
                let Some(Ok(doc)) = resource.kv3(b"DATA") else {
                    return (path.clone(), None);
                };
                let group_id = i64_field(&doc.root, "m_nGroupID", 0);
                let (own_written, child_written) = written_control_points(&doc.root);
                let mut reads = BTreeMap::new();
                stage_size_count_life_reads(&doc.root, &mut reads);
                let children = ParticleCoverage::enabled_children(&doc.root);
                (
                    path.clone(),
                    Some(CachedNode {
                        group_id,
                        own_written,
                        child_written,
                        reads,
                        children,
                    }),
                )
            })
            .collect();
        let mut next = Vec::new();
        for (path, node) in loaded {
            if let Some(node) = node {
                for child in &node.children {
                    if queued.insert(child.clone()) {
                        next.push(child.clone());
                    }
                }
                cache.insert(path, node);
            }
        }
        frontier = next;
    }
    cache
}

fn collect_unset_reads_in_tree(
    cache: &BTreeMap<String, CachedNode>,
    node_path: &str,
    inherited: &BTreeSet<u8>,
    ancestors: &mut BTreeSet<String>,
    out: &mut BTreeMap<u8, (BTreeSet<&'static str>, BTreeSet<String>)>,
) {
    if !ancestors.insert(node_path.to_owned()) {
        return;
    }
    let Some(node) = cache.get(node_path) else {
        ancestors.remove(node_path);
        return;
    };
    let mut available = inherited.clone();
    available.extend(&node.own_written);
    for (&cp, (kinds, classes)) in &node.reads {
        if !available.contains(&cp) {
            let entry = out.entry(cp).or_default();
            entry.0.extend(kinds.iter().copied());
            entry.1.extend(classes.iter().cloned());
        }
    }
    for child_path in &node.children {
        let mut child_available = available.clone();
        if !node.child_written.is_empty() {
            let group = cache.get(child_path).map_or(0, |c| c.group_id);
            if let Some(extra) = node.child_written.get(&group) {
                child_available.extend(extra);
            }
        }
        collect_unset_reads_in_tree(cache, child_path, &child_available, ancestors, out);
    }
    ancestors.remove(node_path);
}

struct ParsedEffectRow {
    trigger: String,
    subject: String,
    system: String,
    available: BTreeSet<u8>,
}

fn parse_effects_rows(effects_tsv: &str) -> Result<Vec<ParsedEffectRow>, String> {
    use gemdota_assets::{Trigger, parse_cue_row};

    let mut parsed_rows = Vec::new();
    for entry in gemdota_assets::tsv::rows(effects_tsv) {
        let Some([trigger, subject, _owner, system, _end, _points_col, _seen]) = entry.exact::<7>()
        else {
            return Err(format!(
                "effects.tsv:{}: expected 7 columns: {}",
                entry.line, entry.raw
            ));
        };
        let Some(row) = parse_cue_row(&entry.cols) else {
            return Err(format!(
                "effects.tsv:{}: failed to parse cue row: {}",
                entry.line, entry.raw
            ));
        };
        let mut available = BTreeSet::from([0_u8]);
        match row.cue.on {
            Trigger::Flight => {
                available.insert(1);
            }
            Trigger::Homing | Trigger::Orb => {
                available.extend([1, 2, 3, 9]);
            }
            _ => {}
        }
        available.extend(row.cue.points.iter().map(|p| p.index));
        available.extend(row.cue.caught.iter().map(|p| p.index));
        parsed_rows.push(ParsedEffectRow {
            trigger: trigger.to_owned(),
            subject: subject.to_owned(),
            system: system.to_owned(),
            available,
        });
    }
    Ok(parsed_rows)
}

#[test]
fn unset_size_count_life_control_points_match_shrink_only_baseline() {
    let dota_dir = super::dota_dir();
    let core_dir = dota_dir.parent().expect("dota parent").join("core");
    let mut install = Install::open(&dota_dir).expect("open install");
    if core_dir.join("pak01_dir.vpk").is_file() {
        install = install.with_core(&core_dir).expect("mount core pak01");
    }

    let effects_tsv = include_str!("../../data/effects.tsv");
    let all_rows = parse_effects_rows(effects_tsv)
        .unwrap_or_else(|err| panic!("every row in effects.tsv must parse cleanly: {err}"));
    let mut roots = BTreeSet::new();
    let mut parsed_rows = Vec::new();
    for row in all_rows {
        if !install.contains_resource(&row.system) {
            continue;
        }
        roots.insert(row.system.clone());
        parsed_rows.push(row);
    }

    let cache = load_system_graph_cache(&install, &roots);
    let mut observed: BTreeMap<(String, String, String, u8), String> = BTreeMap::new();
    for row in parsed_rows {
        let mut unset = BTreeMap::new();
        let mut ancestors = BTreeSet::new();
        collect_unset_reads_in_tree(
            &cache,
            &row.system,
            &row.available,
            &mut ancestors,
            &mut unset,
        );
        for (cp, (kinds, _classes)) in unset {
            let key = (
                row.trigger.clone(),
                row.subject.clone(),
                row.system.clone(),
                cp,
            );
            let mut merged: BTreeSet<&str> = kinds;
            if let Some(prev) = observed.get(&key) {
                for k in prev.split(',') {
                    if matches!(k, "count" | "life" | "size") {
                        merged.insert(match k {
                            "count" => "count",
                            "life" => "life",
                            _ => "size",
                        });
                    }
                }
            }
            let kind_str = merged.into_iter().collect::<Vec<_>>().join(",");
            observed.insert(key, kind_str);
        }
    }

    let baseline = include_str!("../../coverage/points.tsv");
    let (max_unset, max_zero) =
        Coverage::validate_points_baseline(baseline).expect("validate coverage/points.tsv");
    Coverage::verify_points_baseline(baseline, &observed)
        .expect("unset size/count/life control points must match coverage/points.tsv");
    println!(
        "points_coverage: observed={}, max_unset={}, max_zero={}",
        observed.len(),
        max_unset,
        max_zero
    );
}

#[test]
fn points_baseline_ratchet_enforces_two_way_match_and_allows_zero_opt_in() {
    let base = "\
# max_unset: 2
# max_zero: 0
# trigger\tsubject\tsystem\tpoint\tkind\tstatus\treason
cast\tspell_a\tparticles/a.vpcf\t1\tsize\tunset\tC_INIT_RingWave reads radius from CP 1
flight\tspell_b\tparticles/b.vpcf\t2\tcount\tunset\tC_OP_InstantaneousEmitter reads count from CP 2
";
    assert_eq!(Coverage::validate_points_baseline(base).unwrap(), (2, 0));

    let observed = BTreeMap::from([
        (
            (
                "cast".to_owned(),
                "spell_a".to_owned(),
                "particles/a.vpcf".to_owned(),
                1,
            ),
            "size".to_owned(),
        ),
        (
            (
                "flight".to_owned(),
                "spell_b".to_owned(),
                "particles/b.vpcf".to_owned(),
                2,
            ),
            "count".to_owned(),
        ),
    ]);
    assert!(Coverage::verify_points_baseline(base, &observed).is_ok());

    // Removing 1 row from the baseline fails (even if header ceiling is lowered).
    let removed_one = "\
# max_unset: 1
# max_zero: 0
# trigger\tsubject\tsystem\tpoint\tkind\tstatus\treason
cast\tspell_a\tparticles/a.vpcf\t1\tsize\tunset\tC_INIT_RingWave reads radius from CP 1
";
    assert!(Coverage::verify_points_baseline(removed_one, &observed).is_err());

    // Adding 1 extra/unneeded row to the baseline fails (even if header ceiling is raised).
    let added_one = "\
# max_unset: 3
# max_zero: 0
# trigger\tsubject\tsystem\tpoint\tkind\tstatus\treason
cast\tspell_a\tparticles/a.vpcf\t1\tsize\tunset\tC_INIT_RingWave reads radius from CP 1
cast\tspell_c\tparticles/c.vpcf\t3\tlife\tunset\tC_OP_StopAfterCPDuration reads life from CP 3
flight\tspell_b\tparticles/b.vpcf\t2\tcount\tunset\tC_OP_InstantaneousEmitter reads count from CP 2
";
    assert!(Coverage::verify_points_baseline(added_one, &observed).is_err());
    assert!(Coverage::check_points_ratchet(base, added_one).is_err());

    // Explicit `zero` opt-in shrinks max_unset and is accepted (never refused).
    let opted_zero = "\
# max_unset: 1
# max_zero: 1
# trigger\tsubject\tsystem\tpoint\tkind\tstatus\treason
cast\tspell_a\tparticles/a.vpcf\t1\tsize\tunset\tC_INIT_RingWave reads radius from CP 1
flight\tspell_b\tparticles/b.vpcf\t2\tcount\tzero\treal match leaves CP 2 at zero on launch
";
    assert!(Coverage::verify_points_baseline(opted_zero, &observed).is_ok());
    assert!(Coverage::check_points_ratchet(base, opted_zero).is_ok());

    // Regressing a `zero` opt-in back to `unset` fails closed.
    assert!(Coverage::check_points_ratchet(opted_zero, base).is_err());

    // Line 1 must declare `# max_unset:` and blank lines or `missing\t` rows fail closed.
    let wrong_line1 = "# comment\n# max_unset: 0\n# max_zero: 0\n";
    assert!(Coverage::validate_points_baseline(wrong_line1).is_err());
    let blank_line = "# max_unset: 0\n# max_zero: 0\n\n";
    assert!(Coverage::validate_points_baseline(blank_line).is_err());

    // `N=0,0,0` in effects.tsv parses cleanly and marks point N as set, while invalid syntax
    // (such as `1=zero` or wrong column count) fails closed rather than silently skipping the row.
    let valid_zero_vec = "cast\titem_veil_of_discord\titem_veil_of_discord\tparticles/items2_fx/veil_of_discord.vpcf\tout\t0=point 1=0,0,0\tcode\n";
    let parsed = parse_effects_rows(valid_zero_vec).expect("0,0,0 opt-in must parse");
    assert_eq!(parsed.len(), 1);
    assert!(parsed[0].available.contains(&1));

    let invalid_zero_word = "cast\titem_veil_of_discord\titem_veil_of_discord\tparticles/items2_fx/veil_of_discord.vpcf\tout\t0=point 1=zero\tcode\n";
    assert!(parse_effects_rows(invalid_zero_word).is_err());

    let bad_cols = "cast\tonly_two_columns\n";
    assert!(parse_effects_rows(bad_cols).is_err());
}
