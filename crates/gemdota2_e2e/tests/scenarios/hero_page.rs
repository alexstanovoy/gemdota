//! The page of a hero: where the hero is tried out, and what there is to read about them.
use super::{
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    hud_heroes::{expect_that, panel, place},
    menu_screens::menu_pack_dir,
    screen::{Screen, at},
};
use dotaoss_proto::{HeroId, MapId, SlotId};
use gemdota2_engine::api::{Gesture, Phase};
use gemdota2_present::Modifiers;
use gemdota2_testkit::{Expected, expect, hero_card};
use std::path::Path;

const SCREEN: [u32; 2] = [1920, 1080];
const NOWHERE: [u32; 2] = [960, 1070];
const MAPS: [&str; 2] = ["DemoMap", "FullMap"];

fn rest(screen: &mut Screen) {
    screen.hand(Gesture::Move, NOWHERE);
    for _ in 0..30 {
        screen.settle();
    }
}

/// The page of this hero, reached through the grid.
fn page_of(pack: &Path, hero: HeroId) -> Screen {
    let mut screen = Screen::with_menu(pack, SCREEN);
    screen.click(&["TopBarHeroes"], 30);
    screen.click(&["HeroGrid", &hero_card(hero)], 0);
    rest(&mut screen);
    screen
}

fn is_shown(screen: &Screen, name: &str) -> bool {
    let ui = screen.ui();
    ui.panel(panel(ui, &[name])).unwrap().geometry.visible
}

/// Which of the maps is chosen, and which can be: one that is seen and not off.
fn maps(screen: &Screen) -> [[bool; 2]; 2] {
    let ui = screen.ui();
    let maps = MAPS.map(|map| ui.panel(panel(ui, &["DemoMapMenu", map])).unwrap());
    [
        maps.map(|map| map.state.selected),
        maps.map(|map| map.geometry.visible && !map.state.disabled),
    ]
}

fn press_escape(screen: &mut Screen) {
    screen.key("Escape", Modifiers::default(), true);
    screen.key("Escape", Modifiers::default(), false);
    rest(screen);
}

/// The menu of the game is 236 pixels wide within its black border, and goes on under the maps with
/// what is for friends, which is not here, and its arrow points at the one of the button. Its ground is one grey from edge to edge.
#[test]
fn the_arrow_beside_the_demo_button_opens_the_menu_of_the_maps_where_the_game_has_it() {
    const CONTENTS: [usize; 4] = [213, 668, 240, 92];
    const GREY: [u8; 3] = [0x31, 0x31, 0x31];
    let _gpu = super::gpu_permit();
    let mut screen = page_of(
        playable_showcase_pack_dir(native_harness()),
        HeroId::SHADOW_FIEND,
    );
    let before = is_shown(&screen, "DemoMapMenu");
    screen.click(&["DemoMapButton"], 0);
    rest(&mut screen);
    screen.save("hero_demo_selector");
    let ui = screen.ui();
    let says = screen.says(&["DemoMapMenu"]);
    expect(
        (before, maps(&screen), says),
        Expected::contract(
            "a menu that offers both maps, with the demo chosen",
            (
                false,
                [[true, false], [true, true]],
                ["MAP", "Demo", "Full Map"].map(str::to_owned).to_vec(),
            ),
        ),
    );
    let contents = place(ui, &["DemoMapMenu", "Contents"]);
    let arrow = place(ui, &["DemoMapMenu", "TopArrow"]);
    let button = place(ui, &["DemoMapButton"]);
    let middle = |[x, _, width, _]: [usize; 4]| x + width / 2;
    expect_that(
        (contents, arrow, button),
        contents
            .iter()
            .zip(CONTENTS)
            .all(|(&ours, game)| ours.abs_diff(game) <= 1)
            && middle(arrow).abs_diff(middle(button)) <= 1,
        "the menu is where the game has it, under the arrow of the button",
    );
    let [left, top, width, height] = contents;
    let ground = screen.colours([left + 4, top + height - 6, width - 8, 2]);
    let is_grey = |colour: &[u8; 3]| colour.iter().zip(GREY).all(|(a, b)| a.abs_diff(b) <= 4);
    expect(
        ground.iter().all(is_grey),
        Expected::contract("one grey ground", true),
    );
    // Beside its edges, and on them.
    let line = screen.colours([0, top + height - 6, 600, 1]);
    expect(
        [214, 215, 450, 451].map(|column| is_grey(&line[column])),
        Expected::contract(
            "build 7029: from 215 to 451 exactly",
            [false, true, true, false],
        ),
    );
    // The tip of its arrow, whose first line is two pixels wide.
    let tip = screen.colours([328, 652, 4, 1]);
    expect(
        tip.iter()
            .map(|&[_, green, _]| green >= 20)
            .collect::<Vec<_>>(),
        Expected::contract(
            "build 7029: the columns 329 and 330",
            vec![false, true, true, false],
        ),
    );
    // The choice is made and seen, and the menu stays until the player clicks elsewhere.
    screen.click(&["DemoMapMenu", "FullMap"], 0);
    rest(&mut screen);
    screen.save("hero_demo_selector_full");
    let chosen = (is_shown(&screen, "DemoMapMenu"), maps(&screen)[0]);
    screen.hand(Gesture::Down, [1400, 700]);
    screen.hand(Gesture::Up, [1400, 700]);
    rest(&mut screen);
    let closed = is_shown(&screen, "DemoMapMenu");
    screen.click(&["DemoMapButton"], 5);
    let again = (is_shown(&screen, "DemoMapMenu"), maps(&screen)[0]);
    press_escape(&mut screen);
    let after = (
        is_shown(&screen, "DemoMapMenu"),
        is_shown(&screen, "HeroShowcasePage"),
    );
    expect(
        (chosen, closed, again, after),
        Expected::contract(
            "it stays open after a choice, goes with a click elsewhere or Escape, and keeps the choice",
            (
                (true, [false, true]),
                false,
                (true, [false, true]),
                (false, true),
            ),
        ),
    );
}

