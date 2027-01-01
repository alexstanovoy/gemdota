//! What the HUD of a match tells of a hero: its abilities, its innate, its talents, and what the
//! Scepter and the Shard do for it. All of it as build 7029 was filmed.
use super::{deterministic_capture::native_harness, screen::Screen};
use dotaoss_proto::{AbilityId, AbilitySlot, Cheat, HeroId, Target};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::{Action, Gesture};
use gemdota_testkit::{Expected, expect};
use gemdota_ui::{PanelId, Ui};
use std::{fmt::Debug, path::PathBuf, sync::OnceLock};

const SIZE: [u32; 2] = [1920, 1080];
/// The hover of a tooltip is over by then: 150 ms of rest and 175 ms of its fade.
const HOVER_FRAMES: usize = 30;

/// A pack of the demo with the heroes these tests play.
pub(super) fn demo_pack_dir() -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = [
            "huskar",
            "juggernaut",
            "kunkka",
            "invoker",
            "faceless_void",
            "axe",
            "lina",
            "sniper",
            "meepo",
        ];
        let heroes = heroes.map(|hero| format!("npc_dota_hero_{hero}")).to_vec();
        let mut options = CookOptions::for_map(
            gemdota_testkit::resolve_dota_dir(),
            MapChoice::Demo,
            HeroSelection::List(heroes),
        );
        options.tier = native_harness().asset_tier();
        options.include_all_units = false;
        super::pack_cache::ensure_dual_pack(&options)
    })
}

pub(super) fn demo_of(hero: HeroId) -> Screen {
    let mut screen = Screen::with_menu(demo_pack_dir(), SIZE);
    screen.play_demo(hero);
    screen
}

/// Holds something seen to what `reference` says, and shows it if it does not hold.
pub(super) fn expect_that(seen: impl Debug, holds: bool, reference: &'static str) {
    let seen = format!("{seen:?}");
    expect(
        (seen.clone(), holds),
        Expected::contract(reference, (seen, true)),
    );
}

/// The panel at the end of a path of names. `@first:Kind` is the first of a kind that is shown.
pub(super) fn panel(ui: &Ui, path: &[&str]) -> PanelId {
    path.iter().fold(ui.root(), |parent, name| {
        if let Some(kind) = name.strip_prefix("@first:") {
            let mut rows = ui.descendants(parent).unwrap().iter();
            let found = rows.find(|row| row.kind == kind && row.geometry.visible);
            return found.unwrap_or_else(|| panic!("no {kind} of {path:?}")).id;
        }
        let found = ui.resolve(parent, name);
        found.unwrap_or_else(|error| panic!("{name} of {path:?}: {error:?}"))
    })
}

/// Where a panel is on the screen, in whole pixels: left, top, width and height.
pub(super) fn place(ui: &Ui, path: &[&str]) -> [usize; 4] {
    place_of(ui, panel(ui, path))
}

pub(super) fn place_of(ui: &Ui, id: PanelId) -> [usize; 4] {
    let row = ui.panel(id).unwrap();
    expect_that(&row.name, row.geometry.visible, "the panel is shown");
    let bounds = row.geometry.bounds();
    [
        bounds.origin[0],
        bounds.origin[1],
        bounds.size[0],
        bounds.size[1],
    ]
    .map(|unit| ((unit.raw() + 32) / 64) as usize)
}

/// The texts that a panel shows, in the order of its layout.
pub(super) fn texts(ui: &Ui, path: &[&str]) -> Vec<String> {
    let rows = ui.descendants(panel(ui, path)).unwrap().iter();
    let shown = rows.filter(|row| row.geometry.visible);
    let texts = shown.filter_map(|row| row.text.as_deref());
    texts
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect()
}

pub(super) fn hover(screen: &mut Screen, path: &[&str]) {
    let pixel = screen.middle_of(path);
    screen.hand(Gesture::Move, pixel);
    for _ in 0..HOVER_FRAMES {
        screen.settle();
    }
}

/// The colour of a part of the screen that is the most unlike grey.
pub(super) fn colourfulness(screen: &Screen, part: [usize; 4]) -> u32 {
    let spread = |[r, g, b]: [u8; 3]| u32::from(r.max(g).max(b) - r.min(g).min(b));
    let colours = screen.colours(part);
    colours.iter().copied().map(spread).sum::<u32>() / colours.len() as u32
}

/// The buttons that the bar of abilities shows.
fn buttons(ui: &Ui) -> Vec<PanelId> {
    let bar = panel(ui, &["abilities"]);
    let rows = ui.descendants(bar).unwrap().iter();
    rows.filter(|row| row.name.as_deref() == Some("AbilityButton") && row.geometry.visible)
        .map(|row| row.id)
        .collect()
}

