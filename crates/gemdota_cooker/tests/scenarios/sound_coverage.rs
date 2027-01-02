//! Which sound events of the installed game nothing here starts, each with a reason. The ledger may
//! only shrink: an event that is bound leaves it, and one that a build adds must be looked at.
use gemdota_audio::{
    Bindings, Catalog, Cooker, Definition, Evidence, Routing, Trigger, marker_name,
};
use gemdota_cooker::Install;
use heatel::{Resource, anim::AnimationSet, keyvalues};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

const LEDGER: &str = include_str!("../../coverage/sound_events.tsv");
const REPLAY_EVENTS: &str = include_str!("../../../gemdota_audio/data/replay_events.tsv");
const STATUSES: [&str; 7] = [
    "cosmetic", "needed", "open", "retired", "seasonal", "silent", "unnamed",
];

struct ParsedLedger {
    rows: BTreeMap<String, String>,
    cosmetic_in_library: BTreeMap<String, String>,
    recorded_unheard: BTreeMap<String, (usize, String)>,
    max_cosmetic_in_library: usize,
    max_recorded_unheard: usize,
}

/// Read a ledger: the status of each event, in lower case, plus its shrink-only baselines for
/// `cosmetic` events named by game libraries and unheard events started in multiple recorded
/// matches. Every row must have a reason and its place in the order, and every count must match
/// the header.
fn parse_ledger(ledger: &str) -> Result<ParsedLedger, String> {
    let mut rows = BTreeMap::new();
    let mut last = "";
    for row in gemdota_assets::tsv::rows(ledger) {
        let Some([event, status, reason]) = row.exact::<3>() else {
            return Err(format!(
                "line {}: not an event, a status and a reason",
                row.line
            ));
        };
        if !STATUSES.contains(&status) {
            return Err(format!("{event}: no such status as {status}"));
        }
        if reason.trim().len() < 8 {
            return Err(format!("{event}: no reason"));
        }
        if event <= last {
            return Err(format!("{event}: out of order"));
        }
        last = event;
        if rows
            .insert(event.to_ascii_lowercase(), status.to_owned())
            .is_some()
        {
            return Err(format!("{event}: listed twice"));
        }
    }
    for status in STATUSES {
        let count = rows.values().filter(|held| *held == status).count();
        let head = format!("# max_{status}: {count}");
        if !ledger.lines().any(|line| line == head) {
            return Err(format!("{count} are {status}, and the head says otherwise"));
        }
    }

    let mut max_cosmetic_in_library = None;
    let mut max_recorded_unheard = None;
    let mut cosmetic_in_library = BTreeMap::new();
    let mut recorded_unheard = BTreeMap::new();
    let mut last_cosmetic = "";
    let mut last_recorded = "";
    for line in ledger.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# max_cosmetic_in_library:") {
            max_cosmetic_in_library = Some(
                rest.trim()
                    .parse::<usize>()
                    .map_err(|_| "invalid # max_cosmetic_in_library: header".to_owned())?,
            );
        } else if let Some(rest) = trimmed.strip_prefix("# max_recorded_unheard:") {
            max_recorded_unheard = Some(
                rest.trim()
                    .parse::<usize>()
                    .map_err(|_| "invalid # max_recorded_unheard: header".to_owned())?,
            );
        } else if let Some(rest) = line.strip_prefix("# cosmetic_in_library\t") {
            let cols: Vec<&str> = rest.split('\t').collect();
            let [event, reason] = cols.as_slice() else {
                return Err(format!("cosmetic_in_library row expects 2 columns: {rest}"));
            };
            if reason.trim().len() < 8 {
                return Err(format!("{event}: cosmetic_in_library has no reason"));
            }
            if *event <= last_cosmetic {
                return Err(format!("{event}: cosmetic_in_library out of order"));
            }
            last_cosmetic = event;
            let key = event.to_ascii_lowercase();
            if rows.get(&key).map(String::as_str) != Some("cosmetic") {
                return Err(format!(
                    "{event}: cosmetic_in_library must reference a cosmetic row in the ledger"
                ));
            }
            if cosmetic_in_library
                .insert(key, reason.trim().to_owned())
                .is_some()
            {
                return Err(format!("{event}: cosmetic_in_library listed twice"));
            }
        } else if let Some(rest) = line.strip_prefix("# recorded_unheard\t") {
            let cols: Vec<&str> = rest.split('\t').collect();
            let [event, matches_raw, reason] = cols.as_slice() else {
                return Err(format!("recorded_unheard row expects 3 columns: {rest}"));
            };
            let matches = matches_raw
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("{event}: invalid recorded_unheard match count"))?;
            if matches <= 1 {
                return Err(format!(
                    "{event}: recorded_unheard requires more than one recorded match"
                ));
            }
            if reason.trim().len() < 8 {
                return Err(format!("{event}: recorded_unheard has no reason"));
            }
            if *event <= last_recorded {
                return Err(format!("{event}: recorded_unheard out of order"));
            }
            last_recorded = event;
            let key = event.to_ascii_lowercase();
            if !rows.contains_key(&key) {
                return Err(format!(
                    "{event}: recorded_unheard must reference an unheard row in the ledger"
                ));
            }
            if recorded_unheard
                .insert(key, (matches, reason.trim().to_owned()))
                .is_some()
            {
                return Err(format!("{event}: recorded_unheard listed twice"));
            }
        }
    }

    let max_cosmetic_in_library = max_cosmetic_in_library
        .ok_or_else(|| "missing # max_cosmetic_in_library: header".to_owned())?;
    let max_recorded_unheard =
        max_recorded_unheard.ok_or_else(|| "missing # max_recorded_unheard: header".to_owned())?;
    if cosmetic_in_library.len() != max_cosmetic_in_library {
        return Err(format!(
            "{} are cosmetic_in_library, and the head says {max_cosmetic_in_library}",
            cosmetic_in_library.len()
        ));
    }
    if recorded_unheard.len() != max_recorded_unheard {
        return Err(format!(
            "{} are recorded_unheard, and the head says {max_recorded_unheard}",
            recorded_unheard.len()
        ));
    }

    Ok(ParsedLedger {
        rows,
        cosmetic_in_library,
        recorded_unheard,
        max_cosmetic_in_library,
        max_recorded_unheard,
    })
}

