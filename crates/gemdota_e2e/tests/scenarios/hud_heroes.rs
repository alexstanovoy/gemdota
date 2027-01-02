//! What the HUD of a match tells of a hero: its abilities, its innate, its talents, and what the
//! Scepter and the Shard do for it. All of it as build 7029 was filmed.
use super::{
    deterministic_capture::native_harness,
    duel::{Aim, Duel},
    screen::{Screen, at},
};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Cheat, DemoUnit, EntityId, HeroId, NeutralId, SlotId, Target, Team,
    UnitView, Vec2,
};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::{Action, Gesture, Input};
use gemdota_testkit::{Expected, expect, resolve_dota_dir};
use gemdota_ui::{PanelId, Ui};
use std::{
    fmt::Debug,
    path::{Path, PathBuf},
    sync::OnceLock,
};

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

/// A demo of Chen, who begins it with a Zealot.
fn chen_demo() -> Screen {
    let mut screen = Screen::with_menu(chen_pack_dir(), SIZE);
    screen.play_demo(HeroId::CHEN);
    screen
}

fn slots_of(screen: &Screen, id: EntityId) -> Vec<AbilityId> {
    let mut units = super::squads::units(screen).into_iter();
    let unit = units.find(|unit| unit.id == id);
    let abilities = unit.expect("a unit of Chen's").abilities;
    abilities.iter().map(|ability| ability.id).collect()
}

/// A neutral creep that Chen persuades with all that he can learn, in hand.
fn persuaded(screen: &mut Screen, key: &str) -> EntityId {
    use super::squads::{BARE, own_hero, tap, units};
    for cheat in [
        Cheat::Levels { count: 10 },
        Cheat::MaxAbilities,
        Cheat::Wtf { on: true },
    ] {
        screen.act(Action::Setup(cheat));
    }
    tap(screen, "F1", BARE);
    let hero = own_hero(screen);
    let persuasion = slots_of(screen, hero);
    let persuasion = persuasion
        .iter()
        .position(|&id| id == AbilityId::HOLY_PERSUASION);
    let persuasion = AbilitySlot::new(persuasion.expect("Holy Persuasion") as u8).unwrap();
    let chen = units(screen).into_iter().find(|unit| unit.id == hero);
    let at = chen.expect("Chen").pos;
    let creep = NeutralId::from_key(key).expect("a neutral creep");
    screen.act(Action::Setup(Cheat::SpawnUnit {
        unit: DemoUnit::Neutral { id: creep },
        team: Team::Neutral,
        at: Vec2::from_ints(at.x.to_int() + 220, at.y.to_int()),
    }));
    let spawned = {
        let seen = screen
            .presenter
            .match_snapshot(super::screen::at(screen.now));
        let frame = seen.frame.expect("a match is on");
        let mut units = frame.units().map(|unit| unit.observation());
        let spawned = units.find(|unit| unit.neutral_creep == Some(creep));
        spawned.expect("the creep").id
    };
    screen.act(Action::Cast(persuasion, Target::Unit(spawned)));
    super::hud_demo::wait(screen, 30);
    take_in_hand(screen, spawned);
    spawned
}

fn take_in_hand(screen: &mut Screen, id: EntityId) {
    super::hotkeys::select(screen, &[id]);
    super::hud_demo::wait(screen, 4);
}

/// The key that is written on each button of the bar.
fn keys_of_bar(ui: &Ui) -> Vec<Option<String>> {
    let count = buttons(ui).len();
    let slots = (0..count).map(|index| format!("Ability{index}"));
    slots.map(|slot| hotkey_of(ui, &slot)).collect()
}

fn named_by_tooltip(screen: &mut Screen, slot: &str) -> Option<String> {
    hover(screen, &["abilities", slot, "AbilityButton"]);
    texts(screen.ui(), &["Tooltips"]).into_iter().next()
}

/// Presses the key of a slot that is empty: nothing is ordered, aimed or refused.
fn expect_nothing_of(screen: &mut Screen, key: &'static str) {
    screen.presenter.client_mut().take_ordered();
    super::squads::tap(screen, key, super::squads::BARE);
    let ordered = screen.presenter.client_mut().take_ordered();
    let count = buttons(screen.ui()).len();
    let mut slots = (0..count).map(|index| format!("Ability{index}"));
    let is_aimed = slots.any(|slot| is_active_slot(screen.ui(), &slot));
    let is_refused = super::hotkeys::is_refused(screen);
    expect(
        (key, ordered, is_aimed, is_refused),
        Expected::contract(
            "the key of an empty slot orders, aims and is refused nothing",
            (key, Vec::new(), false, false),
        ),
    );
}

/// The bar leaves out the empty slots that stand before what Chen gives to those he leads, and each
/// button keeps the key of its real slot.
#[test]
fn the_first_zealot_of_chen_has_one_button_with_the_key_of_its_fourth_slot() {
    use super::squads::{BARE, tap, units};

    let _gpu = super::gpu_permit();
    let mut screen = chen_demo();
    let has_martyrdom =
        |unit: &UnitView| unit.abilities.iter().any(|a| a.id == AbilityId::MARTYRDOM);
    let zealot = units(&screen).into_iter().find(has_martyrdom);
    let zealot = zealot.expect("the first Zealot").id;
    take_in_hand(&mut screen, zealot);
    const EMPTY: AbilityId = AbilityId::EMPTY;
    expect(
        slots_of(&screen, zealot),
        Expected::contract(
            "three empty slots before Martyrdom",
            vec![EMPTY, EMPTY, EMPTY, AbilityId::MARTYRDOM],
        ),
    );
    expect(
        keys_of_bar(screen.ui()),
        Expected::contract("one button, of the fourth slot", vec![Some("D".to_owned())]),
    );
    expect(
        named_by_tooltip(&mut screen, "Ability0"),
        Expected::contract("its tooltip", Some("MARTYRDOM".to_owned())),
    );
    for key in ["KeyQ", "KeyW", "KeyE"] {
        expect_nothing_of(&mut screen, key);
    }

    let is_aimed = |screen: &Screen| is_active_slot(screen.ui(), "Ability0");
    tap(&mut screen, "KeyD", BARE);
    let by_key = is_aimed(&screen);
    tap(&mut screen, "Escape", BARE);
    let after_escape = is_aimed(&screen);
    screen.click(&["abilities", "Ability0", "AbilityButton"], 3);
    expect(
        (by_key, after_escape, is_aimed(&screen)),
        Expected::contract(
            "Martyrdom is aimed by its key, until Escape, and by its button",
            (true, false, true),
        ),
    );
}