fn bar_of(hero: HeroId) -> (Screen, Vec<PanelId>) {
    let screen = demo_of(hero);
    screen.save(&format!(
        "hero_bar_{}",
        dotaoss_core::hero_def(hero).unwrap().key
    ));
    let shown = buttons(screen.ui());
    (screen, shown)
}

#[test]
fn a_hero_has_a_button_for_all_but_the_innate_that_works_by_itself() {
    let _gpu = super::gpu_permit();
    for (hero, wanted) in [
        // Blood Magic and Bladeform are told of by the badge alone.
        (HeroId::HUSKAR, 4),
        (HeroId::JUGGERNAUT, 4),
        // The script of Admiral's Rum asks for a key.
        (HeroId::KUNKKA, 5),
    ] {
        let (screen, shown) = bar_of(hero);
        expect(
            (hero, shown.len()),
            Expected::contract("the bar has the buttons that Dota's has", (hero, wanted)),
        );
        let badge = place(screen.ui(), &["@first:DOTAInnateDisplay"]);
        let bright = screen.brightness(badge).into_iter().fold(0.0, f32::max);
        expect_that(
            (hero, bright),
            bright > 300.0,
            "the badge of the innate is lit",
        );
    }
}

const INNATE_BADGE: [&str; 2] = ["@first:DOTAInnateDisplay", "InnateIcon"];
const INNATE_WINDOW: [&str; 3] = ["Tooltips", "@first:DOTATooltipInnate", "Contents"];

/// Holds the place of a tooltip to the one that was filmed.
fn expect_window(seen: [usize; 4], filmed: [usize; 4]) {
    let is_near = seen
        .iter()
        .zip(&filmed)
        .all(|(one, other)| one.abs_diff(*other) <= 1);
    expect_that((seen, filmed), is_near, "the tooltip is where Dota has it");
}

/// An ability of an enemy shows the name that the player reads, so that the badge must tell of the
/// innate that the bar leaves out.
#[test]
fn the_innate_badge_tells_of_the_ability_that_has_no_button() {
    let _gpu = super::gpu_permit();
    for (hero, wanted) in [
        (HeroId::HUSKAR, "BLOOD MAGIC"),
        (HeroId::JUGGERNAUT, "BLADEFORM"),
        (HeroId::KUNKKA, "ADMIRAL'S RUM"),
    ] {
        let mut screen = demo_of(hero);
        hover(&mut screen, &INNATE_BADGE);
        screen.save(&format!("hero_innate_{wanted}"));
        let told = texts(screen.ui(), &["Tooltips"]);
        expect(
            told.first().map(String::as_str),
            Expected::contract("the tooltip names the innate", Some(wanted)),
        );
        expect(
            told.get(1).map(String::as_str),
            Expected::contract("its tag is below the name", Some("INNATE ABILITY")),
        );
        let is_extra = |text: &&String| text.starts_with("Level") || text.starts_with("ABILITY:");
        expect(
            told.iter().find(is_extra),
            Expected::contract("it has neither a level nor a kind", None),
        );
        let ui = screen.ui();
        let badge = place(ui, &INNATE_BADGE);
        let window = place(ui, &INNATE_WINDOW);
        let gap = badge[1] as i32 - (window[1] + window[3]) as i32;
        expect_that(
            (hero, badge, window),
            (0..=24).contains(&gap),
            "only the arrow is between the window and the badge",
        );
        let arrow = place(ui, &["Tooltips", "@first:DOTATooltipInnate", "BottomArrow"]);
        let [arrow_middle, badge_middle] = [arrow, badge].map(|[x, _, width, _]| x + width / 2);
        expect_that(
            (hero, arrow, badge),
            arrow_middle.abs_diff(badge_middle) <= 1,
            "the arrow points at the badge",
        );
    }
}

#[test]
fn the_window_of_an_innate_is_drawn_where_dota_has_it_with_its_sign_and_its_tag() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::HUSKAR);
    hover(&mut screen, &INNATE_BADGE);
    let ui = screen.ui();
    let [x, y, width, height] = place(ui, &INNATE_WINDOW);
    // Dota has it three pixels to the right of the middle of the badge.
    expect_window([x + 3, y, width, height], [620, 730, 360, 209]);
    // The gold drop of the sign, and the frame of the tag that is as gold as its letters.
    for (name, [left, top, width, height]) in
        [("sign", [16, 12, 24, 32]), ("tag", [66, 32, 104, 16])]
    {
        let colours = screen.colours([x + left, y + top, width, height]);
        let is_gold =
            |[red, green, blue]: &&[u8; 3]| *red > 120 && *red > *blue + 30 && *green > *blue + 15;
        let gold = colours.iter().filter(is_gold).count();
        expect_that((name, gold), gold > 30, "the header has gold there");
    }
}