fn read(ledger: &str) -> Result<BTreeMap<String, String>, String> {
    parse_ledger(ledger).map(|parsed| parsed.rows)
}

fn verify_cosmetic_in_library(
    ledger: &ParsedLedger,
    observed: &BTreeSet<String>,
) -> Result<(), String> {
    let missing: Vec<&String> = observed
        .iter()
        .filter(|event| !ledger.cosmetic_in_library.contains_key(*event))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "cosmetic sound event(s) named by game library missing from baseline ({}): {:?}",
            missing.len(),
            &missing[..missing.len().min(20)]
        ));
    }
    let stale: Vec<&String> = ledger
        .cosmetic_in_library
        .keys()
        .filter(|event| !observed.contains(*event))
        .collect();
    if !stale.is_empty() {
        return Err(format!(
            "stale cosmetic_in_library baseline entry/entries — shrink coverage/sound_events.tsv ({}): {:?}",
            stale.len(),
            &stale[..stale.len().min(20)]
        ));
    }
    Ok(())
}

fn verify_recorded_unheard(
    ledger: &ParsedLedger,
    observed: &BTreeSet<String>,
) -> Result<(), String> {
    let missing: Vec<&String> = observed
        .iter()
        .filter(|event| !ledger.recorded_unheard.contains_key(*event))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "recorded multi-match sound(s) without a bound line missing from baseline ({}): {:?}",
            missing.len(),
            &missing[..missing.len().min(20)]
        ));
    }
    let stale: Vec<&String> = ledger
        .recorded_unheard
        .keys()
        .filter(|event| !observed.contains(*event))
        .collect();
    if !stale.is_empty() {
        return Err(format!(
            "recorded_unheard baseline entry/entries are now heard — shrink coverage/sound_events.tsv ({}): {:?}",
            stale.len(),
            &stale[..stale.len().min(20)]
        ));
    }
    Ok(())
}

