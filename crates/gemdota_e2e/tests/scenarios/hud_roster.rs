//! What the HUD tells of every hero of the roster, held against the scripts and the texts of the
//! game.
use dotaoss_proto::{AbilityId, HeroId};
use gemdota_assets::HeroScriptMeta;
use gemdota_client::Client;
use gemdota_cooker::{Catalog, Install};
use gemdota_engine::api::{Clock, MatchHud, told_by_badge};
use gemdota_feed::Match;
use gemdota_testkit::{Expected, Manual, expect, panorama};
use gemdota_ui::{DocumentId, LayoutUnit, Pointer, PointerEvent, UiTime, Viewport, hud::Hud};
use heatel::keyvalues::Kv;

const SIZE: [u32; 2] = [1920, 1080];

const ROSTER: usize = 128;

fn roster() -> impl Iterator<Item = (HeroId, &'static str)> {
    dotaoss_core::HEROES.iter().map(|hero| (hero.id, hero.key))
}

fn install() -> Install {
    Install::open(gemdota_testkit::resolve_dota_dir()).unwrap()
}

fn script_of(install: &Install, hero: &str) -> Kv {
    let bytes = install
        .read(&format!("scripts/npc/heroes/{hero}.txt"))
        .unwrap();
    heatel::keyvalues::parse_kv(heatel::keyvalues::text(&bytes).unwrap()).unwrap()
}

/// The abilities that the script of a hero defines, with their definitions.
fn scripted_abilities<'a>(script: &'a Kv, hero: &str) -> &'a [(String, Kv)] {
    let hero = script.get("DOTAHeroes").unwrap().get(hero).unwrap();
    hero.children_of("AbilityDefinitions")
}

#[test]
fn a_passive_innate_has_no_button_unless_its_script_asks_for_one() {
    let install = install();
    let mut innates = 0;
    let mut wrong = Vec::new();
    for (id, hero) in roster() {
        let script = script_of(&install, hero);
        let own = scripted_abilities(&script, hero).iter();
        let held = dotaoss_core::hero_data(id).unwrap().script_slots;
        for (key, definition) in own.filter(|(key, _)| held.contains(&key.as_str())) {
            let Some(ability) = AbilityId::from_key(key) else {
                continue;
            };
            let behavior = definition.trimmed("AbilityBehavior").unwrap_or("");
            let innate = definition.flag("Innate");
            innates += usize::from(innate);
            // Hidden innates are governed by GD-G09-004 (never drawn as bar buttons regardless
            // of FORCE_NO_INNATE_UI); this green check only pins non-hidden innates.
            if innate && behavior.contains("BEHAVIOR_HIDDEN") {
                continue;
            }
            let badge_alone = innate
                && behavior.contains("BEHAVIOR_PASSIVE")
                && !behavior.contains("FORCE_KEYBIND")
                && !behavior.contains("FORCE_NO_INNATE_UI");
            if told_by_badge(ability) != badge_alone {
                wrong.push(format!("{key}: {behavior}"));
            }
        }
    }
    expect(
        (innates >= ROSTER, wrong),
        Expected::contract(
            "the scripts of 7029 say which innates the badge alone tells of",
            (true, Vec::<String>::new()),
        ),
    );
}

/// A demo that a hero has just begun, with its HUD.
struct Demo {
    client: Client,
    clock: Clock<Manual>,
    hud: MatchHud,
}

impl Demo {
    /// Rests the pointer on a panel until its tooltip is there, and reads it.
    fn told_at(&mut self, kind: &str) -> Vec<String> {
        const FRAME: u64 = 50_000_000;
        let ui = self.hud.ui();
        let mut rows = ui.descendants(ui.root()).unwrap().iter();
        let found = rows.find(|row| row.kind == kind && row.geometry.visible);
        let bounds = found.expect(kind).geometry.bounds();
        let middle = [0, 1].map(|axis| {
            let half = bounds.size[axis].raw() / 2;
            LayoutUnit::from_raw(bounds.origin[axis].raw() + half)
        });
        let now = self.clock.now().unwrap();
        let rest = PointerEvent::Move(middle);
        self.hud.pointer(now, Pointer::Mouse, rest).unwrap();
        for _ in 0..12 {
            let now = self.clock.now().unwrap();
            super::bind_hud(&mut self.hud, now, self.client.session().app()).unwrap();
            self.clock.port_mut().nanos += FRAME;
        }
        let ui = self.hud.ui();
        let tooltips = ui.resolve(ui.root(), "Tooltips").unwrap();
        let rows = ui.descendants(tooltips).unwrap().iter();
        let shown = rows.filter(|row| row.geometry.visible);
        shown.filter_map(|row| row.text.clone()).collect()
    }
}