#[test]
fn a_centaur_khan_of_chen_casts_by_the_keys_of_its_slots_past_an_empty_one() {
    use super::squads::{BARE, tap};

    let _gpu = super::gpu_permit();
    let mut screen = chen_demo();
    let khan = persuaded(&mut screen, "npc_dota_neutral_centaur_khan");
    let keys = || vec![Some("Q".to_owned()), None, Some("D".to_owned())];
    expect(
        slots_of(&screen, khan).split_off(2),
        Expected::contract(
            "an empty slot before Anoint",
            vec![AbilityId::EMPTY, AbilityId::ANOINT],
        ),
    );
    expect(
        keys_of_bar(screen.ui()),
        Expected::contract("War Stomp, a passive and Anoint", keys()),
    );
    expect(
        named_by_tooltip(&mut screen, "Ability2"),
        Expected::contract("the tooltip of Anoint", Some("ANOINT ZEALOT".to_owned())),
    );
    expect_nothing_of(&mut screen, "KeyE");

    tap(&mut screen, "KeyQ", BARE);
    let ordered = screen.presenter.client_mut().take_ordered();
    expect_that(
        &ordered,
        ordered.iter().any(|o| o.contains("Cast(AbilitySlot(0)")),
        "Q casts War Stomp, which is in the first slot",
    );
    tap(&mut screen, "KeyD", BARE);
    super::hud_demo::wait(&mut screen, 16);
    expect(
        slots_of(&screen, khan).split_off(2),
        Expected::contract(
            "D casts Anoint, and Martyrdom takes its slot",
            vec![AbilityId::EMPTY, AbilityId::MARTYRDOM],
        ),
    );
    expect(
        keys_of_bar(screen.ui()),
        Expected::contract("the same keys as before", keys()),
    );
    expect(
        named_by_tooltip(&mut screen, "Ability2"),
        Expected::contract("the tooltip of Martyrdom", Some("MARTYRDOM".to_owned())),
    );
}

#[test]
fn a_high_priest_of_chen_with_four_abilities_has_anoint_on_the_key_of_its_fifth_slot() {
    use super::squads::{BARE, tap};

    let _gpu = super::gpu_permit();
    let mut screen = chen_demo();
    let priest = persuaded(&mut screen, "npc_dota_neutral_forest_troll_high_priest");
    let fifth = |screen: &Screen| {
        let keys = keys_of_bar(screen.ui());
        let id = slots_of(screen, priest).get(4).copied();
        (id, keys.len(), keys.last().cloned().flatten())
    };
    expect(
        fifth(&screen),
        Expected::contract(
            "Anoint is the last of five buttons",
            (Some(AbilityId::ANOINT), 5, Some("F".to_owned())),
        ),
    );
    tap(&mut screen, "KeyF", BARE);
    super::hud_demo::wait(&mut screen, 16);
    expect(
        fifth(&screen),
        Expected::contract(
            "F casts Anoint, and Martyrdom takes its slot and its key",
            (Some(AbilityId::MARTYRDOM), 5, Some("F".to_owned())),
        ),
    );
}

/// The pack of all heroes, units and both maps, cached across scenarios.
pub(super) fn roster_pack() -> &'static Path {
    static ROSTER: OnceLock<gemdota_cooker::pack_cache::Roster> = OnceLock::new();
    let roster = ROSTER.get_or_init(|| {
        gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("the pack of all heroes")
    });
    &roster.directory
}

/// Resolves a stock hero by short slug or full `npc_dota_hero_*` key.
pub(super) fn hero(slug: &str) -> HeroId {
    gemdota_client::resolve_hero_name(slug).unwrap_or_else(|| panic!("unknown stock hero {slug}"))
}

/// A fresh 1920x1080 Hero Demo on the roster pack with audio listening and music muted.
pub(super) fn fresh_demo(hero: HeroId) -> Screen {
    let mut screen = Screen::new(roster_pack(), SIZE);
    screen.play_demo(hero);
    screen.listen();
    screen
}

/// Advances a 60 FPS screen by `ticks` 30 Hz match ticks.
pub(super) fn step_ticks(screen: &mut Screen, ticks: usize) {
    for _ in 0..2 * ticks {
        screen.settle();
    }
}

/// Moves the pointer to the middle of `id` and lets tooltips settle.
pub(super) fn hover_panel(screen: &mut Screen, id: PanelId) {
    let ui = screen.ui();
    let bounds = ui.panel(id).expect("a panel").geometry.bounds();
    let [x, y, w, h] = ui
        .viewport()
        .physical(bounds)
        .map(|edge| i64::from(edge.raw()));
    let pixel = [(x + w / 2) / 64, (y + h / 2) / 64].map(|edge| edge.max(0) as u32);
    screen.hand(Gesture::Move, pixel);
    for _ in 0..HOVER_FRAMES {
        screen.settle();
    }
}

fn is_raw_token(text: &str) -> bool {
    let names = [
        "{s:",
        "{d:",
        "{f:",
        "DOTA_Tooltip",
        "DOTA_",
        "%%",
        "bonus_",
        "special_",
    ];
    names.iter().any(|mark| text.contains(mark))
        || text.split('%').skip(1).any(|part| {
            let ident = part
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '_');
            part.contains('%') && ident.count() > 2
        })
}

pub(super) fn unit_name(ui: &Ui) -> String {
    ui.panel(panel(ui, &["UnitNameLabel"]))
        .ok()
        .and_then(|p| p.text.as_deref())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn is_panel_visible(ui: &Ui, path: &[&str]) -> bool {
    path.iter()
        .try_fold(ui.root(), |parent, name| {
            if let Some(kind) = name.strip_prefix("@first:") {
                ui.descendants(parent)
                    .ok()?
                    .iter()
                    .find(|row| row.kind == kind && row.geometry.visible)
                    .map(|row| row.id)
            } else {
                ui.resolve(parent, name).ok()
            }
        })
        .is_some_and(|id| ui.is_panel_shown(id))
}

fn select_unit(screen: &mut Screen, unit: EntityId) {
    let now = at(screen.now);
    let stamp = screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("a match is on")
        .presented();
    screen
        .presenter
        .input(now, Input::Select(stamp, unit))
        .expect("select unit");
    step_ticks(screen, 4);
}

fn ability_tooltip_lines(duel: &mut Duel, slot: usize) -> Vec<String> {
    let slot_name = format!("Ability{slot}");
    hover(
        &mut duel.screen,
        &["abilities", &slot_name, "AbilityButton"],
    );
    texts(duel.screen.ui(), &["Tooltips"])
}

fn hover_ability_titled(duel: &mut Duel, title_part: &str) -> (usize, Vec<String>) {
    let count = buttons(duel.screen.ui()).len();
    for slot in 0..count {
        let told = ability_tooltip_lines(duel, slot);
        if told.iter().any(|line| {
            line.to_ascii_lowercase()
                .contains(&title_part.to_ascii_lowercase())
        }) {
            return (slot, told);
        }
    }
    panic!("no ability tooltip mentioning {title_part:?}");
}

fn ogre_after_fireblast() -> Duel {
    let mut duel = Duel::against(HeroId::OGRE_MAGI, HeroId::AXE, [500, 0]);
    duel.cast("ogre_magi_fireblast", Aim::Foe);
    duel.ticks(25);
    duel.expect_heard(&[("Hero_OgreMagi.Fireblast.Target", 1)]);
    duel
}

fn sven_with_armour_items() -> Duel {
    let mut duel = Duel::against(HeroId::SVEN, HeroId::AXE, [500, 0]);
    for item in [
        "item_vanguard",
        "item_crimson_guard",
        "item_shivas_guard",
        "item_assault",
        "item_butterfly",
    ] {
        duel.give(item);
    }
    duel.screen.forget();
    duel.cast("item_shivas_guard", Aim::Nobody);
    duel.ticks(15);
    duel.expect_drawn("shivas_guard_active", 1);
    duel.expect_heard(&[("DOTA_Item.ShivasGuard.Activate", 1)]);
    duel
}

fn lone_druid_with_bear() -> (Duel, EntityId) {
    let mut duel = Duel::against(HeroId::LONE_DRUID, HeroId::AXE, [900, 0]);
    duel.cast("lone_druid_spirit_bear", Aim::Nobody);
    duel.ticks(60);
    let bear = duel
        .units(|unit| {
            unit.template
                .and_then(|t| t.key())
                .is_some_and(|key| key.contains("lone_druid_bear"))
                .then_some(unit.id)
        })
        .into_iter()
        .next()
        .expect("the Spirit Bear");
    select_unit(&mut duel.screen, bear);
    (duel, bear)
}

fn pugna_after_nether_blast() -> (Screen, super::Permit) {
    let gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::PUGNA);
    screen.order(Action::Setup(Cheat::CreepSpawning { on: false }));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    step_ticks(&mut screen, 2);
    screen.order(Action::Setup(Cheat::MaxAbilities));
    screen.order(Action::Setup(Cheat::ToggleUpgrade { scepter: true }));
    step_ticks(&mut screen, 30);
    screen.forget();
    let own = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("a match")
        .hero(SlotId::of::<0>())
        .expect("own hero")
        .observation()
        .clone();
    let blast = own
        .abilities
        .iter()
        .position(|a| a.id == AbilityId::from_key("pugna_nether_blast").expect("blast"))
        .expect("nether blast slot");
    let spot = own.pos + Vec2::from_ints(300, 0);
    screen.order(Action::Cast(
        AbilitySlot::new(blast as u8).expect("valid slot"),
        Target::Pos(spot),
    ));
    step_ticks(&mut screen, 24);
    expect(
        (
            screen.peak() > 0.05,
            screen.heard("Hero_Pugna.NetherBlastPreCast"),
            screen.drawn("pugna_netherblast_pre") >= 1,
        ),
        Expected::contract("Nether Blast pre-cast is seen and heard", (true, 1, true)),
    );
    (screen, gpu)
}

