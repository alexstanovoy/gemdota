//! What every hero, ability and item of the roster sounds like, held against the install itself.
use dotaoss_core::{ABILITIES, EFFECTS, ITEMS};
use gemdota_audio::{
    Action, Audience, AudioEngine, AudioTime, Binding, Bindings, Catalog, Clip, Cooker, Cue,
    Definition, Epoch, EventId, Evidence, Key, Listener, Media, Perspective, Point, Request,
    Routing, Sample, Seed, Source, Time, Trigger, View,
};
use gemdota_cooker::Install;
use heatel::keyvalues;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

struct Stock {
    install: Install,
    cook: Cooker,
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
        let results = bindings.results();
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
            install,
            cook,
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
        let results = self.bindings.results();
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
    // The tree that is cut is heard, and the ward that is planted.
    assert_eq!(open, ["item_quelling_blade", "item_ward_dispenser"]);
    assert_eq!(heard, 118);
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn every_ability_in_use_is_heard_or_was_heard_to_be_silent() {
    let (active, heard, open) = unexplained(abilities(), &Trigger::ABILITY);
    println!("{heard} of {active} abilities in use are heard");
    // Told as a teleport, or by a result that no fact tells: which stance, which form. The spirit of
    // Elder Titan stomps with him, and his own stomp is what is heard.
    let (told_apart, unseen) = (
        [
            "tinker_keen_teleport",
            "kez_switch_weapons",
            "morphling_morph_replicate",
            "elder_titan_echo_stomp_spirit",
        ],
        36,
    );
    assert!(told_apart.iter().all(|key| open.contains(key)), "{open:?}");
    // Couriers, the ends of other spells, and what was cast fewer than twenty times. Among them are
    // Saltwater Shiv and Hammer of Purity, which used to have the clip of another spell: nobody cast
    // them in any recorded match, and the game names no sound in their code.
    assert_eq!(open.len() - told_apart.len(), unseen, "{open:?}");
}

/// By the clip of its trivia question an ability or an item may sound only while nothing better is
/// known of it. Beside a sound that recorded uses start, it would be heard on top of that.
#[test]
#[ignore = "requires original build 7029 archives"]
fn no_clip_of_a_trivia_question_is_heard_beside_a_sound_known_to_start() {
    let bindings = &stock().bindings;
    let is_clip = |bound: &Binding| bound.evidence == Evidence::Script;
    let (mut alone, mut beside) = (0, Vec::new());
    let results = bindings.results();
    let telling: Vec<Trigger> = Trigger::TELLING.into_iter().chain(results).collect();
    for subject in abilities().chain(items()) {
        let told = telling.iter().copied();
        let told = told.flat_map(|role| bindings.bindings(role, subject));
        let (clips, known): (Vec<&Binding>, Vec<&Binding>) = told.partition(|bound| is_clip(bound));
        alone += usize::from(!clips.is_empty());
        if !clips.is_empty() && !known.is_empty() {
            beside.push((subject, clips, known));
        }
    }
    println!("{alone} abilities and items have only the clip of a trivia question");
    assert!(beside.is_empty(), "{beside:?}");
}

/// A minute, by when all that stock gives an end has ended.
const LATER: Sample = Sample(60 * 48_000);

/// Whether `event`, started once and never stopped, goes on for good.
fn is_endless(catalog: &Arc<Catalog>, media: &Media, event: EventId, seed: u64) -> bool {
    let (epoch, who) = (Epoch::default(), Perspective::Spectator);
    let seed = Seed {
        match_id: seed,
        perspective: 0,
    };
    let from = AudioTime::default();
    let mut engine = AudioEngine::new(catalog.clone(), epoch, who, seed, Sample(0), from);
    let view = View {
        listener: Listener::default(),
        ..View::default()
    };
    engine.project(epoch, view).expect("a view");
    let request = Request {
        epoch,
        key: Key::default(),
        at: Time::Game(from),
        source: Some(Source::WorldPoint(Point([100_000, 0, 0]))),
        audience: Audience::Public,
    };
    engine.submit(Cue { request, event }).expect("a cue");
    engine.advance(LATER, media).expect("a minute");
    let mut going = BTreeSet::new();
    for command in engine.commands() {
        match command.action {
            Action::Start(start) if start.looping.is_some() => {
                going.insert(start.id);
            }
            Action::Stop { id, .. } => {
                going.remove(&id);
            }
            _ => {}
        }
    }
    !going.is_empty()
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn nothing_that_happens_once_starts_a_sound_without_an_end() {
    let stock = stock();
    let bindings = &stock.bindings;
    let results = bindings.results();
    let roles = Trigger::ABILITY.into_iter().chain(Trigger::ITEM);
    // An animation ends what it has started.
    let units = Trigger::UNIT.into_iter();
    let units = units.filter(|role| *role != Trigger::Animated);
    let roles = roles.chain(units).chain(Trigger::MATCH).chain(results);
    let once: BTreeSet<Trigger> = roles
        .filter(|role| !Trigger::LASTING.contains(role))
        .collect();
    let bound = || {
        let subjects = once.iter().flat_map(|&role| {
            let subjects = bindings.subjects(role);
            subjects.map(move |subject| (role, subject))
        });
        // The channel of an item is told by its use alone, and by nothing as it ends.
        let channels = items().map(|item| (Trigger::ChannelStart, item));
        subjects.chain(channels).flat_map(|(role, subject)| {
            let events = bindings.events(role, subject);
            events.map(move |event| (role, subject, event))
        })
    };
    let events: BTreeSet<&str> = bound().map(|(_, _, event)| event).collect();
    let catalog = Catalog::compile(
        &stock.cook.graph,
        Routing::default(),
        events.iter().copied(),
    );
    let catalog = Arc::new(catalog.expect("a catalog"));
    let endless: BTreeSet<&str> = events
        .iter()
        .copied()
        .filter(|name| {
            let event = catalog.event(name).expect("the event");
            let mut clips = BTreeSet::new();
            catalog.reachable_clips(event, &mut clips);
            let mut media = Media::new(256 << 20);
            for clip in clips {
                let path = catalog.path(clip);
                let compiled = format!("{path}_c");
                let paths = [path, compiled.as_str()];
                let bytes = paths.iter().find_map(|path| stock.install.read(path).ok());
                // The install names some clips that it does not have.
                if let Some(bytes) = bytes {
                    let heard = Clip::decode(&bytes).expect("a clip");
                    media.insert(clip, heard).expect("room for the clip");
                }
            }
            // Some choose among several clips.
            (0..4).any(|seed| is_endless(&catalog, &media, event, seed))
        })
        .collect();
    println!("{} bindings of {} events", bound().count(), events.len());
    let wrong: Vec<_> = bound()
        .filter(|(_, _, event)| endless.contains(event))
        .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// A sound that is bound to an effect nobody is shown would never be heard.
#[test]
#[ignore = "requires original build 7029 archives"]
fn every_effect_with_a_sound_is_one_that_a_client_is_shown() {
    let bindings = &stock().bindings;
    let roles = bindings.coverage().into_keys();
    let labels = roles.map(|role| bindings.describe(role));
    let labels: Vec<String> = labels
        .filter_map(|label| {
            let of = label.strip_prefix("Result(")?.strip_suffix(')')?;
            let turns = ["applied:", "removed:"].iter();
            let of = turns.fold(of, |of, turn| of.strip_prefix(turn).unwrap_or(of));
            of.starts_with("modifier_").then(|| of.to_owned())
        })
        .collect();
    let shown = |of: &String| {
        let mut effects = EFFECTS.iter().filter(|def| !def.retired && !def.hidden);
        effects.any(|def| *of == def.key)
    };
    println!("{} effects have a sound", labels.len());
    let unseen: Vec<&String> = labels.iter().filter(|label| !shown(label)).collect();
    assert!(unseen.is_empty(), "{unseen:?}");
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn delayed_impact_buff_attack_and_aghanim_bindings_are_audible_in_stock() {
    let s = stock();
    let buff_attack = s
        .bindings
        .results()
        .find(|&r| s.bindings.describe(r) == "Result(buff_attack)")
        .expect("buff_attack result trigger");
    let buff_impact = s
        .bindings
        .results()
        .find(|&r| s.bindings.describe(r) == "Result(buff_impact)")
        .expect("buff_impact result trigger");

    let cookie_jump = s
        .bindings
        .results()
        .find(|&r| s.bindings.describe(r) == "Result(after:jump_duration)")
        .expect("after:jump_duration result trigger");

    for (role, subject, expected) in [
        (
            cookie_jump,
            "snapfire_firesnap_cookie",
            "Hero_Snapfire.FeedCookie.Impact",
        ),
        (
            Trigger::Contact,
            "snapfire_firesnap_cookie",
            "Hero_Snapfire.FeedCookie.Consume",
        ),
        (
            Trigger::PointStrike,
            "snapfire_mortimer_kisses",
            "Hero_Snapfire.MortimerBlob.Impact",
        ),
        (
            Trigger::PointStrike,
            "batrider_flamebreak",
            "Hero_Batrider.Flamebreak.Impact",
        ),
        (
            Trigger::PointStrike,
            "marci_companion_run",
            "Hero_Marci.Rebound.Impact",
        ),
        (Trigger::PointStrike, "tiny_toss", "Ability.TossImpact"),
        (
            buff_attack,
            "snapfire_lil_shredder",
            "Hero_Snapfire.ExplosiveShellsBuff.Attack",
        ),
        (
            buff_impact,
            "snapfire_lil_shredder",
            "Hero_Snapfire.ExplosiveShellsBuff.Target",
        ),
        (
            buff_attack,
            "winter_wyvern_arctic_burn",
            "Hero_Winter_Wyvern.ArcticBurn.attack",
        ),
        (
            buff_impact,
            "winter_wyvern_arctic_burn",
            "Hero_Winter_Wyvern.ArcticBurn.projectileImpact",
        ),
        (
            buff_attack,
            "muerta_pierce_the_veil",
            "Hero_Muerta.PierceTheVeil.Attack",
        ),
        (
            buff_attack,
            "earthshaker_enchant_totem",
            "Hero_EarthShaker.Totem.Attack",
        ),
        (
            buff_attack,
            "gyrocopter_flak_cannon",
            "Hero_Gyrocopter.FlackCannon",
        ),
        (buff_attack, "tiny_tree_grab", "Hero_Tiny_Tree.Attack"),
    ] {
        let bound: Vec<&str> = s.bindings.events(role, subject).collect();
        assert!(
            bound.iter().any(|e| e.eq_ignore_ascii_case(expected)),
            "expected {expected} for ({role:?}, {subject}), got {bound:?}"
        );
        let ev = s
            .catalog
            .event(expected)
            .unwrap_or_else(|| panic!("missing catalog event {expected}"));
        assert!(
            !s.catalog.silent(ev),
            "expected {expected} to be audible in build 7029"
        );
    }

    // Interface Aghanim's Scepter & Shard acquire/consume cues exist and compile audible.
    let iface_events = ["hud.equip.agh_scepter", "hud.equip.agh_shard"];
    let iface_catalog = Catalog::compile(&s.cook.graph, Routing::default(), iface_events)
        .expect("compile Aghanim interface cues");
    for (subject, expected) in [
        ("agh_scepter", "hud.equip.agh_scepter"),
        ("agh_shard", "hud.equip.agh_shard"),
    ] {
        let bound: Vec<&str> = s.bindings.events(Trigger::Interface, subject).collect();
        assert!(
            bound.contains(&expected),
            "expected {expected} on Interface/{subject}, got {bound:?}"
        );
        let ev = iface_catalog.event(expected).expect(expected);
        assert!(!iface_catalog.silent(ev), "{expected} must be audible");
    }
}
