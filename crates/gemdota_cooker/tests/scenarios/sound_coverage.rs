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
const STATUSES: [&str; 7] = [
    "cosmetic", "needed", "open", "retired", "seasonal", "silent", "unnamed",
];

/// Read a ledger: the status of each event, in lower case. Every row must have a reason and its
/// place in the order, and every count must be as the head says.
fn read(ledger: &str) -> Result<BTreeMap<String, String>, String> {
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
    Ok(rows)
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
        counts.concat()
    };
    let refused = |rows: &str, open| read(&format!("{}{rows}", head(open))).expect_err(rows);
    assert!(read(&format!("{}A.Sound\topen\tthe client names it\n", head(1))).is_ok());
    assert!(refused("A.Sound\topen\t-\n", 1).contains("no reason"));
    assert!(refused("A.Sound\tlater\tthe client names it\n", 1).contains("no such status"));
    assert!(refused("A.Sound\topen\tthe client names it\n", 0).contains("the head says"));
    let twice = "B.Sound\topen\tthe client names it\nA.Sound\topen\tthe client names it\n";
    assert!(refused(twice, 2).contains("out of order"));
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