/// The demo of `hero`, with the scripts of `scripts`.
fn demo_of(hero: HeroId, scripts: &[HeroScriptMeta]) -> Demo {
    let mut clock = Clock::new(Manual::default());
    let now = clock.now().unwrap();
    let mut client = Client::new(Match::network(), now, SIZE);
    client.launch_demo(now, hero).unwrap();
    let stock = panorama::install().mount(
        DocumentId::new(1).unwrap(),
        Viewport::new(SIZE[0] as i32, SIZE[1] as i32).unwrap(),
        UiTime::ZERO,
    );
    let mut hud = MatchHud::new(Hud::mount(stock, 9).unwrap());
    hud.set_hero_scripts(scripts);
    hud.set_talents_open(true);
    super::bind_hud(&mut hud, now, client.session().app()).unwrap();
    Demo { client, clock, hud }
}

/// What `tell` makes of the demo of every hero, by the key of the hero.
fn of_every_hero<T: Send>(tell: impl Fn(&mut Demo, HeroId) -> T + Sync) -> Vec<(&'static str, T)> {
    let catalog = Catalog::read(&install()).unwrap();
    let scripts: Vec<_> = catalog
        .iter()
        .filter_map(|unit| unit.hero_meta.clone())
        .collect();
    let heroes: Vec<_> = roster().collect();
    let workers = std::thread::available_parallelism().map_or(4, |cores| cores.get().min(8));
    let (heroes, scripts, tell) = (&heroes, &scripts, &tell);
    std::thread::scope(|scope| {
        let work = |worker: usize| {
            let own = heroes.iter().skip(worker).step_by(workers);
            own.map(|&(id, key)| (key, tell(&mut demo_of(id, scripts), id)))
                .collect::<Vec<_>>()
        };
        let handles: Vec<_> = (0..workers)
            .map(|worker| scope.spawn(move || work(worker)))
            .collect();
        let told = handles.into_iter().map(|handle| handle.join().unwrap());
        told.flatten().collect()
    })
}

/// Whether a text is blank or shows what stands for something else.
fn is_untold(text: &str) -> bool {
    let letters = text.chars().any(char::is_alphabetic);
    let raw = ["DOTA_", "special_bonus", "{", "}", "%%"];
    !letters || raw.iter().any(|raw| text.contains(raw))
}

/// What the tree tells of a talent.
struct Talent {
    key: &'static str,
    told: String,
    /// Whether the text of the game has a place for a number.
    is_counted: bool,
}

fn talents(demo: &mut Demo, hero: HeroId) -> Vec<Talent> {
    /// The label of each talent, in the order in which the rules have them.
    const LABELS: [u8; 8] = [2, 1, 4, 3, 6, 5, 8, 7];
    let ui = demo.hud.ui();
    let keys = dotaoss_core::hero_talent_keys(hero).unwrap();
    let talents = keys.iter().zip(LABELS).map(|(&key, label)| {
        let label = ui.resolve(ui.root(), &format!("UpgradeName{label}"));
        let told = ui.panel(label.unwrap()).unwrap().text.clone();
        let token = ui.token(&format!("DOTA_Tooltip_ability_{key}"));
        let text = token.ok().and_then(|token| ui.locale().get(&token));
        Talent {
            key,
            told: told.unwrap_or_default(),
            is_counted: text.is_some_and(|text| text.contains("{s:")),
        }
    });
    talents.collect()
}

#[test]
fn every_talent_of_every_hero_is_told() {
    let told = of_every_hero(talents);
    let talents = told.iter().flat_map(|(_, talents)| talents);
    let blank = talents.clone().filter(|talent| is_untold(&talent.told));
    let blank: Vec<_> = blank.map(|talent| (talent.key, &talent.told)).collect();
    expect(
        (talents.clone().count(), blank),
        Expected::contract(
            "every hero of 7029 has eight talents to read",
            (1024, Vec::new()),
        ),
    );
    let has_digits =
        |talent: &&Talent| talent.told.contains(|letter: char| letter.is_ascii_digit());
    let wordy = talents.filter(|talent| talent.is_counted && !has_digits(talent));
    let mut wordy: Vec<_> = wordy.map(|talent| talent.key).collect();
    wordy.sort_unstable();
    expect(
        wordy,
        Expected::contract(
            "the rules have the numbers of every counted talent",
            Vec::<&str>::new(),
        ),
    );
}

