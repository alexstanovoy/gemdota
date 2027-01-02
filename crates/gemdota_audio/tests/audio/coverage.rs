use heatel::{Budget, DirSource, Resource, Vpk, sound::SoundEventGraph};
use std::collections::BTreeSet;

#[test]
#[ignore = "requires the installed game"]
fn dota_archive_operator_and_graph_inventory() {
    let src = DirSource::new(std::env::var("DOTA_DIR").unwrap());
    let pak = Vpk::open(&src, "pak01_dir.vpk").unwrap();
    let mut graph = SoundEventGraph::default();
    let mut budget = Budget::new(32 << 20);
    let mut paths: Vec<_> = pak
        .entries()
        .map(|e| e.path())
        .filter(|p| p.ends_with(".vsndstck_c") || p.ends_with(".vmix_c"))
        .collect();
    paths.sort();
    let mut processors = BTreeSet::new();
    let mut unique_commands = BTreeSet::new();
    for path in &paths {
        let bytes = pak.read_file(&src, path).unwrap();
        let resource = Resource::parse(&bytes).unwrap();
        if path.ends_with(".vsndstck_c") {
            graph.read_stacks(&resource, &mut budget).unwrap();
        } else {
            let root = resource.data().unwrap().unwrap();
            let data = root.get("Graphs").unwrap().as_array().unwrap();
            for g in data {
                let classes: Vec<_> = g
                    .get("m_Processors")
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|p| p.get("_class")?.as_str())
                    .collect();
                let commands: BTreeSet<_> = g
                    .get("m_MixCommands")
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|p| p.get("command")?.as_str())
                    .collect();
                processors.extend(classes.into_iter().map(str::to_owned));
                unique_commands.extend(commands.into_iter().map(str::to_owned));
            }
        }
    }
    assert_eq!(processors.len(), 5);
    assert!(processors.contains("CVMixSteamAudioHRTFProcessorDesc"));
    assert!(unique_commands.contains("CMD_SUBMIX_GENERATE_SIDECHAIN"));
    let mut kinds = BTreeSet::new();
    let mut slots = 0;
    for name in graph.stack_names() {
        for op in graph.stack_operators(name, &mut budget).unwrap().unwrap() {
            kinds.insert(op.kind);
            slots += 1;
        }
    }
    assert_eq!(
        (paths.len(), graph.stack_names().len(), slots, kinds.len()),
        (8, 75, 947, 58)
    );
}

#[cfg(feature = "cook")]
mod multi_match_guard {
    use crate::support::Install;
    use gemdota_audio::{Bindings, Catalog, Cooker, Routing, Trigger};
    use std::collections::{BTreeMap, BTreeSet};

    const REPLAY_EVENTS_TSV: &str = include_str!("../../data/replay_events.tsv");
    const UNRAISED_TRIGGERS: [Trigger; 2] = [Trigger::ModifierApplied, Trigger::ModifierRemoved];

    /// Shrink-only baseline for multi-match replay events (`matches > 1` in `replay_events.tsv`)
    /// that lack a raised binding in `Bindings`. Line 1 carries `# max_unraised: <N>`.
    const UNRAISED_MULTI_MATCH_BASELINE: &str = "\
# max_unraised: 0
# event\tmatches\treason
";