fn visage_with_familiar() -> (Duel, EntityId) {
    let mut duel = Duel::alone(hero("visage"));
    let spot = duel.read(duel.own(), |u| u.pos) + Vec2::from_ints(350, -40);
    duel.cheat(Cheat::Teleport { at: spot });
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("visage_summon_familiars", Aim::Nobody);
    duel.ticks(40);
    let familiar = duel
        .units(|unit| {
            unit.template
                .and_then(|t| t.key())
                .is_some_and(|key| key == "npc_dota_visage_familiar3")
                .then_some(unit.id)
        })
        .into_iter()
        .next()
        .expect("a familiar");
    expect(
        is_panel_visible(duel.screen.ui(), &["center_block", "StatBranch"]),
        Expected::contract("a hero shows the talent tree", true),
    );
    select_unit(&mut duel.screen, familiar);
    duel.ticks(15);
    duel.expect_heard(&[("Hero_Visage.SummonFamiliars.Cast", 1)]);
    let called = unit_name(duel.screen.ui());
    expect(
        called.to_ascii_lowercase(),
        Expected::contract(
            "the selected familiar is named Familiar",
            "familiar".to_owned(),
        ),
    );
    (duel, familiar)
}

#[test]
#[ignore = "red: GD-G01-025: how the script of a spell wants a value shown is not read"]
fn the_window_of_ice_vortex_tells_percentages() {
    let mut duel = Duel::against(HeroId::ANCIENT_APPARITION, HeroId::AXE, [500, 0]);
    duel.cast("ancient_apparition_ice_vortex", Aim::Ground([250, 0]));
    duel.ticks(30);
    duel.expect_heard(&[("Hero_Ancient_Apparition.IceVortexCast", 1)]);
    let lines = ability_tooltip_lines(&mut duel, 1);
    let slow_line = lines
        .iter()
        .find(|line| line.to_ascii_lowercase().contains("movement slow"))
        .cloned();
    let slow = slow_line.unwrap_or_else(|| panic!("its window is open: {lines:?}"));
    let is_share = slow.contains("25%") && !slow.contains("-25");
    expect_that(
        slow,
        is_share,
        "a slow percentage is shown with % and without a minus sign",
    );
}

#[test]
#[ignore = "red: GD-G01-026: the window tells the rule of the simulator and not what the script says"]
fn the_window_of_acid_spray_says_that_it_does_not_pierce() {
    let mut duel = Duel::against(HeroId::ALCHEMIST, HeroId::AXE, [500, 0]);
    duel.cast("alchemist_acid_spray", Aim::Ground([250, 0]));
    duel.ticks(30);
    duel.expect_heard(&[("Hero_Alchemist.AcidSpray", 1)]);
    let acid = ability_tooltip_lines(&mut duel, 0)
        .join(" ")
        .to_ascii_lowercase();
    let (_, after) = acid
        .split_once("pierces debuff immunity")
        .expect("Acid Spray tooltip tells whether it pierces debuff immunity");
    let answer = after
        .split(|c: char| !c.is_alphabetic())
        .find(|word| ["yes", "no"].contains(word));
    expect(
        answer,
        Expected::contract("Acid Spray does not pierce debuff immunity", Some("no")),
    );
    let rage = ability_tooltip_lines(&mut duel, 3)
        .join(" ")
        .to_ascii_lowercase();
    expect(
        rage.contains("pierces debuff immunity"),
        Expected::contract("Chemical Rage omits the debuff immunity line", false),
    );
    let mut am = Duel::alone(hero("antimage"));
    for (slot, name) in [(1, "Blink"), (2, "Counterspell")] {
        let told = ability_tooltip_lines(&mut am, slot)
            .join(" ")
            .to_ascii_lowercase();
        expect(
            (name, told.contains("pierces debuff immunity")),
            Expected::contract(
                "self-utility spells omit the debuff immunity line",
                (name, false),
            ),
        );
    }
}

#[test]
#[ignore = "red: GD-G01-027: the damage that an ability has outside of its values has no line"]
fn the_window_of_ice_blast_tells_its_damage() {
    let mut duel = Duel::against(HeroId::ANCIENT_APPARITION, HeroId::AXE, [500, 0]);
    duel.cast("ancient_apparition_ice_vortex", Aim::Ground([250, 0]));
    duel.ticks(30);
    duel.expect_heard(&[("Hero_Ancient_Apparition.IceVortexCast", 1)]);
    let lines = ability_tooltip_lines(&mut duel, 3);
    let joined = lines.join(" ").to_ascii_lowercase();
    expect_that(
        &lines,
        joined.contains("frostbitten duration"),
        "Ice Blast tooltip is open",
    );
    let has_damage = lines.iter().any(|line| {
        let norm: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
        norm.to_ascii_lowercase()
            .contains("damage: 200 / 300 / 400")
    });
    expect_that(
        &lines,
        has_damage,
        "Ice Blast tooltip includes the line DAMAGE: 200 / 300 / 400",
    );
}