#[test]
fn invoker_has_two_dark_frames_for_the_spells_he_has_not_invoked() {
    let _gpu = super::gpu_permit();
    let (mut screen, shown) = bar_of(HeroId::INVOKER);
    let places: Vec<_> = shown.iter().map(|&id| place_of(screen.ui(), id)).collect();
    expect(
        places.len(),
        Expected::contract("Invoker has six slots from the start", 6),
    );
    let steps: Vec<_> = places
        .windows(2)
        .map(|pair| pair[1][0] - pair[0][0])
        .collect();
    let is_even = steps.iter().all(|step| step.abs_diff(58) <= 1);
    expect_that(steps, is_even, "the slots are 58 pixels apart, as in Dota");
    for (slot, place) in places.iter().enumerate() {
        let [x, y, width, height] = *place;
        let middle = [x + width / 4, y + height / 4, width / 2, height / 2];
        let brightness = screen.brightness(middle);
        let mean = brightness.iter().sum::<f32>() / brightness.len() as f32;
        let is_frame = matches!(slot, 3 | 4);
        expect_that((slot, mean), mean > 15.0, "every slot has a picture");
        expect(
            (slot, mean < 120.0),
            Expected::contract(
                "only the frames of the two spells are dark",
                (slot, is_frame),
            ),
        );
    }
    hover(&mut screen, &["abilities", "Ability3", "AbilityButton"]);
    screen.save("invoker_empty_slot");
    expect(
        texts(screen.ui(), &["Tooltips"]).join("/"),
        Expected::contract(
            "the frame tells what comes there",
            "INVOKED SPELL/Level 0/ABILITY: Passive/Casting Invoke will replace this slot with one \
             of ten unique spells based on Invoker's currently active Quas, Wex, and Exort buffs."
                .to_owned(),
        ),
    );
    let window = ["Tooltips", "@first:DOTATooltipAbility", "Contents"];
    expect_window(place(screen.ui(), &window), [1012, 872, 360, 188]);
}

#[test]
fn an_invoked_spell_takes_the_place_of_a_frame() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::INVOKER);
    screen.act(Action::Setup(Cheat::Levels { count: 10 }));
    screen.act(Action::Setup(Cheat::MaxAbilities));
    screen.act(Action::Setup(Cheat::Wtf { on: true }));
    for slot in [0, 0, 0, 5] {
        screen.act(Action::Cast(
            AbilitySlot::new(slot).expect("valid slot"),
            Target::None,
        ));
    }
    for _ in 0..30 {
        screen.settle();
    }
    screen.save("invoker_invoked");
    expect(
        buttons(screen.ui()).len(),
        Expected::contract("there are still six slots", 6),
    );
    hover(&mut screen, &["abilities", "Ability3", "AbilityButton"]);
    let told = texts(screen.ui(), &["Tooltips"]);
    expect(
        told.first().map(String::as_str),
        Expected::contract("three of Quas make Cold Snap", Some("COLD SNAP")),
    );
}

/// The orbs that the row over the bar shows, from the left.
fn orbs_shown(screen: &Screen) -> Vec<AbilityId> {
    let ui = screen.ui();
    let row = panel(ui, &["buffs"]);
    let icons = ui.descendants(row).unwrap().iter();
    let icons = icons.filter(|icon| icon.parent == Some(row) && icon.geometry.visible);
    let icons = icons.map(|icon| {
        let [x, y, width, height] = place_of(ui, icon.id);
        let middle = [x + width / 4, y + height / 4, width / 2, height / 2];
        orb_of(screen, middle)
    });
    icons.collect()
}

#[test]
fn the_three_orbs_that_invoker_took_last_are_shown_oldest_first() {
    use AbilityId as Orb;
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::INVOKER);
    screen.act(Action::Setup(Cheat::Levels { count: 5 }));
    for slot in [0, 1, 2] {
        screen.act(Action::Learn(AbilitySlot::new(slot).expect("valid slot")));
    }
    expect(
        orbs_shown(&screen),
        Expected::contract("there is no orb before one is taken", Vec::new()),
    );
    for (name, casts, orbs) in [
        ("Q", &[0][..], &[Orb::QUAS][..]),
        ("QQQ", &[0, 0], &[Orb::QUAS, Orb::QUAS, Orb::QUAS]),
        ("QQE", &[2], &[Orb::QUAS, Orb::QUAS, Orb::EXORT]),
        ("QEW", &[1], &[Orb::QUAS, Orb::EXORT, Orb::WEX]),
        ("WWW", &[1, 1], &[Orb::WEX, Orb::WEX, Orb::WEX]),
    ] {
        for &slot in casts {
            screen.act(Action::Cast(
                AbilitySlot::new(slot).expect("valid slot"),
                Target::None,
            ));
        }
        for _ in 0..20 {
            screen.settle();
        }
        screen.save(&format!("invoker_orbs_{name}"));
        expect(
            (name, orbs_shown(&screen)),
            Expected::contract("an icon for each orb, oldest first", (name, orbs.to_vec())),
        );
    }
}