/// A pack without the full map has nothing to choose, and does not offer it.
#[test]
fn a_map_that_is_not_in_the_pack_cannot_be_chosen() {
    let _gpu = super::gpu_permit();
    let mut screen = page_of(menu_pack_dir(native_harness()), HeroId::AXE);
    screen.click(&["DemoMapButton"], 5);
    let under_the_demo = {
        let [left, top, width, height] = place(screen.ui(), &["DemoMapMenu", "DemoMap"]);
        [(left + width / 2) as u32, (top + height * 3 / 2) as u32]
    };
    // Where the full map would be there is nothing.
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, under_the_demo);
        screen.settle();
    }
    screen.save("hero_demo_selector_one_map");
    expect(
        (maps(&screen), screen.says(&["DemoMapMenu"])),
        Expected::contract(
            "the demo alone, and no word of another",
            (
                [[true, false], [true, false]],
                ["MAP", "Demo"].map(str::to_owned).to_vec(),
            ),
        ),
    );
}

/// Starts the demo from the page of the hero, and tells the map and the hero that are on.
fn try_out(map: Option<&str>) -> (Phase, Option<MapId>, Option<HeroId>) {
    let mut screen = page_of(
        playable_showcase_pack_dir(native_harness()),
        HeroId::SHADOW_FIEND,
    );
    if let Some(map) = map {
        screen.click(&["DemoMapButton"], 5);
        screen.click(&["DemoMapMenu", map], 5);
    }
    screen.click(&["HeroShowcasePage", "DemoHeroStartButton"], 1);
    for _ in 0..900 {
        screen.settle();
        if screen.presenter.phase() == Phase::Playing && !screen.is_waiting() {
            break;
        }
    }
    rest(&mut screen);
    screen.save(&format!("hero_demo_on_{}", map.unwrap_or("default")));
    let shown = screen.presenter.match_snapshot(at(screen.now));
    let hero = shown.frame.as_ref().and_then(|frame| {
        let hero = frame.hero(SlotId::of::<0>())?;
        hero.observation().hero
    });
    (
        screen.presenter.phase(),
        screen.presenter.client().active_map_id(),
        hero,
    )
}

const PLAYED: Option<HeroId> = Some(HeroId::SHADOW_FIEND);

#[test]
fn the_demo_button_tries_the_hero_out_on_the_small_map_unless_told_otherwise() {
    let _gpu = super::gpu_permit();
    expect(
        [None, Some("DemoMap")].map(try_out),
        Expected::contract(
            "the hero of the page on the demo map",
            [(Phase::Playing, Some(dotaoss_core::DEMO_ID), PLAYED); 2],
        ),
    );
}