#[test]
fn windows_of_abilities_and_talents_tell_everything_in_words() {
    let _gpu = super::gpu_permit();
    let mut raw = Vec::new();
    for key in ["arc_warden", "axe", "bane", "batrider", "beastmaster"] {
        let mut screen = fresh_demo(hero(key));
        step_ticks(&mut screen, 30);
        let ui = screen.ui();
        let panels: Vec<(String, PanelId)> = ui
            .descendants(ui.root())
            .expect("HUD")
            .iter()
            .filter(|row| row.geometry.visible)
            .filter_map(|row| {
                let name = row.name.as_deref()?;
                let wanted = name
                    .strip_prefix("Ability")
                    .is_some_and(|s| s.parse::<u8>().is_ok())
                    || name == "StatBranch"
                    || name.contains("nnateDisplay")
                    || name == "AghsStatusContainer";
                wanted.then(|| {
                    let target = ui.resolve(row.id, "AbilityButton").unwrap_or(row.id);
                    (name.to_owned(), target)
                })
            })
            .collect();
        expect_that(
            (key, panels.len()),
            panels.len() >= 6,
            "hero shows ability, innate, talent and upgrade buttons",
        );
        for (button, id) in panels {
            hover_panel(&mut screen, id);
            let mut told = texts(screen.ui(), &["Tooltips"]);
            told.extend(texts(screen.ui(), &["statbranchdialog"]));
            if told.is_empty() {
                raw.push(format!("nothing is told of {button} of {key}"));
            }
            raw.extend(told.into_iter().filter(|text| is_raw_token(text)));
        }
        screen.hand(Gesture::Move, [SIZE[0] / 2, SIZE[1] / 3]);
        screen.settle();
        screen.forget();
        let pos = screen
            .presenter
            .match_snapshot(at(screen.now))
            .frame
            .expect("frame")
            .hero(SlotId::of::<0>())
            .expect("hero")
            .observation()
            .pos;
        screen.order(Action::Move(pos + Vec2::from_ints(300, 0)));
        step_ticks(&mut screen, 30);
        expect_that(
            (key, screen.peak()),
            screen.peak() > 0.05,
            "hero move is heard above the hearing bar",
        );
    }
    expect(
        raw,
        Expected::contract("zero raw tokens across hero tooltips", Vec::<String>::new()),
    );
}

#[test]
fn windows_of_abilities_and_talents_hold_no_raw_name() {
    let _gpu = super::gpu_permit();
    let mut raw = Vec::new();
    for (name, min_abilities) in [
        ("bex", 5usize),
        ("bloodseeker", 4),
        ("bounty_hunter", 5),
        ("brewmaster", 4),
        ("bristleback", 5),
    ] {
        let mut screen = fresh_demo(hero(name));
        let tree = panel(screen.ui(), &["StatBranch"]);
        hover_panel(&mut screen, tree);
        let talent_told = texts(screen.ui(), &["statbranchdialog"]);
        if talent_told.is_empty() {
            raw.push(format!("nothing is told of StatBranch of {name}"));
        }
        raw.extend(talent_told.into_iter().filter(|text| is_raw_token(text)));
        screen.order(Action::Setup(Cheat::Levels { count: 29 }));
        screen.order(Action::Setup(Cheat::MaxAbilities));
        screen.order(Action::Setup(Cheat::ToggleUpgrade { scepter: true }));
        screen.order(Action::Setup(Cheat::ToggleUpgrade { scepter: false }));
        step_ticks(&mut screen, 30);
        let ability_buttons: Vec<(String, PanelId)> = buttons(screen.ui())
            .into_iter()
            .enumerate()
            .map(|(n, id)| (format!("button{n}"), id))
            .collect();
        expect_that(
            (name, ability_buttons.len(), min_abilities),
            ability_buttons.len() >= min_abilities,
            "hero with Scepter and Shard shows all stock ability buttons including upgrade abilities",
        );
        for (button, id) in ability_buttons {
            hover_panel(&mut screen, id);
            let told = texts(screen.ui(), &["Tooltips"]);
            if told.is_empty() {
                raw.push(format!("nothing is told of {button} of {name}"));
            }
            raw.extend(told.into_iter().filter(|text| is_raw_token(text)));
        }
        expect_that(
            (name, screen.peak()),
            screen.peak() > 0.05,
            "demo upgrades and levels are heard above the hearing bar",
        );
    }
    expect(
        raw,
        Expected::contract("zero raw tokens across hero tooltips", Vec::<String>::new()),
    );
}

#[test]
#[ignore = "red: GD-G03-021: a tooltip lists the values of a level that cannot be reached"]
fn primal_split_tells_of_a_fourth_level_only_with_a_scepter() {
    let mut duel = Duel::alone(hero("brewmaster"));
    let (_, without_lines) = hover_ability_titled(&mut duel, "PRIMAL SPLIT");
    let without = without_lines.join("\n");
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(10);
    let (_, with_lines) = hover_ability_titled(&mut duel, "PRIMAL SPLIT");
    let with = with_lines.join("\n");
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "demo audio is heard",
    );
    expect_that(
        &with,
        with.contains("DURATION: 16 / 20 / 24 / 24"),
        "Primal Split with Scepter lists the fourth level",
    );
    expect_that(
        &without,
        !without.contains("DURATION: 16 / 20 / 24 / 24"),
        "Primal Split without Scepter omits the unreachable fourth level",
    );
}

#[test]
fn the_tree_of_talents_opens_under_the_mouse() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::CLINKZ);
    screen.order(Action::Setup(Cheat::MaxAbilities));
    step_ticks(&mut screen, 10);
    screen.forget();
    let strafe = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("hero")
        .observation()
        .abilities
        .iter()
        .position(|a| a.id == AbilityId::from_key("clinkz_strafe").expect("strafe"))
        .expect("strafe slot");
    screen.order(Action::Cast(
        AbilitySlot::new(strafe as u8).expect("slot"),
        Target::None,
    ));
    step_ticks(&mut screen, 20);
    expect(
        (screen.heard("Hero_Clinkz.Strafe"), screen.peak() > 0.05),
        Expected::contract("Strafe is heard once", (1, true)),
    );
    let before = screen.picture();
    hover(&mut screen, &["StatBranch"]);
    let after = screen.picture();
    let shown = is_panel_visible(screen.ui(), &["statbranchdialog", "StatBranchColumn"]);
    let box_rect = place(screen.ui(), &["statbranchdialog", "StatBranchColumn"]);
    let [left, top, width, height] = box_rect;
    let changed = (top..top + height)
        .flat_map(|y| (left..left + width).map(move |x| 4 * (y * SIZE[0] as usize + x)))
        .filter(|&off| {
            before[off..off + 3]
                .iter()
                .zip(&after[off..off + 3])
                .any(|(a, b)| a.abs_diff(*b) > 12)
        })
        .count();
    expect_that(
        (shown, changed, width * height),
        shown && changed > width * height / 2,
        "hovering StatBranch opens the talent tree dialog",
    );
}