/// Under the name of each of the two items stand the abilities that it changes or gives, each with
/// what comes of it.
#[test]
fn the_badge_tells_what_both_items_of_aghanim_do_for_every_hero() {
    const ITEMS: [&str; 2] = ["Aghanim's Scepter", "Aghanim's Shard"];
    let told = of_every_hero(|demo, _| demo.told_at("DOTAAghsStatusDisplay"));
    let mut wrong = Vec::new();
    for (hero, texts) in &told {
        let heads = ITEMS.map(|item| texts.iter().position(|text| text == item));
        let [Some(scepter), Some(shard)] = heads else {
            wrong.push(format!("{hero}: {texts:?}"));
            continue;
        };
        for part in [&texts[scepter + 1..shard], &texts[shard + 1..]] {
            let is_tag = |text: &&String| matches!(text.as_str(), "UPGRADE" | "NEW ABILITY");
            let upgrades = part.iter().filter(is_tag).count();
            // A name, the tag, and at least one text for each of them.
            let is_short = upgrades == 0 || part.len() < 3 * upgrades;
            let is_raw = part
                .iter()
                .any(|text| text.contains("DOTA_") || text.contains("%%"));
            if is_short || is_raw {
                wrong.push(format!("{hero}: {part:?}"));
            }
        }
    }
    expect(
        (told.len(), wrong),
        Expected::contract(
            "both items do something for every hero",
            (ROSTER, Vec::new()),
        ),
    );
}

impl Demo {
    fn step(&mut self, ticks: usize) {
        const TICK_NANOS: u64 = 33_333_334;
        for _ in 0..ticks {
            self.clock.port_mut().nanos += TICK_NANOS;
            let now = self.clock.now().unwrap();
            self.client.step_headless(now).unwrap();
            super::bind_hud(&mut self.hud, now, self.client.session().app()).unwrap();
        }
    }

    fn cheat(&mut self, cheat: dotaoss_proto::Cheat) {
        let now = self.clock.now().unwrap();
        let snap = self.client.session().app().snapshot(now);
        let stamp = snap.frame.as_ref().expect("frame").presented();
        self.client
            .input(
                now,
                gemdota_engine::api::Input::Play(stamp, gemdota_engine::api::Action::Setup(cheat)),
            )
            .unwrap();
        self.step(2);
    }

