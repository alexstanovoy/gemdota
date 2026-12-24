//! What every hero, ability and item of the roster sounds like, held against the install itself.
use dotaoss_core::{ABILITIES, ITEMS};
use gemdota2_audio::{Binding, Bindings, Catalog, Cooker, Definition, Evidence, Routing, Trigger};
use gemdota2_cooker::Install;
use heatel::keyvalues;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::OnceLock,
};

struct Stock {
    bindings: Bindings,
    catalog: Catalog,
    /// The hero whose script defines each ability.
    owners: BTreeMap<String, String>,
    /// The soundevents in each hero's own file, in lower case.
    sounds: BTreeMap<String, BTreeSet<String>>,
}

fn stock() -> &'static Stock {
    static STOCK: OnceLock<Stock> = OnceLock::new();
    STOCK.get_or_init(|| {
        let dota = PathBuf::from(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let install = Install::open(&dota).expect("install");
        let install = install.with_core(dota.join("../core")).expect("core");
        let mut read = |path: &str| {
            let compiled = path.ends_with(".vsndevts") || path.ends_with(".vrman");
            let suffix = if compiled { "_c" } else { "" };
            let bytes = install.read(&format!("{path}{suffix}"));
            bytes.map_err(|e| e.to_string())
        };
        let mut cook = Cooker::default();
        cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
            .expect("the sound manifest");
        let mut bindings = Bindings::read(&mut read).expect("the stock bindings");
        bindings.load_units(&mut cook, &mut read);
        bindings.resolve(&cook);
        let results = Trigger::results().filter_map(|label| bindings.result(label));
        let roles = Trigger::ABILITY.into_iter().chain(Trigger::ITEM);
        let roles: BTreeSet<Trigger> = roles.chain(results).collect();
        let subjects = || abilities().chain(items());
        let roots = roles
            .iter()
            .flat_map(|&role| subjects().map(move |subject| (role, subject)))
            .flat_map(|(role, subject)| bindings.events(role, subject));
        let catalog = Catalog::compile(&cook.graph, Routing::default(), roots).expect("catalog");
        let (mut owners, mut sounds) = (BTreeMap::new(), BTreeMap::new());
        for hero in bindings.definitions(Definition::Hero) {
            let script = read(&format!("scripts/npc/heroes/{hero}.txt")).expect("a hero script");
            let text = keyvalues::text(&script).expect("text");
            let script = keyvalues::parse_kv(text).expect("a script");
            let mut tables = script.children().iter();
            let unit = tables.find_map(|(_, table)| table.get(hero)).expect(hero);
            for (ability, _) in unit.children_of("AbilityDefinitions") {
                owners.insert(ability.clone(), hero.to_owned());
            }
            let file = unit.nonempty("GameSoundsFile").expect("a sound file");
            let mut own = Cooker::default();
            own.load(&mut read, file).expect("the sounds of a hero");
            let names = own.graph.event_names().map(str::to_ascii_lowercase);
            sounds.insert(hero.to_owned(), names.collect::<BTreeSet<_>>());
        }
        Stock {
            bindings,
            catalog,
            owners,
            sounds,
        }
    })
}

impl Stock {
    /// All that facts about `subject` may start.
    fn told(&self, roles: &[Trigger], subject: &str) -> Vec<&Binding> {
        let results = Trigger::results().filter_map(|label| self.bindings.result(label));
        let roles = roles.iter().copied().chain(results);
        roles
            .flat_map(|role| self.bindings.bindings(role, subject))
            .collect()
    }

    fn is_audible(&self, roles: &[Trigger], subject: &str) -> bool {
        let events = self.told(roles, subject).into_iter();
        let mut events = events.filter_map(|bound| self.catalog.event(&bound.event));
        events.any(|event| !self.catalog.silent(event))
    }

    /// Whether somebody can use it. A passive one has nothing to be heard at.
    fn is_active(&self, subject: &str) -> bool {
        let behavior = self.bindings.behavior(subject).unwrap_or_default();
        let aimed = ["POINT", "UNIT_TARGET", "NO_TARGET", "TOGGLE", "VECTOR"];
        !behavior.contains("PASSIVE") && aimed.iter().any(|aim| behavior.contains(aim))
    }
}

fn abilities() -> impl Iterator<Item = &'static str> {
    let live = ABILITIES.iter().filter(|def| !def.retired);
    live.map(|def| def.key).filter(|key| !key.is_empty())
}