#[test]
#[ignore = "red: GD-G04-036: the window of an ability with charges does not tell how many there are"]
fn the_window_of_death_pact_tells_its_charges() {
    let mut duel = Duel::alone(HeroId::CLINKZ);
    duel.cast("clinkz_strafe", Aim::Nobody);
    duel.ticks(30);
    duel.expect_heard(&[("Hero_Clinkz.Strafe", 1)]);
    let (_, told) = hover_ability_titled(&mut duel, "DEATH PACT");
    let of_pact = told.iter().any(|text| text.contains("consumes the target"));
    expect_that(&told, of_pact, "the window of Death Pact is open");
    let charge_line = told
        .iter()
        .find(|text| text.to_ascii_uppercase().contains("MAX CHARGES"))
        .cloned();
    let has_number = charge_line
        .as_deref()
        .is_some_and(|line| line.chars().any(|c| c.is_ascii_digit()));
    expect_that(
        (&told, charge_line),
        has_number,
        "Death Pact tooltip tells MAX CHARGES with its numeric count",
    );
}

#[test]
#[ignore = "red: GD-G04-037: an ability without a story has an empty box for it"]
fn an_ability_without_a_story_has_no_box_for_one() {
    let mut duel = Duel::alone(HeroId::CHAOS_KNIGHT);
    duel.cast("chaos_knight_phantasm", Aim::Nobody);
    duel.ticks(30);
    duel.expect_heard(&[("Hero_ChaosKnight.Phantasm", 1)]);
    let (_, told) = hover_ability_titled(&mut duel, "ARMAGEDDON");
    let ui = duel.screen.ui();
    let tooltips = panel(ui, &["Tooltips"]);
    let shows_named = |name: &str| {
        ui.descendants(tooltips)
            .expect("tooltip descendants")
            .iter()
            .any(|row| row.name.as_deref() == Some(name) && row.geometry.visible)
    };
    expect_that(
        &told,
        shows_named("AbilityDetails"),
        "the tooltip details are shown",
    );
    expect(
        shows_named("AbilityLore"),
        Expected::contract("an ability without lore hides AbilityLore", false),
    );
}

#[test]
#[ignore = "red: GD-G04-031: a spell that cannot be cast now looks as if it could"]
fn armageddon_is_grey_until_an_illusion_lives() {
    let share_of_red = |screen: &Screen, rect: [usize; 4]| {
        let all = screen.colours(rect);
        let red = all
            .iter()
            .filter(|[r, g, _]| *r > 60 && *r > 2 * (*g).min(127))
            .count();
        red as f32 / all.len().max(1) as f32
    };
    let mut ck = Duel::alone(HeroId::CHAOS_KNIGHT);
    let (slot, _) = hover_ability_titled(&mut ck, "ARMAGEDDON");
    let slot_name = format!("Ability{slot}");
    let icon_rect = place(ck.screen.ui(), &["abilities", &slot_name, "AbilityButton"]);
    let before_red = share_of_red(&ck.screen, icon_rect);
    let classes_before = ck
        .screen
        .ui()
        .panel(panel(ck.screen.ui(), &["abilities", &slot_name]))
        .expect("slot")
        .classes
        .clone();
    ck.cast("chaos_knight_phantasm", Aim::Nobody);
    ck.ticks(60);
    ck.expect_heard(&[("Hero_ChaosKnight.Phantasm", 1)]);
    let after_red = share_of_red(&ck.screen, icon_rect);
    let classes_after = ck
        .screen
        .ui()
        .panel(panel(ck.screen.ui(), &["abilities", &slot_name]))
        .expect("slot")
        .classes
        .clone();
    expect_that(
        (before_red, after_red, &classes_before, &classes_after),
        after_red > 0.3 && before_red < 0.05 && classes_before != classes_after,
        "Armageddon is desaturated and marked uncastable until an illusion lives",
    );

    // Second case: Puck's Ethereal Jaunt stays disabled/dimmed until an Illusory Orb flies.
    let mut puck = Duel::alone(HeroId::PUCK);
    let jaunt_idx = puck
        .read(puck.own(), |u| {
            u.abilities
                .iter()
                .position(|a| a.id == AbilityId::from_key("puck_ethereal_jaunt").expect("jaunt"))
        })
        .expect("jaunt slot");
    let is_enabled = |d: &Duel| {
        d.read(d.own(), |u| {
            u.abilities[jaunt_idx].own.expect("own ability").enabled
        })
    };
    expect(
        is_enabled(&puck),
        Expected::contract("Ethereal Jaunt is disabled without an orb", false),
    );
    let jaunt_name = format!("Ability{jaunt_idx}");
    let jaunt_rect = place(
        puck.screen.ui(),
        &["abilities", &jaunt_name, "AbilityButton"],
    );
    let jaunt_before = puck.screen.colours(jaunt_rect);
    let jaunt_classes_before = puck
        .screen
        .ui()
        .panel(panel(puck.screen.ui(), &["abilities", &jaunt_name]))
        .expect("jaunt panel")
        .classes
        .clone();
    puck.screen.forget();
    puck.cast("puck_illusory_orb", Aim::Ground([900, 0]));
    puck.ticks(20);
    puck.expect_heard(&[("Hero_Puck.Illusory_Orb", 1)]);
    expect(
        is_enabled(&puck),
        Expected::contract("Ethereal Jaunt is enabled while an orb flies", true),
    );
    let jaunt_after = puck.screen.colours(jaunt_rect);
    let jaunt_classes_after = puck
        .screen
        .ui()
        .panel(panel(puck.screen.ui(), &["abilities", &jaunt_name]))
        .expect("jaunt panel")
        .classes
        .clone();
    let changed = jaunt_before
        .iter()
        .zip(&jaunt_after)
        .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 12))
        .count() as f32
        / jaunt_before.len().max(1) as f32;
    expect_that(
        (changed, jaunt_classes_before, jaunt_classes_after),
        changed > 0.2,
        "Ethereal Jaunt button visually updates once an orb is flying",
    );
}

#[test]
#[ignore = "red: GD-G04-032: a mark of a level stands under the button of an innate ability"]
fn an_innate_ability_has_no_mark_of_a_level() {
    let mut duel = Duel::alone(HeroId::CHAOS_KNIGHT);
    duel.cast("chaos_knight_phantasm", Aim::Nobody);
    duel.ticks(60);
    duel.expect_heard(&[("Hero_ChaosKnight.Phantasm", 1)]);
    let (innate_slot, _) = hover_ability_titled(&mut duel, "ARMAGEDDON");
    let (ult_slot, _) = hover_ability_titled(&mut duel, "PHANTASM");
    let visible_pips = |slot: usize| {
        let name = format!("Ability{slot}");
        (0..7)
            .filter(|i| {
                is_panel_visible(
                    duel.screen.ui(),
                    &["abilities", &name, &format!("Level{i}")],
                )
            })
            .count()
    };
    let [innate_pips, ult_pips] = [visible_pips(innate_slot), visible_pips(ult_slot)];
    expect_that(
        ult_pips,
        ult_pips > 0,
        "Phantasm has visible level pips under its button",
    );
    expect(
        innate_pips,
        Expected::contract("Armageddon innate has zero level pips", 0),
    );
}

