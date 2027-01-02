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

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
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
    let hoodwink_buttons = visible_ability_buttons(duel.screen.ui()).len();
    drop(duel);
    let rubick = Duel::alone(hero("rubick"));
    let rubick_buttons = visible_ability_buttons(rubick.screen.ui()).len();
    expect(
        (hoodwink_buttons, rubick_buttons),
        Expected::contract(
            "Hoodwink shows Q/W/E/R (4 buttons) and Rubick shows 6 buttons without hidden innates",
            (4, 6),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G17-031: the descriptions that sixty talents have can be read nowhere"]
fn a_talent_with_a_description_tells_it_while_alt_is_held() {
    use super::hud_heroes::{expect_that, fresh_demo, hero, step_ticks, texts};
    use dotaoss_proto::Cheat;
    use gemdota_engine::api::Action;
    use gemdota_present::Modifiers;

    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(hero("faceless_void"));
    screen.order(Action::Setup(Cheat::Levels { count: 26 }));
    step_ticks(&mut screen, 20);
    screen.click(&["StatBranch"], 20);
    let tree = texts(screen.ui(), &["statbranchdialog"]);
    expect_that(
        &tree,
        tree.iter().any(|text| text.contains("Backtrack")),
        "Faceless Void's open talent tree lists Backtrack",
    );
    screen.key(
        "AltLeft",
        Modifiers {
            alt: true,
            ..Modifiers::default()
        },
        true,
    );
    step_ticks(&mut screen, 10);
    expect_that(
        (screen.heard("General.LevelUp"), screen.peak()),
        screen.heard("General.LevelUp") > 0 && screen.peak() > 0.05,
        "level-up audio is heard",
    );
    let told = texts(screen.ui(), &["statbranchdialog"]);
    screen.key("AltLeft", Modifiers::default(), false);
    let has_description = told
        .iter()
        .any(|text| text.contains("chance to avoid damage entirely"));
    expect_that(
        &told,
        has_description,
        "holding Alt reveals the talent description in statbranchdialog",
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn windows_over_the_bar_tell_of_every_spell_without_a_raw_name() {
    use super::hud_heroes::{expect_that, fresh_demo, hero, hover_panel, panel, step_ticks, texts};
    use dotaoss_proto::Cheat;
    use gemdota_engine::api::Action;

    let _gpu = super::gpu_permit();
    let mut raw = Vec::new();
    for slug in ["razor", "riki", "ringmaster", "rubick", "sand_king"] {
        let mut screen = fresh_demo(hero(slug));
        // Hover the talent tree before unspent skill points overlay the cross icon.
        let tree = panel(screen.ui(), &["StatBranch"]);
        hover_panel(&mut screen, tree);
        let tree_told = texts(screen.ui(), &["statbranchdialog"]);
        expect_that(
            (slug, &tree_told),
            !tree_told.is_empty(),
            "StatBranch tooltip is populated",
        );
        raw.extend(
            tree_told
                .into_iter()
                .filter(|text| has_raw_tooltip_token(text)),
        );

        screen.order(Action::Setup(Cheat::Levels { count: 29 }));
        screen.order(Action::Setup(Cheat::MaxAbilities));
        step_ticks(&mut screen, 30);
        let buttons = visible_ability_buttons(screen.ui());
        expect_that(
            (slug, buttons.len()),
            buttons.len() >= 4,
            "ability buttons shown",
        );
        for (idx, button) in buttons.into_iter().enumerate() {
            hover_panel(&mut screen, button);
            let told = texts(screen.ui(), &["Tooltips"]);
            expect_that(
                (slug, idx, &told),
                !told.is_empty(),
                "ability tooltip is populated",
            );
            raw.extend(told.into_iter().filter(|text| has_raw_tooltip_token(text)));
        }
        expect_that(
            (slug, screen.peak()),
            screen.peak() > 0.05,
            "hero level-up audio is heard",
        );
    }
    expect(
        raw,
        Expected::contract(
            "zero raw tokens in spell and talent tooltips",
            Vec::<String>::new(),
        ),
    );
}