fn check_ledger_ratchet(previous: &str, current: &str) -> Result<(), String> {
    let prev = parse_ledger(previous)?;
    let curr = parse_ledger(current)?;
    if curr.max_cosmetic_in_library > prev.max_cosmetic_in_library {
        return Err("max_cosmetic_in_library ceiling increased".to_owned());
    }
    if curr.max_recorded_unheard > prev.max_recorded_unheard {
        return Err("max_recorded_unheard ceiling increased".to_owned());
    }
    for key in curr.cosmetic_in_library.keys() {
        if !prev.cosmetic_in_library.contains_key(key) {
            return Err(format!(
                "new cosmetic_in_library entry added to baseline: {key}"
            ));
        }
    }
    for key in curr.recorded_unheard.keys() {
        if !prev.recorded_unheard.contains_key(key) {
            return Err(format!(
                "new recorded_unheard entry added to baseline: {key}"
            ));
        }
    }
    Ok(())
}

/// Extract NUL-terminated printable ASCII strings (length >= 4, lowercased) from game libraries.
fn library_strings(dota_dir: &std::path::Path) -> BTreeSet<String> {
    let bin_dir = dota_dir.join("bin/linuxsteamrt64");
    let mut out = BTreeSet::new();
    for lib in ["libserver.so", "libclient.so"] {
        let Ok(bytes) = std::fs::read(bin_dir.join(lib)) else {
            continue;
        };
        let mut start = 0usize;
        for (i, &b) in bytes.iter().enumerate() {
            if b == 0 {
                if i - start >= 4
                    && bytes[start..i].iter().all(|&c| (0x21..=0x7e).contains(&c))
                    && let Ok(s) = std::str::from_utf8(&bytes[start..i])
                {
                    out.insert(s.to_ascii_lowercase());
                }
                start = i + 1;
            } else if !(0x21..=0x7e).contains(&b) {
                start = i + 1;
            }
        }
    }
    out
}

/// Whether the ledger tells of the sounds of a script.
fn is_told_of(script: &str) -> bool {
    let kinds = [
        "game_sounds_heroes/",
        "game_sounds_items.vsndevts",
        "game_sounds_creeps",
        "game_sounds_roshan",
        "game_sounds_greevils",
        "game_sounds.vsndevts",
        "game_sounds_ui",
        "game_sounds_ambient",
    ];
    script.ends_with(".vsndevts_c") && kinds.iter().any(|kind| script.contains(kind))
}

/// The sounds that the animations of heroes and units start.
fn marked(install: &Install, bindings: &Bindings) -> BTreeSet<String> {
    let script = |path: &str| {
        let bytes = install.read(path).expect("a unit script");
        keyvalues::parse_kv(keyvalues::text(&bytes).expect("text")).expect("a unit script")
    };
    let mut scripts = vec![script("scripts/npc/npc_units.txt")];
    let heroes = bindings.definitions(Definition::Hero);
    scripts.extend(heroes.map(|hero| script(&format!("scripts/npc/heroes/{hero}.txt"))));
    let units = scripts.iter().flat_map(|script| script.children());
    let units = units.flat_map(|(_, table)| table.children());
    let models: BTreeSet<&str> = units
        .filter_map(|(_, unit)| unit.nonempty("Model"))
        .collect();
    let mut marked = BTreeSet::new();
    for model in models {
        let Ok(bytes) = install.read(&format!("{model}_c")) else {
            continue;
        };
        let resource = Resource::parse(&bytes).expect("a model");
        let Ok(animations) = AnimationSet::read(&resource) else {
            continue;
        };
        let events = animations.clips.iter().flat_map(|clip| &clip.events);
        marked.extend(events.filter_map(marker_name).map(str::to_ascii_lowercase));
    }
    marked
}