#[test]
fn pointing_at_the_talents_shows_their_tree() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::CRYSTAL_MAIDEN);
    let pos = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("hero")
        .observation()
        .pos;
    screen.forget();
    screen.order(Action::Move(pos + Vec2::from_ints(-500, 0)));
    hover(&mut screen, &["StatBranch"]);
    step_ticks(&mut screen, 25);
    expect_that(
        (screen.heard("Hero_Crystal.Footsteps"), screen.peak()),
        screen.heard("Hero_Crystal.Footsteps") > 0 && screen.peak() > 0.05,
        "Crystal Maiden walks aloud",
    );
    expect(
        is_panel_visible(screen.ui(), &["statbranchdialog", "StatBranchColumn"]),
        Expected::contract("pointing at StatBranch shows the talent tree", true),
    );
}

#[test]
fn nothing_shines_through_the_buttons_of_a_bear() {
    let (mut duel, _) = lone_druid_with_bear();
    duel.ticks(60);
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "summoning the Spirit Bear is heard",
    );
    let ui = duel.screen.ui();
    let first = place_of(ui, buttons(ui)[0]);
    let glow_overlaps = is_panel_visible(ui, &["level_stats_frame", "LevelUpGlow"]) && {
        let glow = place(ui, &["level_stats_frame", "LevelUpGlow"]);
        glow[0] < first[0] + first[2]
            && first[0] < glow[0] + glow[2]
            && glow[1] < first[1] + first[3]
            && first[1] < glow[1] + glow[3]
    };
    expect(
        glow_overlaps,
        Expected::contract(
            "LevelUpGlow does not shine through the bear's first button",
            false,
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-012: the HUD of a Spirit Bear has no attributes, talents or innate"]
fn the_hud_of_a_bear_has_all_that_the_hud_of_a_hero_has() {
    let (mut duel, bear) = lone_druid_with_bear();
    duel.ticks(30);
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "summoning the Spirit Bear is heard",
    );
    let parts = |ui: &Ui| {
        [
            is_panel_visible(ui, &["stragiint"]),
            is_panel_visible(ui, &["StatBranch"]),
            is_panel_visible(ui, &INNATE_BADGE),
        ]
    };
    let bear_parts = parts(duel.screen.ui());
    let bear_buttons = buttons(duel.screen.ui()).len();
    let own = duel.own();
    select_unit(&mut duel.screen, own);
    duel.ticks(30);
    let master_parts = parts(duel.screen.ui());
    expect(
        master_parts,
        Expected::contract("Lone Druid shows attributes, talents and innate", [true; 3]),
    );
    expect(
        (bear, bear_parts, bear_buttons),
        Expected::contract(
            "Spirit Bear shows attributes, talents, innate and four ability buttons",
            (bear, [true; 3], 4),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-032: a spell that casts itself is called a unit target"]
fn a_spell_that_casts_itself_is_called_so() {
    let mut duel = ogre_after_fireblast();
    let said = ability_tooltip_lines(&mut duel, 2)
        .join(" ")
        .to_ascii_lowercase();
    expect_that(
        &said,
        said.contains("bloodlust"),
        "Bloodlust tooltip is open",
    );
    expect_that(
        &said,
        said.contains("auto-cast"),
        "Bloodlust is labelled Auto-Cast",
    );
}

#[test]
#[ignore = "red: GD-G15-029: only what cannot be dispelled says anything of dispels"]
fn a_stun_tells_that_it_takes_a_strong_dispel() {
    let mut duel = ogre_after_fireblast();
    let stun = ability_tooltip_lines(&mut duel, 0)
        .join(" ")
        .to_ascii_lowercase();
    let burn = ability_tooltip_lines(&mut duel, 1)
        .join(" ")
        .to_ascii_lowercase();
    expect_that(&burn, burn.contains("ignite"), "Ignite tooltip is open");
    expect_that(
        &stun,
        stun.contains("strong dispels only"),
        "Fireblast tells Strong Dispels Only",
    );
    expect_that(
        &burn,
        burn.contains("dispellable: yes"),
        "Ignite tells Dispellable: Yes",
    );
}

#[test]
#[ignore = "red: GD-G15-031: an ability tells of the Scepter to who has none"]
fn an_ability_tells_of_no_upgrade_that_is_not_owned() {
    let mut duel = ogre_after_fireblast();
    let said = ability_tooltip_lines(&mut duel, 0)
        .join(" ")
        .to_ascii_lowercase();
    expect_that(
        &said,
        said.contains("fireblast"),
        "Fireblast tooltip is open",
    );
    expect_that(
        &said,
        !said.contains("is refined"),
        "without Alt held, Fireblast does not show the Scepter upgrade box",
    );
}

#[test]
#[ignore = "red: GD-G15-030: an ability tells neither whom it affects nor how it hurts"]
fn an_ability_tells_whom_it_affects_and_how_it_hurts() {
    let mut duel = ogre_after_fireblast();
    let said = ability_tooltip_lines(&mut duel, 0)
        .join(" ")
        .to_ascii_lowercase();
    expect_that(
        &said,
        said.contains("fireblast"),
        "Fireblast tooltip is open",
    );
    expect_that(
        &said,
        said.contains("enemy units") && said.contains("magical"),
        "Fireblast tells AFFECTS Enemy Units and DAMAGE TYPE Magical",
    );
}

#[test]
#[ignore = "red: GD-G15-040: no item tells whether it pierces or can be dispelled"]
fn an_item_tells_whether_it_pierces_and_can_be_dispelled() {
    let mut duel = sven_with_armour_items();
    hover(&mut duel.screen, &["inventory_slot_2"]);
    let blast = texts(duel.screen.ui(), &["Tooltips"])
        .join(" ")
        .to_ascii_lowercase();
    hover(&mut duel.screen, &["inventory_slot_3"]);
    let aura = texts(duel.screen.ui(), &["Tooltips"])
        .join(" ")
        .to_ascii_lowercase();
    expect_that(
        &blast,
        blast.contains("arctic blast"),
        "Shiva's Guard tooltip is open",
    );
    expect_that(
        &blast,
        blast.contains("dispellable"),
        "Shiva's Guard tells dispellability",
    );
    expect_that(
        &aura,
        aura.contains("pierces debuff immunity"),
        "Assault Cuirass tells debuff immunity piercing",
    );
}

#[test]
#[ignore = "red: GD-G15-035: no item tells that it can be taken apart"]
fn an_item_that_comes_apart_says_so() {
    let mut duel = sven_with_armour_items();
    hover(&mut duel.screen, &["inventory_slot_0"]);
    let said = texts(duel.screen.ui(), &["Tooltips"])
        .join(" ")
        .to_ascii_lowercase();
    expect_that(&said, said.contains("vanguard"), "Vanguard tooltip is open");
    expect_that(
        &said,
        said.contains("can be disassembled"),
        "Vanguard tells Can be Disassembled",
    );
}

#[test]
#[ignore = "red: GD-G15-033: the window of Multicast leaves his strength out"]
fn the_chances_of_a_multicast_count_his_strength() {
    let mut duel = ogre_after_fireblast();
    let strength = duel.read(duel.own(), |u| u.attributes.strength.to_f32());
    let expected_2x = 75.0 + strength / 16.0;
    let whole_or_dec = format!("{expected_2x:.2}");
    let said = ability_tooltip_lines(&mut duel, 3)
        .join(" ")
        .to_ascii_lowercase();
    expect_that(
        &said,
        said.contains("multicast"),
        "Multicast tooltip is open",
    );
    let has_scaled = said.contains(&whole_or_dec) || said.contains(&format!("{expected_2x:.1}%"));
    expect_that(
        (&said, &whole_or_dec),
        has_scaled,
        "Multicast tooltip includes the strength-scaled 2x chance",
    );
}

#[test]
#[ignore = "red: GD-G15-039: the damage of a spell is written in grey and white"]
fn the_damage_of_a_spell_has_the_colour_of_its_kind() {
    let mut duel = ogre_after_fireblast();
    let lines = ability_tooltip_lines(&mut duel, 1);
    let joined = lines.join(" ").to_ascii_lowercase();
    expect_that(&joined, joined.contains("ignite"), "Ignite tooltip is open");
    let ui = duel.screen.ui();
    let tooltips = panel(ui, &["Tooltips"]);
    let is_magic_blue = |color: [u8; 4]| {
        [91_u8, 147, 209]
            .iter()
            .zip(color)
            .all(|(target, got)| target.abs_diff(got) < 32)
    };
    let damage_rows: Vec<_> = ui
        .descendants(tooltips)
        .expect("tooltip descendants")
        .iter()
        .filter(|row| {
            row.geometry.visible
                && row
                    .text
                    .as_deref()
                    .is_some_and(|t| t.to_ascii_lowercase().contains("burn damage"))
        })
        .collect();
    expect_that(
        damage_rows.len(),
        !damage_rows.is_empty(),
        "Ignite tooltip contains a Burn Damage line",
    );
    let has_blue_span = damage_rows.iter().any(|row| {
        is_magic_blue(row.style.text.color)
            || row.runs.iter().any(|run| is_magic_blue(run.style.color))
    });
    expect(
        has_blue_span,
        Expected::contract("magical spell damage uses a blue styled text span", true),
    );
}

#[test]
#[ignore = "red: GD-G15-028: a window writes by -30% where the game writes by 30%"]
fn what_an_item_takes_away_is_written_without_a_minus() {
    let mut duel = sven_with_armour_items();
    hover(&mut duel.screen, &["inventory_slot_2"]);
    let blast = texts(duel.screen.ui(), &["Tooltips"])
        .join(" ")
        .to_ascii_lowercase();
    hover(&mut duel.screen, &["inventory_slot_3"]);
    let aura = texts(duel.screen.ui(), &["Tooltips"])
        .join(" ")
        .to_ascii_lowercase();
    expect_that(
        &blast,
        blast.contains("arctic blast"),
        "Shiva's Guard tooltip is open",
    );
    expect_that(
        &aura,
        aura.contains("assault aura"),
        "Assault Cuirass tooltip is open",
    );
    for (name, said) in [("shiva", blast), ("assault", aura)] {
        expect_that(
            (name, &said),
            !said.contains("by -"),
            "item tooltip writes reductions without a minus after 'by'",
        );
    }
}

#[test]
#[ignore = "red: GD-G17-033: a cooldown that a charge of Oblivion Savant skips is not told"]
fn pugna_sees_the_cooldown_that_a_charge_would_skip() {
    let (screen, _gpu) = pugna_after_nether_blast();
    let blast = texts(screen.ui(), &["abilities", "Ability0"]);
    let has_five = blast.iter().any(|text| text == "5");
    let ui = screen.ui();
    let slot_id = panel(ui, &["abilities", "Ability0"]);
    let slot = ui.panel(slot_id).expect("Ability0");
    let has_stock_flame_class = slot.classes.iter().any(|c| c == "nether_battery_free_cast");
    let flame_container_opaque = ui
        .resolve(slot_id, "PugnaOblivionSavantContainer")
        .ok()
        .and_then(|id| ui.panel(id).ok())
        .is_some_and(|p| p.geometry.visible && p.style.opacity.raw() > 0);
    expect_that(
        (
            &blast,
            &slot.classes,
            has_stock_flame_class,
            flame_container_opaque,
        ),
        has_five && (has_stock_flame_class || flame_container_opaque),
        "Nether Blast shows its 5s skipped cooldown and stock nether_battery_free_cast flame",
    );
}

#[test]
#[ignore = "red: GD-G17-034: Oblivion Savant, which has no levels, has the mark of one under it"]
fn oblivion_savant_has_no_marks_of_levels_under_it() {
    let (screen, _gpu) = pugna_after_nether_blast();
    expect(
        is_panel_visible(screen.ui(), &["abilities", "Ability3", "Level0"]),
        Expected::contract("Oblivion Savant has no level pip under its button", false),
    );
}

#[test]
#[ignore = "red: GD-G21-027: the rules show an innate that its script hides"]
fn spirit_breaker_has_the_four_buttons_that_dota_gives_him() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(hero("spirit_breaker"));
    step_ticks(&mut screen, 30);
    let mut names = Vec::new();
    for id in buttons(screen.ui()) {
        hover_panel(&mut screen, id);
        names.extend(texts(screen.ui(), &["Tooltips"]).into_iter().next());
    }
    expect(
        names,
        Expected::contract(
            "Spirit Breaker shows four ability buttons without Empowering Haste",
            vec![
                "CHARGE OF DARKNESS".to_owned(),
                "BULLDOZE".to_owned(),
                "GREATER BASH".to_owned(),
                "NETHER STRIKE".to_owned(),
            ],
        ),
    );
}

#[test]
fn windows_of_abilities_and_talents_hold_no_raw_token() {
    let _gpu = super::gpu_permit();
    let mut raw = Vec::new();
    for key in [
        "spectre",
        "spirit_breaker",
        "storm_spirit",
        "sven",
        "techies",
        "templar_assassin",
        "terrorblade",
        "tidehunter",
        "tinker",
        "tiny",
    ] {
        let mut screen = fresh_demo(hero(key));
        step_ticks(&mut screen, 30);
        let ui = screen.ui();
        let mut targets: Vec<(String, PanelId)> = buttons(ui)
            .into_iter()
            .enumerate()
            .map(|(n, id)| (format!("button{n}"), id))
            .collect();
        let tree = panel(ui, &["StatBranch"]);
        targets.push(("StatBranch".to_owned(), tree));
        expect_that(
            (key, targets.len()),
            targets.len() >= 5,
            "hero shows ability buttons and talent tree",
        );
        for (button, id) in targets {
            hover_panel(&mut screen, id);
            let window = if button == "StatBranch" {
                "statbranchdialog"
            } else {
                "Tooltips"
            };
            let told = texts(screen.ui(), &[window]);
            if told.is_empty() {
                raw.push(format!("nothing is told of {button} of {key}"));
            }
            raw.extend(told.into_iter().filter(|text| is_raw_token(text)));
        }
    }
    expect(
        raw,
        Expected::contract("zero raw tokens across hero tooltips", Vec::<String>::new()),
    );
}

#[test]
fn a_familiar_has_no_talents_in_the_panel() {
    let (duel, _) = visage_with_familiar();
    let shown = ["StatBranch", "level_stats_frame"]
        .map(|name| is_panel_visible(duel.screen.ui(), &["center_block", name]));
    expect(
        shown,
        Expected::contract(
            "a familiar shows neither the talent tree nor its level-up tab",
            [false; 2],
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-041: spells of summoned units are drawn with levels"]
fn a_familiar_has_no_level_pips_under_its_spells() {
    let (duel, _) = visage_with_familiar();
    let ui = duel.screen.ui();
    let bar = panel(ui, &["abilities"]);
    let pips = ui
        .descendants(bar)
        .expect("abilities")
        .iter()
        .filter(|row| {
            row.geometry.visible
                && row
                    .name
                    .as_deref()
                    .and_then(|name| name.strip_prefix("Level"))
                    .is_some_and(|n| n.parse::<u8>().is_ok())
        })
        .count();
    expect(
        pips,
        Expected::contract("a familiar has zero visible level pips", 0),
    );
}

#[test]
#[ignore = "red: GD-G24-042: the row of a bounty is never filled in"]
fn a_familiar_tells_its_bounty_in_the_panel() {
    let (duel, _) = visage_with_familiar();
    let stats = texts(duel.screen.ui(), &["stats"]);
    let has_bounty = stats.iter().any(|word| word.replace(' ', "") == "100-100");
    expect_that(
        &stats,
        has_bounty,
        "a familiar shows its 100-100 gold bounty in the stats column",
    );
}

#[test]
fn each_hero_is_heard_to_rise_and_its_abilities_and_talents_are_told() {
    let _gpu = super::gpu_permit();
    const TOLD: [(&str, [&str; 3]); 6] = [
        (
            "windrunner",
            ["TAILWIND", "FOCUS FIRE", "+40 Tailwind Max Movespeed"],
        ),
        (
            "winter_wyvern",
            ["ELDWURM'S EDDA", "WINTER'S CURSE", "+10% Arctic Burn Slow"],
        ),
        (
            "wisp",
            ["EQUILIBRIUM", "RELOCATE", "-30s Relocate Cooldown"],
        ),
        (
            "witch_doctor",
            ["GRIS-GRIS", "DEATH WARD", "+6 Paralyzing Cask Bounces"],
        ),
        (
            "skeleton_king",
            ["VAMPIRIC SPIRIT", "REINCARNATION", "+40 Attack Speed"],
        ),
        (
            "zuus",
            [
                "STATIC FIELD",
                "THUNDERGOD'S WRATH",
                "3 Heavenly Jump Charges",
            ],
        ),
    ];
    for (slug, [innate, last, talent]) in TOLD {
        let mut screen = fresh_demo(hero(slug));
        screen.forget();
        screen.order(Action::Setup(Cheat::Levels { count: 9 }));
        step_ticks(&mut screen, 12);
        expect_that(
            (slug, screen.heard("General.LevelUp"), screen.peak()),
            screen.heard("General.LevelUp") > 0 && screen.peak() > 0.05,
            "hero level-up is heard aloud",
        );
        hover(&mut screen, &INNATE_BADGE);
        let innate_told = texts(screen.ui(), &["Tooltips"]);
        expect(
            (slug, innate_told.first().map(String::as_str)),
            Expected::contract("innate tooltip names the innate", (slug, Some(innate))),
        );
        hover(&mut screen, &["abilities", "Ability3", "AbilityButton"]);
        let ult_told = texts(screen.ui(), &["Tooltips"]);
        expect(
            (slug, ult_told.first().map(String::as_str)),
            Expected::contract("ultimate tooltip names the ultimate", (slug, Some(last))),
        );
        screen.click(&["StatBranch"], 20);
        let talents = texts(screen.ui(), &["StatBranchDrawer"]);
        expect_that(
            (slug, talent, &talents),
            talents.iter().any(|text| text == talent),
            "talent drawer contains the expected localized talent",
        );
    }
}

/// The innate button stays vertically aligned with the ability row and well clear of the bottom
/// screen edge across 4-, 5-, and 6-slot hero bars.
#[test]
fn the_innate_badge_stands_clear_of_the_bottom_edge() {
    let _gpu = super::gpu_permit();
    for slug in ["huskar", "kunkka", "invoker"] {
        let screen = demo_of(hero(slug));
        let ui = screen.ui();
        let innate_display = panel(ui, &["@first:DOTAInnateDisplay"]);
        let icon_rect = place(ui, &INNATE_BADGE);
        let frame_id = ui
            .descendants(innate_display)
            .expect("innate descendants")
            .iter()
            .find(|p| p.classes.iter().any(|c| c == "InnateFrame"))
            .expect("InnateFrame")
            .id;
        let frame_rect = place_of(ui, frame_id);
        let first_button = place_of(ui, buttons(ui)[0]);
        let bottom_clearance = SIZE[1] as usize - (icon_rect[1] + icon_rect[3]);
        let icon_center = [
            icon_rect[0] + icon_rect[2] / 2,
            icon_rect[1] + icon_rect[3] / 2,
        ];
        let frame_center = [
            frame_rect[0] + frame_rect[2] / 2,
            frame_rect[1] + frame_rect[3] / 2,
        ];
        let aligned_with_bar = icon_rect[1].abs_diff(first_button[1]) <= 16;
        expect_that(
            (slug, icon_rect, frame_rect, first_button, bottom_clearance),
            bottom_clearance >= 60
                && icon_center[0].abs_diff(frame_center[0]) <= 2
                && icon_center[1].abs_diff(frame_center[1]) <= 2
                && aligned_with_bar,
            "innate badge sits centered inside its frame and well clear of the bottom screen edge",
        );
    }
}

/// Each ability button's bevel/frame sits cleanly around its icon rather than overlapping the
/// interior or clipping past the slot bounds.
#[test]
fn ability_frames_sit_around_their_icons_without_overlapping() {
    let _gpu = super::gpu_permit();
    for slug in ["huskar", "kunkka", "invoker"] {
        let screen = demo_of(hero(slug));
        let ui = screen.ui();
        let count = buttons(ui).len();
        for idx in 0..count {
            let slot_name = format!("Ability{idx}");
            let button_rect = place(ui, &["abilities", &slot_name, "AbilityButton"]);
            let icon_rect = place(ui, &["abilities", &slot_name, "AbilityImage"]);
            let bevel_rect = place(ui, &["abilities", &slot_name, "AbilityBevel"]);
            let icon_fits_button = icon_rect[0] >= button_rect[0]
                && icon_rect[1] >= button_rect[1]
                && icon_rect[0] + icon_rect[2] <= button_rect[0] + button_rect[2]
                && icon_rect[1] + icon_rect[3] <= button_rect[1] + button_rect[3];
            let bevel_wraps_icon = bevel_rect[0] <= icon_rect[0]
                && bevel_rect[1] <= icon_rect[1]
                && bevel_rect[0] + bevel_rect[2] >= icon_rect[0] + icon_rect[2]
                && bevel_rect[1] + bevel_rect[3] >= icon_rect[1] + icon_rect[3];
            let same_place_and_size = bevel_rect[0].abs_diff(icon_rect[0]) <= 4
                && bevel_rect[1].abs_diff(icon_rect[1]) <= 4
                && bevel_rect[2].abs_diff(icon_rect[2]) <= 8
                && bevel_rect[3].abs_diff(icon_rect[3]) <= 8;
            expect_that(
                (slug, idx, button_rect, icon_rect, bevel_rect),
                icon_fits_button && bevel_wraps_icon && same_place_and_size,
                "ability bevel frame wraps its icon cleanly without overlapping or shifting",
            );
        }
    }
}