/// The orb that a picture shows, by its colour: Quas is blue, Wex is purple and Exort is orange.
fn orb_of(screen: &Screen, part: [usize; 4]) -> AbilityId {
    let colours = screen.colours(part);
    let sum = |channel: usize| {
        colours
            .iter()
            .map(|colour| u32::from(colour[channel]))
            .sum::<u32>()
    };
    let [red, green, blue] = [0, 1, 2].map(sum);
    if blue > red && green > red {
        AbilityId::QUAS
    } else if blue > green && red > green {
        AbilityId::WEX
    } else {
        AbilityId::EXORT
    }
}

#[test]
fn the_badge_of_aghanim_tells_what_each_item_does_for_the_hero() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::HUSKAR);
    hover(&mut screen, &["@first:DOTAAghsStatusDisplay"]);
    screen.save("aghanim_badge_huskar");
    let told = texts(screen.ui(), &["Tooltips"]);
    let wanted = [
        "Aghanim's Scepter",
        "LIFE BREAK",
        "UPGRADE",
        "Forces the enemy target to attack Huskar and increases cast range.",
        "TAUNT DURATION: 3\nCAST RANGE BONUS: 250",
        "Aghanim's Shard",
        "BERSERKER'S BLOOD",
        "UPGRADE",
    ];
    expect(
        told[..8].to_vec(),
        Expected::contract(
            "the tooltip says what Dota's does",
            wanted.map(str::to_owned).to_vec(),
        ),
    );
    let badge = place(screen.ui(), &["@first:DOTAAghsStatusDisplay"]);
    let window = place(screen.ui(), &["DOTAHUDAghsStatusTooltip", "Contents"]);
    let is_over = window[1] + window[3] <= badge[1];
    expect_that(
        (window, badge),
        is_over,
        "the tooltip stands over the badge",
    );
}

#[test]
fn the_badge_of_aghanim_lists_the_options_that_invoker_has() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::INVOKER);
    hover(&mut screen, &["@first:DOTAAghsStatusDisplay"]);
    screen.save("aghanim_badge_invoker");
    let told = texts(screen.ui(), &["Tooltips"]);
    let head = |text: &String| {
        text.chars().any(char::is_alphabetic)
            && *text == text.to_uppercase()
            && text != "UPGRADE"
            && !text.contains(':')
    };
    let names: Vec<_> = told.iter().filter(|text| head(text)).cloned().collect();
    let wanted = [
        "QUAS",
        "ICE WALL",
        "OPTION 1",
        "WEX",
        "TORNADO",
        "OPTION 2",
        "EXORT",
        "SUN STRIKE",
        "OPTION 3",
    ];
    expect(
        names[..9].to_vec(),
        Expected::contract(
            "each option of the Scepter has its two abilities",
            wanted.map(str::to_owned).to_vec(),
        ),
    );
}

/// The lines of a tooltip that tell how a thing is used, and whom it affects.
fn uses(told: &[String]) -> (Option<&str>, Option<&str>) {
    let line = |title: &str| told.iter().find(|text| text.starts_with(title));
    let [kind, affects] = ["ABILITY:", "AFFECTS:"].map(line);
    (kind.map(String::as_str), affects.map(String::as_str))
}