#[test]
fn every_unheard_sound_event_has_a_status_and_a_reason() {
    let rows = read(LEDGER).unwrap_or_else(|wrong| panic!("coverage/sound_events.tsv: {wrong}"));
    assert!(!rows.is_empty());
}

#[test]
fn a_ledger_that_hides_an_event_is_refused() {
    let head = |open: usize| {
        let counts =
            STATUSES.map(|s| format!("# max_{s}: {}\n", if s == "open" { open } else { 0 }));
        format!(
            "{}# max_cosmetic_in_library: 0\n# max_recorded_unheard: 0\n",
            counts.concat()
        )
    };
    let refused = |rows: &str, open| read(&format!("{}{rows}", head(open))).expect_err(rows);
    assert!(read(&format!("{}A.Sound\topen\tthe client names it\n", head(1))).is_ok());
    assert!(refused("A.Sound\topen\t-\n", 1).contains("no reason"));
    assert!(refused("A.Sound\tlater\tthe client names it\n", 1).contains("no such status"));
    assert!(refused("A.Sound\topen\tthe client names it\n", 0).contains("the head says"));
    let twice = "B.Sound\topen\tthe client names it\nA.Sound\topen\tthe client names it\n";
    assert!(refused(twice, 2).contains("out of order"));
}

#[test]
fn sound_coverage_guards_fail_both_ways() {
    let base = "\
# max_cosmetic: 2
# max_needed: 1
# max_open: 0
# max_retired: 0
# max_seasonal: 0
# max_silent: 0
# max_unnamed: 0
# max_cosmetic_in_library: 1
# max_recorded_unheard: 1
A.Cosmetic\tcosmetic\tscripts/items/items_game.txt gives it to a worn item
B.Cosmetic\tcosmetic\tscripts/items/items_game.txt gives it to a worn item
C.Needed\tneeded\ta spell starts it in matches
# cosmetic_in_library\tA.Cosmetic\tnamed in libserver.so; misfiled as cosmetic
# recorded_unheard\tC.Needed\t12\tstarted in 12 recorded matches without a bound line (needed)
";
    let parsed = parse_ledger(base).expect("valid baseline");
    let obs_cos = BTreeSet::from(["a.cosmetic".to_owned()]);
    let obs_rec = BTreeSet::from(["c.needed".to_owned()]);
    assert!(verify_cosmetic_in_library(&parsed, &obs_cos).is_ok());
    assert!(verify_recorded_unheard(&parsed, &obs_rec).is_ok());
    assert!(check_ledger_ratchet(base, base).is_ok());

    // Cosmetic-in-library fails BOTH ways:
    // 1. Removing 1 row from baseline (observed has 2, baseline has 1) -> fails.
    let more_cos = BTreeSet::from(["a.cosmetic".to_owned(), "b.cosmetic".to_owned()]);
    assert!(verify_cosmetic_in_library(&parsed, &more_cos).is_err());
    // 2. Adding 1 extra/unneeded row to baseline (observed has 0, baseline has 1) -> fails.
    assert!(verify_cosmetic_in_library(&parsed, &BTreeSet::new()).is_err());

    // Recorded-unheard fails BOTH ways:
    // 1. Removing 1 row from baseline (observed has 2, baseline has 1) -> fails.
    let more_rec = BTreeSet::from(["c.needed".to_owned(), "d.needed".to_owned()]);
    assert!(verify_recorded_unheard(&parsed, &more_rec).is_err());
    // 2. Adding 1 extra/unneeded row to baseline (observed has 0, baseline has 1) -> fails.
    assert!(verify_recorded_unheard(&parsed, &BTreeSet::new()).is_err());

    // Monotonic ratchet rejects adding a new cosmetic_in_library entry or raising its ceiling.
    let regressed_cos = base
        .replace("# max_cosmetic_in_library: 1", "# max_cosmetic_in_library: 2")
        .replace(
            "# cosmetic_in_library\tA.Cosmetic\tnamed in libserver.so; misfiled as cosmetic\n",
            "# cosmetic_in_library\tA.Cosmetic\tnamed in libserver.so; misfiled as cosmetic\n# cosmetic_in_library\tB.Cosmetic\tnamed in libclient.so; misfiled as cosmetic\n",
        );
    assert!(check_ledger_ratchet(base, &regressed_cos).is_err());

    // Shrinking both baselines passes the monotonic ratchet.
    let shrunk = "\
# max_cosmetic: 1
# max_needed: 0
# max_open: 0
# max_retired: 0
# max_seasonal: 0
# max_silent: 0
# max_unnamed: 0
# max_cosmetic_in_library: 0
# max_recorded_unheard: 0
B.Cosmetic\tcosmetic\tscripts/items/items_game.txt gives it to a worn item
";
    assert!(check_ledger_ratchet(base, shrunk).is_ok());
}