#[test]
fn the_demo_button_tries_the_hero_out_on_the_full_map_when_that_is_chosen() {
    let _gpu = super::gpu_permit();
    expect(
        try_out(Some("FullMap")),
        Expected::contract(
            "the hero of the page on the map of Dota",
            (Phase::Playing, Some(dotaoss_core::DOTA_ID), PLAYED),
        ),
    );
}

/// The page about a hero is one of its own: nothing of the loadout is on it, the hero stands on its left
/// and the texts are beside them.
#[test]
fn what_there_is_to_read_about_a_hero_is_a_page_of_its_own() {
    let _gpu = super::gpu_permit();
    let mut screen = page_of(menu_pack_dir(native_harness()), HeroId::AXE);
    screen.save("hero_loadout_page");
    let shown =
        |screen: &Screen| ["HeroShowcasePage", "HeroAboutPage"].map(|page| is_shown(screen, page));
    let chosen = |screen: &Screen| {
        ["HeroesLoadout", "HeroesAbout"].map(|tab| {
            let ui = screen.ui();
            ui.panel(panel(ui, &["HeroesSecondaryNav", tab]))
                .unwrap()
                .state
                .selected
        })
    };
    let loadout = (shown(&screen), chosen(&screen));
    let hero = |screen: &Screen| screen.colours([840, 300, 240, 500]);
    let before = hero(&screen);
    screen.click(&["HeroesSecondaryNav", "HeroesAbout"], 60);
    rest(&mut screen);
    screen.save("hero_about_page");
    let about = (shown(&screen), chosen(&screen));
    expect(
        (loadout, about),
        Expected::contract(
            "one page or the other, with its tab lit",
            (
                ([true, false], [true, false]),
                ([false, true], [false, true]),
            ),
        ),
    );
    expect_that(
        "hero",
        hero(&screen) != before,
        "the hero of the loadout is not behind the page",
    );
    let text = place(screen.ui(), &["AboutTabContents", "HeroLore"]);
    let left = screen.colours([280, 262, 460, 638]);
    let lit = left
        .iter()
        .filter(|colour| colour.iter().any(|&part| part > 90))
        .count();
    expect_that(
        (text, lit),
        text[0].abs_diff(781) <= 1 && lit > 20_000,
        "the biography is where the game has it, beside the hero",
    );
}

/// The ways back: Escape, the arrow of the menu, the tab of the loadout and the one of all heroes.
#[test]
fn the_page_about_a_hero_leads_back_to_the_loadout_and_on_to_the_next_hero() {
    let _gpu = super::gpu_permit();
    let mut screen = page_of(menu_pack_dir(native_harness()), HeroId::AXE);
    let on = |screen: &mut Screen| {
        rest(screen);
        let pages = ["HeroesPage", "HeroShowcasePage", "HeroAboutPage"];
        let shown = pages.into_iter().find(|page| is_shown(screen, page));
        (
            shown.expect("a page of the heroes"),
            screen.presenter.client().selected_dashboard_hero_id(),
        )
    };
    let about = |screen: &mut Screen| screen.click(&["HeroesSecondaryNav", "HeroesAbout"], 40);
    let mut seen = Vec::new();
    about(&mut screen);
    seen.push(on(&mut screen));
    press_escape(&mut screen);
    seen.push(on(&mut screen));
    about(&mut screen);
    screen.click(&["NavigateBackButton"], 0);
    seen.push(on(&mut screen));
    screen.click(&["NavigateForwardButton"], 0);
    seen.push(on(&mut screen));
    screen.click(&["HeroesSecondaryNav", "NextHero"], 0);
    let (page, next) = on(&mut screen);
    screen.click(&["HeroesSecondaryNav", "HeroesLoadout"], 0);
    seen.push(on(&mut screen));
    screen.click(&["TopBarHeroes"], 0);
    let (grid, _) = on(&mut screen);
    let axe = Some(HeroId::AXE);
    expect(
        seen,
        Expected::contract(
            "Escape and the arrow lead to the loadout, and the tab of the next hero to theirs",
            vec![
                ("HeroAboutPage", axe),
                ("HeroShowcasePage", axe),
                ("HeroShowcasePage", axe),
                ("HeroAboutPage", axe),
                ("HeroShowcasePage", next),
            ],
        ),
    );
    expect(
        (page, next.is_some_and(|hero| hero != HeroId::AXE), grid),
        Expected::contract(
            "the next hero has the same page, and the tab of the heroes shows them all",
            ("HeroAboutPage", true, "HeroesPage"),
        ),
    );
}