#[test]
fn an_item_that_is_held_tells_beside_its_slot_how_it_is_used() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    let items = ["item_black_king_bar", "item_blink", "item_tango"];
    for key in items {
        let item = dotaoss_core::item_by_key(key).unwrap();
        screen.act(Action::Setup(Cheat::Item { item }));
    }
    for (name, slot, left, wanted) in [
        (
            items[0],
            "inventory_slot_0",
            1220,
            (Some("ABILITY: No Target"), None),
        ),
        (
            items[1],
            "inventory_slot_1",
            1286,
            (Some("ABILITY: Point Target"), None),
        ),
        (
            items[2],
            "inventory_slot_2",
            1352,
            (Some("ABILITY: Unit Target"), Some("AFFECTS: Trees")),
        ),
        (
            "item_tpscroll",
            "inventory_tpscroll_slot",
            1400,
            (Some("ABILITY: Channeled"), Some("AFFECTS: Allies")),
        ),
    ] {
        hover(&mut screen, &[slot]);
        screen.save(&format!("held_{name}"));
        let ui = screen.ui();
        expect(
            (name, uses(&texts(ui, &["Tooltips"]))),
            Expected::contract("how it is used is told as in Dota", (name, wanted)),
        );
        let window = place(ui, &["Tooltips", "@first:DOTATooltipAbility", "Contents"]);
        expect_that(
            (name, window[0], left),
            window[0].abs_diff(left) <= 3,
            "the tooltip is to the right of the slot, where Dota has it",
        );
    }
}

#[test]
fn the_shop_tells_what_the_scepter_does_for_the_buyer() {
    let _gpu = super::gpu_permit();
    for (hero, item, wanted) in [
        (HeroId::HUSKAR, "item_ultimate_scepter", Some("LIFE BREAK")),
        (
            HeroId::HUSKAR,
            "item_aghanims_shard",
            Some("BERSERKER'S BLOOD"),
        ),
        (
            HeroId::HUSKAR,
            "item_ultimate_scepter_2",
            Some("LIFE BREAK"),
        ),
        (HeroId::INVOKER, "item_ultimate_scepter", None),
        (HeroId::INVOKER, "item_aghanims_shard", None),
    ] {
        let mut screen = demo_of(hero);
        let told = super::hud_demo::told_in_shop(&mut screen, item);
        screen.save(&format!("aghanim_shop_{}_{item}", hero.0));
        let upgrade = told.iter().position(|text| text == "UPGRADE");
        let named = upgrade.map(|index| told[index - 1].as_str());
        expect(
            (hero, item, named),
            Expected::contract("the upgrade of the hero is told", (hero, item, wanted)),
        );
        let affects = (item == "item_ultimate_scepter").then_some("AFFECTS: Allied Heroes");
        expect(
            (hero, item, uses(&told)),
            Expected::contract(
                "how it is used is told as in Dota",
                (hero, item, (Some("ABILITY: Passive"), affects)),
            ),
        );
        let ui = screen.ui();
        let mut rows = ui.descendants(panel(ui, &["Tooltips"])).unwrap().iter();
        let options = rows.any(|row| row.name.as_deref() == Some("Choice") && row.geometry.visible);
        expect(
            (hero, item, options),
            Expected::contract("no upgrade is marked as an option", (hero, item, false)),
        );
    }
}

#[test]
fn the_talents_of_faceless_void_are_all_told() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::FACELESS_VOID);
    screen.click(&["StatBranch"], 40);
    screen.save("talents_faceless_void");
    let ui = screen.ui();
    let talents = [1, 2, 3, 4, 5, 6, 7, 8].map(|talent| {
        let label = panel(ui, &["StatBranchDrawer", &format!("UpgradeName{talent}")]);
        let [x, y, width, height] = place_of(ui, label);
        let brightness = screen.brightness([x, y, width, height]);
        let ink = brightness.iter().copied().fold(0.0, f32::max)
            - brightness.iter().copied().fold(f32::MAX, f32::min);
        expect_that(
            (talent, ink),
            ink > 100.0,
            "the text of the talent is drawn",
        );
        ui.panel(label).unwrap().text.clone().unwrap_or_default()
    });
    let mut talents = talents.to_vec();
    talents.sort();
    let mut wanted = [
        "+125 Chronosphere AoE",
        "+20% Backtrack Chance",
        "-1s Time Walk Cooldown",
        "+80 Attack Speed during Chronosphere",
        "+125 Time Walk Range",
        "+35 Time Lock Damage",
        "+0.5s Time Walk Backtrack Duration",
        "+6 Time Dilation DPS Per Cooldown",
    ]
    .map(str::to_owned)
    .to_vec();
    wanted.sort();
    expect(
        talents,
        Expected::contract("the talents read as in Dota", wanted),
    );
}