fn items() -> impl Iterator<Item = &'static str> {
    let live = ITEMS.iter().filter(|def| !def.retired);
    live.map(|def| def.key).filter(|key| !key.is_empty())
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn no_ability_sounds_as_another_hero_but_where_stock_was_heard_to_borrow() {
    let stock = stock();
    assert_eq!(stock.sounds.len(), 128, "every hero has sounds of its own");
    let (mut checked, mut borrowed) = (0, Vec::new());
    for (ability, hero) in &stock.owners {
        checked += 1;
        for bound in stock.told(&Trigger::ABILITY, ability) {
            let event = bound.event.to_ascii_lowercase();
            let others = || stock.sounds.iter().filter(|(other, _)| *other != hero);
            if stock.sounds[hero].contains(&event)
                || !others().any(|(_, names)| names.contains(&event))
            {
                continue;
            }
            assert_ne!(
                bound.evidence,
                Evidence::Script,
                "{hero}: {ability} takes {event} by its script alone"
            );
            borrowed.push(format!("{ability} {}", bound.event));
        }
    }
    println!(
        "{checked} abilities of 128 heroes, {} borrow",
        borrowed.len()
    );
    // Stock itself starts the sound of Flame Guard for it, in each of 32 casts.
    assert_eq!(
        borrowed,
        ["lina_flame_cloak Hero_EmberSpirit.FlameGuard.Cast"]
    );
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn the_abilities_that_a_script_gave_the_sound_of_another_hero_start_their_own() {
    let stock = stock();
    let starts = |ability| -> Vec<&str> {
        let events = stock.bindings.events(Trigger::AbilityCast, ability);
        events.collect()
    };
    for (ability, own) in [
        ("grimstroke_spirit_walk", "Hero_Grimstroke.InkSwell.Cast"),
        ("drow_ranger_glacier", "Hero_Drow.Glacier"),
        ("hoodwink_hunters_boomerang", "Hero_Hoodwink.Boomerang.Cast"),
        (
            "abyssal_underlord_dark_portal",
            "Hero_Underlord.Portal.Spawn",
        ),
        ("bex_tendril", "Hero_Bex.Tendril.Cast"),
    ] {
        assert!(starts(ability).contains(&own), "{:?}", starts(ability));
    }
}

/// `name` without the number it ends in.
fn stem(name: &str) -> Option<&str> {
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    (stem.len() < name.len()).then_some(stem.trim_end_matches('_'))
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn the_numbered_members_of_a_family_all_sound_or_are_all_silent() {
    let stock = stock();
    let mut families: BTreeMap<&str, Vec<(&str, bool)>> = BTreeMap::new();
    let abilities = abilities().map(|key| (key, &Trigger::ABILITY[..]));
    let items = items().map(|key| (key, &Trigger::ITEM[..]));
    let all: Vec<(&str, &[Trigger])> = abilities.chain(items).collect();
    let stems: BTreeSet<&str> = all.iter().filter_map(|(key, _)| stem(key)).collect();
    for (key, roles) in all.into_iter().filter(|(key, _)| stock.is_active(key)) {
        let family = stem(key).or_else(|| stems.contains(key).then_some(key));
        if let Some(family) = family {
            let member = (key, stock.is_audible(roles, key));
            families.entry(family).or_default().push(member);
        }
    }
    let torn: Vec<_> = families
        .iter()
        .filter(|(_, members)| members.iter().any(|m| m.1) && !members.iter().all(|m| m.1))
        .collect();
    assert!(torn.is_empty(), "{torn:?}");
    let razes = &families["nevermore_shadowraze"];
    assert_eq!(razes.len(), 3, "{razes:?}");
    assert!(razes.iter().all(|(_, audible)| *audible), "{razes:?}");
    assert_eq!(families["item_dagon"].len(), 5);
}

/// Those in use that start nothing, and of which no recorded match tells that this is right.
fn unexplained<'a>(
    keys: impl Iterator<Item = &'a str>,
    roles: &[Trigger],
) -> (usize, usize, Vec<&'a str>) {
    let stock = stock();
    let active: Vec<&str> = keys.filter(|key| stock.is_active(key)).collect();
    let (heard, silent): (Vec<&str>, Vec<&str>) = active
        .iter()
        .copied()
        .partition(|key| stock.is_audible(roles, key));
    let open = silent.iter().copied();
    let open = open.filter(|key| !stock.bindings.is_quiet(key)).collect();
    (active.len(), heard.len(), open)
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn every_item_in_use_is_heard_or_was_heard_to_be_silent() {
    let stock = stock();
    for item in items().filter(|item| stock.is_active(item)) {
        let told = stock.told(&Trigger::ITEM, item).into_iter();
        let events: BTreeSet<&str> = told.map(|bound| bound.event.as_str()).collect();
        println!("{item} {events:?}");
    }
    let (active, heard, open) = unexplained(items(), &Trigger::ITEM);
    println!("{heard} of {active} items in use are heard");
    // The tree that is cut is heard, and the ward that is planted. Nobody used the others in any
    // recorded match, and the game names no sound for them.
    assert_eq!(
        open,
        [
            "item_quelling_blade",
            "item_ward_dispenser",
            "item_aghanims_shard_roshan",
            "item_ultimate_scepter_roshan",
            "item_rapier",
        ]
    );
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn every_ability_in_use_is_heard_or_was_heard_to_be_silent() {
    let (active, heard, open) = unexplained(abilities(), &Trigger::ABILITY);
    println!("{heard} of {active} abilities in use are heard");
    // Told as a teleport, or by a result that no fact tells: which stance, which form.
    let (told_apart, unseen) = (
        [
            "tinker_keen_teleport",
            "kez_switch_weapons",
            "morphling_morph_replicate",
        ],
        38,
    );
    assert!(told_apart.iter().all(|key| open.contains(key)), "{open:?}");
    // Couriers, the ends of other spells, and what was cast fewer than twenty times.
    assert_eq!(open.len() - told_apart.len(), unseen, "{open:?}");
}