    fn hover_and_read(&mut self, target: gemdota_ui::PanelId, window: &str) -> Vec<String> {
        const FRAME: u64 = 50_000_000;
        let bounds = self.hud.ui().panel(target).unwrap().geometry.bounds();
        let middle = [0, 1].map(|axis| {
            let half = bounds.size[axis].raw() / 2;
            LayoutUnit::from_raw(bounds.origin[axis].raw() + half)
        });
        let now = self.clock.now().unwrap();
        let rest = PointerEvent::Move(middle);
        self.hud.pointer(now, Pointer::Mouse, rest).unwrap();
        for _ in 0..12 {
            let now = self.clock.now().unwrap();
            super::bind_hud(&mut self.hud, now, self.client.session().app()).unwrap();
            self.clock.port_mut().nanos += FRAME;
        }
        let ui = self.hud.ui();
        let host = ui.resolve(ui.root(), window).unwrap();
        ui.descendants(host)
            .unwrap()
            .iter()
            .filter(|row| row.geometry.visible)
            .filter_map(|row| row.text.as_deref().map(str::trim))
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn visible_ability_buttons(ui: &gemdota_ui::Ui) -> Vec<gemdota_ui::PanelId> {
    let bar = super::hud_heroes::panel(ui, &["abilities"]);
    ui.descendants(bar)
        .expect("ability bar descendants")
        .iter()
        .filter(|row| row.name.as_deref() == Some("AbilityButton") && row.geometry.visible)
        .map(|row| row.id)
        .collect()
}

fn has_raw_tooltip_token(text: &str) -> bool {
    let is_name = |part: &str| {
        part.chars()
            .take_while(|c| c.is_ascii_lowercase() || *c == '_')
            .count()
            > 2
    };
    ["{s:", "{d:", "DOTA_Tooltip", "%%"]
        .iter()
        .any(|mark| text.contains(mark))
        || text
            .split('%')
            .skip(1)
            .any(|part| part.contains('%') && is_name(part))
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G09-004: an innate that its script hides has a button on the bar"]
fn hoodwink_bar_leaves_out_the_innate_that_her_script_hides() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::{expect_that, hero},
    };
    let mut duel = Duel::alone(hero("hoodwink"));
    duel.cast("hoodwink_scurry", Aim::Nobody);
    let mut leaves = 0;
    for _ in 0..20 {
        duel.ticks(1);
        leaves = leaves.max(duel.screen.drawn("hoodwink_scurry_aura"));
    }
    expect_that(leaves, leaves > 0, "Scurry aura is drawn");
    duel.expect_heard(&[("Hero_Hoodwink.Scurry.Cast", 1)]);
    let hoodwink_duel_buttons = visible_ability_buttons(duel.screen.ui()).len();
    drop(duel);

    // Count visible ability buttons on the real mounted HUD bar across the full 128-hero roster.
    let scripts_by_hero: std::collections::BTreeMap<&'static str, Vec<(String, String, bool)>> = {
        let install = install();
        roster()
            .map(|(_, hero_key)| {
                let script = script_of(&install, hero_key);
                let defs = scripted_abilities(&script, hero_key)
                    .iter()
                    .map(|(key, def)| {
                        (
                            key.clone(),
                            def.trimmed("AbilityBehavior").unwrap_or("").to_owned(),
                            def.flag("Innate"),
                        )
                    })
                    .collect();
                (hero_key, defs)
            })
            .collect()
    };
    let bar_counts = of_every_hero(|demo, id| {
        let shown = visible_ability_buttons(demo.hud.ui()).len();
        let now = demo.clock.now().unwrap();
        let snap = demo.client.session().app().snapshot(now);
        let unit = snap
            .frame
            .as_ref()
            .expect("frame")
            .hero(dotaoss_proto::SlotId::of::<0>())
            .expect("own hero")
            .observation();
        let hero_key = dotaoss_core::hero_data(id).expect("hero data").key;
        let defs = &scripts_by_hero[hero_key];
        let expected = unit
            .abilities
            .iter()
            .enumerate()
            .filter(|&(slot, ability)| {
                let Some(def) = dotaoss_core::ability_def(ability.id) else {
                    return gemdota_engine::api::placeholder(Some(id), slot).is_some();
                };
                let Some((_, behavior, innate)) = defs.iter().find(|(k, _, _)| k == def.key) else {
                    return true;
                };
                let hidden_innate = *innate
                    && behavior.contains("BEHAVIOR_HIDDEN")
                    && !behavior.contains("FORCE_KEYBIND");
                let badge_only = *innate
                    && behavior.contains("BEHAVIOR_PASSIVE")
                    && !behavior.contains("FORCE_KEYBIND")
                    && !behavior.contains("FORCE_NO_INNATE_UI");
                !hidden_innate && !badge_only
            })
            .count();
        (shown, expected)
    });