    fn parse_unraised_baseline(text: &str) -> Result<(usize, BTreeMap<String, String>), String> {
        let first = text
            .lines()
            .next()
            .ok_or_else(|| "empty unraised multi-match baseline".to_owned())?
            .trim();
        let max_unraised = first
            .strip_prefix("# max_unraised:")
            .ok_or_else(|| "line 1 must declare # max_unraised:".to_owned())?
            .trim()
            .parse::<usize>()
            .map_err(|_| "invalid # max_unraised: header".to_owned())?;

        let mut rows = BTreeMap::new();
        let mut prev = String::new();
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            let [event, matches_raw, reason] = cols.as_slice() else {
                return Err(format!("line {}: expected 3 tab columns", idx + 1));
            };
            let matches = matches_raw
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("line {}: invalid match count", idx + 1))?;
            if matches <= 1 {
                return Err(format!("line {}: expected matches > 1", idx + 1));
            }
            if reason.trim().len() < 8 {
                return Err(format!("line {}: empty or short reason", idx + 1));
            }
            let key = event.to_ascii_lowercase();
            if key <= prev {
                return Err(format!("line {}: rows must be strictly sorted", idx + 1));
            }
            prev = key.clone();
            rows.insert(key, reason.trim().to_owned());
        }
        if rows.len() != max_unraised {
            return Err(format!(
                "unraised baseline count {} differs from # max_unraised: {max_unraised}",
                rows.len()
            ));
        }
        Ok((max_unraised, rows))
    }

    fn verify_unraised_baseline(
        baseline_text: &str,
        observed: &BTreeSet<String>,
    ) -> Result<(), String> {
        let (_, baseline) = parse_unraised_baseline(baseline_text)?;
        let missing: Vec<&String> = observed
            .iter()
            .filter(|ev| !baseline.contains_key(*ev))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "multi-match replay sound(s) without a raised binding ({}): {:?}",
                missing.len(),
                &missing[..missing.len().min(20)]
            ));
        }
        let stale: Vec<&String> = baseline
            .keys()
            .filter(|ev| !observed.contains(*ev))
            .collect();
        if !stale.is_empty() {
            return Err(format!(
                "stale multi-match unraised baseline entry/entries — shrink baseline ({}): {:?}",
                stale.len(),
                &stale[..stale.len().min(20)]
            ));
        }
        Ok(())
    }

    #[test]
    fn multi_match_replay_events_stand_on_raised_bindings() {
        let install = Install::open();
        let mut read = |path: &str| {
            let compiled = path.ends_with(".vsndevts") || path.ends_with(".vrman");
            let suffix = if compiled { "_c" } else { "" };
            install.read(&format!("{path}{suffix}"))
        };
        let mut cook = Cooker::default();
        cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
            .expect("sound manifest");
        let mut bindings = Bindings::read(&mut read).expect("stock bindings");
        bindings.load_units(&mut cook, &mut read);
        bindings.resolve(&cook);

        let raised: Vec<Trigger> = bindings
            .coverage()
            .into_keys()
            .filter(|trigger| !UNRAISED_TRIGGERS.contains(trigger))
            .collect();
        let roots = raised.iter().flat_map(|trigger| {
            let subjects = bindings.subjects(*trigger);
            subjects.flat_map(|subject| bindings.events(*trigger, subject))
        });
        let catalog = Catalog::compile(&cook.graph, Routing::default(), roots).expect("catalog");

        let mut multi_match_events = BTreeSet::new();
        for line in REPLAY_EVENTS_TSV.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            let [_edge, _key, event, _source, _starts, matches_raw, _example] = cols.as_slice()
            else {
                continue;
            };
            if matches_raw.parse::<usize>().is_ok_and(|n| n > 1) {
                multi_match_events.insert(event.to_ascii_lowercase());
            }
        }
        assert!(
            !multi_match_events.is_empty(),
            "replay_events.tsv must contain multi-match events"
        );
        let unraised: BTreeSet<String> = multi_match_events
            .iter()
            .filter(|event| catalog.event(event).is_none())
            .cloned()
            .collect();
        println!(
            "multi_match_replay_events: total={}, unraised={}",
            multi_match_events.len(),
            unraised.len()
        );
        verify_unraised_baseline(UNRAISED_MULTI_MATCH_BASELINE, &unraised)
            .expect("multi-match replay events must stand on raised bindings");
    }

    #[test]
    fn multi_match_replay_guard_fails_both_ways() {
        let base = "\
# max_unraised: 1
# event\tmatches\treason
Hero_Sample.Cast\t5\tmodifier trigger not raised yet
";
        let exact = BTreeSet::from(["hero_sample.cast".to_owned()]);
        assert!(verify_unraised_baseline(base, &exact).is_ok());

        // Removing 1 row from baseline (observed has 1, baseline has 0) -> fails.
        let removed = "# max_unraised: 0\n# event\tmatches\treason\n";
        assert!(verify_unraised_baseline(removed, &exact).is_err());

        // Adding 1 extra/unneeded row to baseline (observed has 0, baseline has 1) -> fails.
        assert!(verify_unraised_baseline(base, &BTreeSet::new()).is_err());

        // Wrong header ceiling fails closed.
        let bad_head = "# max_unraised: 2\nHero_Sample.Cast\t5\tmodifier trigger not raised yet\n";
        assert!(parse_unraised_baseline(bad_head).is_err());
    }
}