/// Dota's tooltips stand beside their buttons and away from the edge of the screen, whichever side
/// the minimap is on.
#[test]
fn the_buttons_beside_the_minimap_have_their_tooltips_beside_them() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    for (side, is_right) in [("left", false), ("right", true)] {
        let choice = if is_right { "1" } else { "0" };
        let client = screen.presenter.client_mut();
        client.choose_setting("dota_minimap_position_option", choice);
        for _ in 0..4 {
            screen.settle();
        }
        for (name, button, kind, [left, right, top, width, height]) in [
            (
                "roshan",
                "RoshanTimerContainer",
                "DOTATooltipRoshanTimer",
                [333, 1300, 844, 280, 77],
            ),
            (
                "tormentor",
                "TormentorTimerContainer",
                "DOTATooltipTormentorTimer",
                [333, 1300, 914, 280, 77],
            ),
            (
                "scan",
                "RadarButton",
                "DOTATooltipRadar",
                [313, 1200, 876, 400, 184],
            ),
            (
                "glyph",
                "glyph",
                "DOTATooltipGlyph",
                [313, 1200, 789, 400, 271],
            ),
        ] {
            hover(&mut screen, &[button]);
            screen.save(&format!("side_{side}_{name}"));
            let ui = screen.ui();
            let window = panel(ui, &["Tooltips", &format!("@first:{kind}"), "Contents"]);
            let x = if is_right { right } else { left };
            let wanted = [x, top, width, height];
            let seen = place_of(ui, window);
            let is_near = seen
                .iter()
                .zip(&wanted)
                .all(|(one, other)| one.abs_diff(*other) <= 1);
            expect_that(
                (side, name, seen, wanted),
                is_near,
                "the tooltip is where Dota has it",
            );
            // It is drawn there, dark as Dota's.
            let part = [seen[0] + 4, seen[1] + 4, seen[2] - 8, 8];
            let brightest = screen.brightness(part).into_iter().fold(0.0, f32::max);
            expect_that(
                (side, name, brightest),
                brightest < 160.0,
                "the tooltip is dark, as Dota's",
            );
        }
    }
}

fn chen_pack_dir() -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let mut options = CookOptions::for_map(
            gemdota_testkit::resolve_dota_dir(),
            MapChoice::Demo,
            HeroSelection::List(vec!["npc_dota_hero_chen".to_owned()]),
        );
        options.tier = native_harness().asset_tier();
        options.include_all_units = false;
        options.extra_templates.extend([
            "npc_dota_neutral_centaur_khan".to_owned(),
            "npc_dota_neutral_forest_troll_high_priest".to_owned(),
        ]);
        super::pack_cache::ensure_dual_pack(&options)
    })
}