    let hoodwink_buttons = bar_counts
        .iter()
        .find(|(k, _)| *k == "npc_dota_hero_hoodwink")
        .map_or(0, |(_, (shown, _))| *shown);
    let rubick_buttons = bar_counts
        .iter()
        .find(|(k, _)| *k == "npc_dota_hero_rubick")
        .map_or(0, |(_, (shown, _))| *shown);
    let wrong_bars: Vec<String> = bar_counts
        .iter()
        .filter(|(_, (shown, expected))| shown != expected)
        .map(|(hero_key, (shown, expected))| {
            format!("{hero_key}: shown={shown}, expected={expected}")
        })
        .collect();
    expect(
        (
            hoodwink_duel_buttons,
            hoodwink_buttons,
            rubick_buttons,
            wrong_bars,
        ),
        Expected::contract(
            "Hoodwink shows 4 buttons, Rubick shows 6 buttons, and no hero across the roster draws a button for a hidden innate",
            (4, 4, 6, Vec::<String>::new()),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G17-031: the descriptions that fifty-five talents have can be read nowhere"]
fn a_talent_with_a_description_tells_it_while_alt_is_held() {
    use super::hud_heroes::expect_that;

    let described_results = of_every_hero(|demo, hero_id| {
        demo.hud.set_talents_open(true);
        demo.hud.set_alt_held(true);
        let now = demo.clock.now().unwrap();
        super::bind_hud(&mut demo.hud, now, demo.client.session().app()).unwrap();
        let ui = demo.hud.ui();
        let dialog = ui.resolve(ui.root(), "statbranchdialog").unwrap();
        let shown_text = ui
            .descendants(dialog)
            .unwrap()
            .iter()
            .filter(|p| p.geometry.visible)
            .filter_map(|p| p.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n")
            .to_ascii_lowercase();
        let keys = dotaoss_core::hero_talent_keys(hero_id).unwrap();
        let mut checked = 0usize;
        let mut missing = Vec::new();
        for &key in keys {
            let desc_token = ui.token(&format!("DOTA_Tooltip_ability_{key}_Description"));
            let Some(raw_desc) = desc_token.ok().and_then(|t| ui.locale().get(&t)) else {
                continue;
            };
            let trimmed = raw_desc.trim();
            if trimmed.is_empty() {
                continue;
            }
            checked += 1;
            // Compare a stable literal phrase (first non-placeholder words) from the description.
            let probe = trimmed
                .split('{')
                .next()
                .unwrap_or(trimmed)
                .trim()
                .to_ascii_lowercase();
            let probe_short: String = probe.chars().take(24).collect();
            if probe_short.len() >= 6 && !shown_text.contains(&probe_short) {
                missing.push(format!("{key}: missing {probe_short:?}"));
            }
        }
        (checked, missing)
    });

    let total_described: usize = described_results.iter().map(|(_, (c, _))| *c).sum();
    let missing_all: Vec<String> = described_results
        .into_iter()
        .flat_map(|(hero, (_, missing))| missing.into_iter().map(move |m| format!("{hero}: {m}")))
        .collect();
    expect_that(
        total_described,
        total_described >= 50,
        "at least 50 talents across the roster have a _Description token",
    );
    expect(
        missing_all,
        Expected::contract(
            "every talent with a description displays it in statbranchdialog while Alt is held",
            Vec::<String>::new(),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn windows_over_the_bar_tell_of_every_spell_without_a_raw_name() {
    let results = of_every_hero(|demo, _| {
        let mut issues = Vec::new();
        // Close the open talent drawer so hovering StatBranch previews statbranchdialog cleanly.
        demo.hud.set_talents_open(false);
        demo.step(2);
        let ui = demo.hud.ui();
        let tree = ui.resolve(ui.root(), "StatBranch").unwrap();
        let tree_told = demo.hover_and_read(tree, "statbranchdialog");
        if tree_told.is_empty() {
            issues.push("empty StatBranch tooltip".to_owned());
        }
        for text in tree_told {
            if has_raw_tooltip_token(&text) {
                issues.push(format!("StatBranch raw: {text}"));
            }
        }

        demo.cheat(dotaoss_proto::Cheat::Levels { count: 29 });
        demo.cheat(dotaoss_proto::Cheat::MaxAbilities);
        demo.step(4);
        let buttons = visible_ability_buttons(demo.hud.ui());
        if buttons.len() < 4 {
            issues.push(format!("only {} ability buttons", buttons.len()));
        }
        for (idx, btn) in buttons.into_iter().enumerate() {
            let told = demo.hover_and_read(btn, "Tooltips");
            if told.is_empty() {
                issues.push(format!("empty tooltip on Ability{idx}"));
            }
            for text in told {
                if has_raw_tooltip_token(&text) {
                    issues.push(format!("Ability{idx} raw: {text}"));
                }
            }
        }
        issues
    });

    let all_issues: Vec<String> = results
        .into_iter()
        .flat_map(|(hero, issues)| issues.into_iter().map(move |m| format!("{hero}: {m}")))
        .collect();
    expect(
        (ROSTER, all_issues),
        Expected::contract(
            "every hero of the full roster shows non-empty spell and talent tooltips without raw tokens",
            (ROSTER, Vec::<String>::new()),
        ),
    );
}