#[test]
fn no_cosmetic_sound_event_is_named_by_a_game_library() {
    let ledger = parse_ledger(LEDGER).expect("parse coverage/sound_events.tsv");
    let dota = super::dota_dir();
    let lib_strings = library_strings(&dota);
    assert!(
        !lib_strings.is_empty(),
        "expected libserver.so / libclient.so under {}",
        dota.display()
    );
    let observed: BTreeSet<String> = ledger
        .rows
        .iter()
        .filter(|(event, status)| status.as_str() == "cosmetic" && lib_strings.contains(*event))
        .map(|(event, _)| event.clone())
        .collect();
    println!(
        "sound_cosmetic_in_library: observed={}, max={}",
        observed.len(),
        ledger.max_cosmetic_in_library
    );
    verify_cosmetic_in_library(&ledger, &observed).expect(
        "cosmetic sound events named by game libraries must match coverage/sound_events.tsv",
    );
}

#[test]
fn no_recorded_match_sound_stands_without_a_line_outside_baseline() {
    let ledger = parse_ledger(LEDGER).expect("parse coverage/sound_events.tsv");
    let (install, cook, bindings) = stock();
    let unraised = [Trigger::ModifierApplied, Trigger::ModifierRemoved];
    let raised: Vec<Trigger> = bindings
        .coverage()
        .into_keys()
        .filter(|role| !unraised.contains(role))
        .collect();
    let roots = raised.iter().flat_map(|role| {
        let subjects = bindings.subjects(*role);
        subjects.flat_map(|subject| bindings.events(*role, subject))
    });
    let catalog = Catalog::compile(&cook.graph, Routing::default(), roots).expect("a catalogue");
    let marked = marked(&install, &bindings);
    let is_heard = |lower: &str| catalog.event(lower).is_some() || marked.contains(lower);

    let mut observed_unheard = BTreeSet::new();
    // Every baseline recorded_unheard event that is still unheard stays in the observed set;
    // once bound, it drops out of observed_unheard and verify_recorded_unheard demands shrinking.
    for event in ledger.recorded_unheard.keys() {
        if !is_heard(event) {
            observed_unheard.insert(event.clone());
        }
    }
    // Any multi-match event from replay_events.tsv that is not heard on a raised binding must
    // stand in the baseline (catching any lost binding or unraised-only row).
    for row in gemdota_assets::tsv::rows(REPLAY_EVENTS) {
        let Some([_edge, _key, event, _source, _starts, matches_raw, _example]) = row.exact::<7>()
        else {
            continue;
        };
        let Ok(matches) = matches_raw.parse::<usize>() else {
            continue;
        };
        if matches > 1 {
            let lower = event.to_ascii_lowercase();
            if !is_heard(&lower) {
                observed_unheard.insert(lower);
            }
        }
    }
    println!(
        "sound_recorded_unheard: observed={}, max={}",
        observed_unheard.len(),
        ledger.max_recorded_unheard
    );
    verify_recorded_unheard(&ledger, &observed_unheard)
        .expect("recorded multi-match unheard sounds must match coverage/sound_events.tsv");
}