fn hotkey_of(ui: &Ui, slot: &str) -> Option<String> {
    let holder = panel(ui, &["abilities", slot, "HotkeyContainer"]);
    if !ui.panel(holder).unwrap().geometry.visible {
        return None;
    }
    let label = ui.resolve(holder, "HotkeyText").unwrap();
    ui.panel(label)
        .unwrap()
        .text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn is_active_slot(ui: &Ui, slot: &str) -> bool {
    let host = panel(ui, &["abilities", slot]);
    ui.panel(host)
        .unwrap()
        .classes
        .iter()
        .any(|class| class == "is_active")
}

/// Chen's converts keep Anoint and Martyrdom in slot 3 (or slot 4 on a four-ability creep), with
/// empty entries before them on creeps with fewer abilities. The HUD bar must skip empty entries,
/// keep each visible button's hotkey bound to its real wire slot (`D` for slot 3, `F` for slot 4),
/// ignore keys pressed on empty slots, and cast/arm the right slot via both keyboard and pointer.
#[test]
fn chen_converts_skip_empty_slots_and_keep_their_slot_hotkeys() {
    use super::screen::at;
    use super::squads::{BARE, give, own_hero, tap, units};
    use dotaoss_proto::{DemoUnit, NeutralId, Team, Vec2};
    use gemdota_engine::api::Input;

    let _gpu = super::gpu_permit();
    let mut screen = Screen::with_menu(chen_pack_dir(), SIZE);
    screen.play_demo(HeroId::CHEN);

    let find_unit = |screen: &Screen, pred: &dyn Fn(&dotaoss_proto::UnitView) -> bool| {
        units(screen)
            .into_iter()
            .find(|u| u.hp > 0 && pred(u))
            .expect("expected owned unit")
    };
    let select_unit = |screen: &mut Screen, id| {
        let stamp = screen
            .presenter
            .match_snapshot(at(screen.now))
            .frame
            .expect("match frame")
            .presented();
        give(screen, Input::Select(stamp, id));
        for _ in 0..4 {
            screen.settle();
        }
    };

    // 1. Starting Zealot: `[EMPTY, EMPTY, EMPTY, chen_martyrdom]` -> 1 visible button with key D.
    let zealot = find_unit(&screen, &|u| {
        u.abilities.iter().any(|a| a.id == AbilityId::MARTYRDOM)
    });
    expect(
        zealot.abilities.iter().map(|a| a.id).collect::<Vec<_>>(),
        Expected::contract(
            "first Zealot carries three empty slots before Martyrdom in slot 3",
            vec![
                AbilityId::EMPTY,
                AbilityId::EMPTY,
                AbilityId::EMPTY,
                AbilityId::MARTYRDOM,
            ],
        ),
    );
    select_unit(&mut screen, zealot.id);
    expect(
        buttons(screen.ui()).len(),
        Expected::contract("Zealot HUD skips the three empty slots", 1),
    );
    expect(
        hotkey_of(screen.ui(), "Ability0"),
        Expected::contract(
            "Zealot Martyrdom keeps slot 3 hotkey D",
            Some("D".to_owned()),
        ),
    );
    hover(&mut screen, &["abilities", "Ability0", "AbilityButton"]);
    expect(
        texts(screen.ui(), &["Tooltips"]).first().cloned(),
        Expected::contract(
            "Zealot Ability0 tooltip names Martyrdom",
            Some("MARTYRDOM".to_owned()),
        ),
    );

    // Pressing Q/W/E on empty slots must do nothing (no order, no armed target, no refusal).
    let _ = screen.presenter.client_mut().take_ordered();
    for empty_key in ["KeyQ", "KeyW", "KeyE"] {
        tap(&mut screen, empty_key, BARE);
        expect(
            (empty_key, is_active_slot(screen.ui(), "Ability0")),
            Expected::contract("empty slot key does not arm Martyrdom", (empty_key, false)),
        );
    }
    expect(
        screen.presenter.client_mut().take_ordered(),
        Expected::contract("empty slot keys issue no orders", Vec::<String>::new()),
    );

    // Pressing D arms Martyrdom (unit-targeted slot 3); Escape cancels; clicking Ability0 arms it too.
    tap(&mut screen, "KeyD", BARE);
    expect(
        is_active_slot(screen.ui(), "Ability0"),
        Expected::contract("hotkey D arms Martyrdom in slot 3", true),
    );
    tap(&mut screen, "Escape", BARE);
    expect(
        is_active_slot(screen.ui(), "Ability0"),
        Expected::contract("Escape cancels Martyrdom targeting", false),
    );
    screen.click(&["abilities", "Ability0", "AbilityButton"], 3);
    expect(
        is_active_slot(screen.ui(), "Ability0"),
        Expected::contract("clicking Ability0 arms Martyrdom in slot 3", true),
    );
    tap(&mut screen, "Escape", BARE);

    // Prepare Chen to persuade neutral creeps beside him.
    tap(&mut screen, "F1", BARE);
    screen.act(Action::Setup(Cheat::Levels { count: 10 }));
    screen.act(Action::Setup(Cheat::MaxAbilities));
    screen.act(Action::Setup(Cheat::Wtf { on: true }));
    let chen_id = own_hero(&screen);
    let chen_pos = find_unit(&screen, &|u| u.id == chen_id).pos;
    let persuasion_slot = find_unit(&screen, &|u| u.id == chen_id)
        .abilities
        .iter()
        .position(|a| a.id == AbilityId::HOLY_PERSUASION)
        .expect("Chen has Holy Persuasion") as u8;

    let spawn_and_persuade = |screen: &mut Screen, key: &str, offset_x: i32| {
        let neutral_id = NeutralId::from_key(key).expect("known neutral key");
        let at_pos = Vec2::from_ints(chen_pos.x.to_int() + offset_x, chen_pos.y.to_int());
        tap(screen, "F1", BARE);
        screen.act(Action::Setup(Cheat::SpawnUnit {
            unit: DemoUnit::Neutral { id: neutral_id },
            team: Team::Neutral,
            at: at_pos,
        }));
        let neutral_entity = screen
            .presenter
            .match_snapshot(at(screen.now))
            .frame
            .expect("match frame")
            .units()
            .map(|u| u.observation())
            .find(|u| u.team == Team::Neutral && u.neutral_creep == Some(neutral_id) && u.hp > 0)
            .expect("spawned neutral creep")
            .id;
        screen.act(Action::Cast(
            AbilitySlot::new(persuasion_slot).expect("valid slot"),
            Target::Unit(neutral_entity),
        ));
        for _ in 0..30 {
            screen.settle();
        }
        neutral_entity
    };

    // 2. Centaur Khan convert: `[war_stomp, neutral_upgrade, EMPTY, chen_anoint]` -> 3 visible buttons.
    let khan = spawn_and_persuade(&mut screen, "npc_dota_neutral_centaur_khan", 220);
    select_unit(&mut screen, khan);
    let khan_view = find_unit(&screen, &|u| u.id == khan);
    expect(
        (
            khan_view.abilities.get(2).map(|a| a.id),
            khan_view.abilities.get(3).map(|a| a.id),
        ),
        Expected::contract(
            "Centaur Khan has an empty slot 2 before Anoint in slot 3",
            (Some(AbilityId::EMPTY), Some(AbilityId::ANOINT)),
        ),
    );
    expect(
        buttons(screen.ui()).len(),
        Expected::contract("Centaur Khan HUD skips empty slot 2", 3),
    );
    expect(
        [
            hotkey_of(screen.ui(), "Ability0"),
            hotkey_of(screen.ui(), "Ability1"),
            hotkey_of(screen.ui(), "Ability2"),
        ],
        Expected::contract(
            "Centaur Khan hotkeys are Q, passive(None), and D (slot 3)",
            [Some("Q".to_owned()), None, Some("D".to_owned())],
        ),
    );
    hover(&mut screen, &["abilities", "Ability2", "AbilityButton"]);
    expect(
        texts(screen.ui(), &["Tooltips"]).first().cloned(),
        Expected::contract(
            "Centaur Khan Ability2 tooltip names Anoint Zealot",
            Some("ANOINT ZEALOT".to_owned()),
        ),
    );

    // Pressing E (empty slot 2) must not cast Anoint; pressing Q casts War Stomp (slot 0).
    let _ = screen.presenter.client_mut().take_ordered();
    tap(&mut screen, "KeyE", BARE);
    expect(
        screen.presenter.client_mut().take_ordered(),
        Expected::contract("KeyE on empty slot 2 issues no order", Vec::<String>::new()),
    );
    expect(
        find_unit(&screen, &|u| u.id == khan)
            .abilities
            .get(3)
            .map(|a| a.id),
        Expected::contract("KeyE leaves Anoint uncast", Some(AbilityId::ANOINT)),
    );
    tap(&mut screen, "KeyQ", BARE);
    let q_orders = screen.presenter.client_mut().take_ordered();
    expect_that(
        &q_orders,
        q_orders.iter().any(|o| o.contains("Cast(AbilitySlot(0)")),
        "KeyQ casts War Stomp in slot 0",
    );

    // Pressing D casts Anoint (slot 3) and swaps slot 3 cleanly to Martyrdom with hotkey D.
    tap(&mut screen, "KeyD", BARE);
    for _ in 0..16 {
        screen.settle();
    }
    expect(
        find_unit(&screen, &|u| u.id == khan)
            .abilities
            .get(3)
            .map(|a| a.id),
        Expected::contract(
            "KeyD casts Anoint and swaps slot 3 to Martyrdom",
            Some(AbilityId::MARTYRDOM),
        ),
    );
    expect(
        (
            buttons(screen.ui()).len(),
            hotkey_of(screen.ui(), "Ability2"),
        ),
        Expected::contract(
            "Anointed Centaur Khan keeps 3 visible buttons and hotkey D",
            (3, Some("D".to_owned())),
        ),
    );
    hover(&mut screen, &["abilities", "Ability2", "AbilityButton"]);
    expect(
        texts(screen.ui(), &["Tooltips"]).first().cloned(),
        Expected::contract(
            "Anointed Centaur Khan Ability2 tooltip updates to Martyrdom",
            Some("MARTYRDOM".to_owned()),
        ),
    );

    // 3. Four-ability neutral (Forest Troll High Priest): Anoint stands in slot 4 -> hotkey F.
    let priest = spawn_and_persuade(
        &mut screen,
        "npc_dota_neutral_forest_troll_high_priest",
        -220,
    );
    select_unit(&mut screen, priest);
    let priest_view = find_unit(&screen, &|u| u.id == priest);
    expect(
        priest_view.abilities.get(4).map(|a| a.id),
        Expected::contract(
            "four-ability convert carries Anoint in slot 4",
            Some(AbilityId::ANOINT),
        ),
    );
    expect(
        (
            buttons(screen.ui()).len(),
            hotkey_of(screen.ui(), "Ability4"),
        ),
        Expected::contract(
            "four-ability convert shows 5 buttons and binds slot 4 to F",
            (5, Some("F".to_owned())),
        ),
    );
    tap(&mut screen, "KeyF", BARE);
    for _ in 0..16 {
        screen.settle();
    }
    expect(
        (
            find_unit(&screen, &|u| u.id == priest)
                .abilities
                .get(4)
                .map(|a| a.id),
            hotkey_of(screen.ui(), "Ability4"),
        ),
        Expected::contract(
            "KeyF casts Anoint in slot 4 and swaps it to Martyrdom on F",
            (Some(AbilityId::MARTYRDOM), Some("F".to_owned())),
        ),
    );
}