#[test]
#[ignore = "red: GD-G24-020: shukuchi binds a worn cosmetic sound beside its stock sound"]
fn shukuchi_makes_the_sound_of_the_game_and_not_that_of_a_cosmetic() {
    let (_, _, bindings) = stock();
    let events: Vec<&str> = bindings
        .events(Trigger::AbilityCast, "weaver_shukuchi")
        .collect();
    let count = |name: &str| {
        events
            .iter()
            .filter(|event| event.eq_ignore_ascii_case(name))
            .count()
    };
    let (own, worn) = (
        count("Hero_Weaver.Shukuchi"),
        count("Hero_Weaver.CrimsonPique"),
    );
    assert_eq!((own, worn), (1, 0), "his own sound, and no other");
}

/// The installed game, its sound scripts and all that the tables bind to them.
fn stock() -> (Install, Cooker, Bindings) {
    let dota = PathBuf::from(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
    let install = Install::open(&dota).expect("install");
    let install = install.with_core(dota.join("../core")).expect("core");
    let mut read_script = |path: &str| {
        let compiled = path.ends_with(".vsndevts") || path.ends_with(".vrman");
        let suffix = if compiled { "_c" } else { "" };
        let bytes = install.read(&format!("{path}{suffix}"));
        bytes.map_err(|e| e.to_string())
    };
    let mut cook = Cooker::default();
    cook.load(&mut read_script, "soundevents/soundevents_manifest.vrman")
        .expect("the sound manifest");
    let mut bindings = Bindings::read(&mut read_script).expect("the stock bindings");
    bindings.load_units(&mut cook, &mut read_script);
    bindings.resolve(&cook);
    (install, cook, bindings)
}

#[test]
#[ignore = "requires the installed game"]
fn every_row_of_the_tables_names_a_sound_of_the_installed_game() {
    let (_, _, bindings) = stock();
    let ours = bindings.missing.iter();
    let ours = ours.filter(|row| row.evidence != Evidence::Script);
    let missing: BTreeSet<_> = ours.map(|row| (&row.subject, &row.event)).collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
#[ignore = "requires the installed game"]
fn every_installed_sound_event_is_heard_or_in_the_ledger() {
    let (install, cook, bindings) = stock();
    // Observed as an effect came or went, and raised by no fact that a client is told.
    let unraised = [Trigger::ModifierApplied, Trigger::ModifierRemoved];
    let raised = bindings
        .coverage()
        .into_keys()
        .filter(|role| !unraised.contains(role));
    let raised: Vec<Trigger> = raised.collect();
    let roots = raised.iter().flat_map(|role| {
        let subjects = bindings.subjects(*role);
        subjects.flat_map(|subject| bindings.events(*role, subject))
    });
    let catalog = Catalog::compile(&cook.graph, Routing::default(), roots).expect("a catalogue");
    let marked = marked(&install, &bindings);
    let mut unheard = BTreeSet::new();
    for entry in install.entries().filter(|entry| is_told_of(&entry.path())) {
        let mut script = Cooker::default();
        let mut read = |path: &str| install.read(path).map_err(|e| e.to_string());
        script
            .load(&mut read, &entry.path())
            .expect("a sound script");
        let names = script.graph.event_names().map(str::to_ascii_lowercase);
        unheard
            .extend(names.filter(|name| catalog.event(name).is_none() && !marked.contains(name)));
    }
    let listed: BTreeSet<String> = read(LEDGER).expect("the ledger").into_keys().collect();
    let gone: Vec<_> = listed.difference(&unheard).collect();
    let new: Vec<_> = unheard.difference(&listed).collect();
    println!("{} not heard", unheard.len());
    assert!(gone.is_empty(), "heard by now, or not installed: {gone:?}");
    assert!(new.is_empty(), "neither heard nor in the ledger: {new:?}");
}
