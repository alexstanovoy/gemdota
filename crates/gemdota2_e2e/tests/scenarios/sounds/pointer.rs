//! What each step of a pointer over a control is answered with. Stock gives a control a sound by its
//! style or by what it does, and most have none of their own. What each expects here was heard in a
//! client of build 7029 as the pointer came, pressed, let go and left.
use super::{Ear, INTERFACE};
use dotaoss_proto::HeroId;
use gemdota2_engine::api::Gesture;
use gemdota2_testkit::{Expected, expect, hero_card};
use std::collections::BTreeSet;

/// What is heard as the pointer comes, as it presses, as it lets go, and as it has left.
type Steps = [Vec<String>; 4];

const SILENT: [&[&str]; 4] = [&[]; 4];
/// What turning to a page of the menu sounds like.
const PAGE: &[&str] = &["ui_topmenu_select", "ui_topmenu_swt"];
/// What the style of the gear gives to a press.
const GEAR: &[&str] = &["ui_rollover_micro"];

/// A place in the menu with nothing to point at.
const BESIDE_THE_MENU: [u32; 2] = [4, 400];
/// A place on the ground of the match.
const ON_THE_GROUND: [u32; 2] = [640, 200];

fn steps(told: [&[&str]; 4]) -> Steps {
    told.map(|step| step.iter().map(|name| (*name).to_owned()).collect())
}

/// Let what the last step has opened come to rest, with the pointer `away`.
fn settle(ear: &mut Ear, away: [u32; 2]) {
    ear.pointer(Gesture::Move, away);
    ear.seconds(2);
}

/// What the interface says as `gesture` is made at `pixel`, and within a third of a second of it.
fn step(ear: &mut Ear, (gesture, pixel): (Gesture, [u32; 2])) -> Vec<String> {
    ear.forget();
    ear.pointer(gesture, pixel);
    ear.frames(9);
    let cues = ear.heard.iter();
    let cues = cues.filter(|(_, sound)| sound.key.role == INTERFACE);
    cues.map(|(_, sound)| sound.event.clone()).collect()
}

/// Come to a control from `away`, press it, let go of it, and leave.
fn visit(ear: &mut Ear, at: [u32; 2], away: [u32; 2]) -> Steps {
    let visit = [
        (Gesture::Move, at),
        (Gesture::Down, at),
        (Gesture::Up, at),
        (Gesture::Move, away),
    ];
    visit.map(|made| step(ear, made))
}

fn check(ear: &mut Ear, away: [u32; 2], controls: &[(&[&str], [&[&str]; 4])]) {
    let mut heard = Vec::new();
    for (path, _) in controls {
        settle(ear, away);
        let at = ear.panel(path);
        heard.push((path.join(" "), visit(ear, at, away)));
    }
    let stock = controls.iter();
    let stock = stock.map(|(path, told)| (path.join(" "), steps(*told)));
    expect(
        heard,
        Expected::contract(
            "each step is answered as the stock client answers it, once or not at all",
            stock.collect(),
        ),
    );
}

#[test]
fn a_control_of_the_menu_answers_each_step_of_the_pointer_as_stock_does() {
    let mut ear = Ear::at_menu();
    let card = hero_card(HeroId::LINA);
    // Her page opens, and she says a word.
    let opens: [&[&str]; 4] = [&["UI.HeroCard.Hover"], &[], &["lina_lina_spawn_01"], &[]];
    check(
        &mut ear,
        BESIDE_THE_MENU,
        &[
            (&["TopBarHeroes"], [&[], &[], PAGE, &[]]),
            // The page is on already.
            (&["TopBarHeroes"], SILENT),
            (&["HeroGrid", &card], opens),
        ],
    );
}

/// The middle of the first control of a kind that is within the screen.
fn first_on_screen(ear: &Ear, kind: &str) -> [u32; 2] {
    let ui = ear.client.active_ui().expect("an interface on screen");
    let rows = ui.descendants(ui.root()).expect("its panels").iter();
    let within = rows.filter(|row| row.geometry.visible).filter_map(|row| {
        let bounds = ui.viewport().physical(row.geometry.bounds());
        let [x, y, width, height] = bounds.map(|v| i64::from(v.raw()) / 64);
        let middle = [x + width / 2, y + height / 2].map(|v| v as u32);
        (height > 0 && y > 0 && y + height < 720).then(|| (row.kind.to_string(), middle))
    });
    let within: Vec<(String, [u32; 2])> = within.collect();
    let found = within.iter().find(|(of, _)| of == kind);
    let kinds = || within.iter().map(|(of, _)| of).collect::<BTreeSet<_>>();
    found
        .unwrap_or_else(|| panic!("no {kind} on screen, but {:?}", kinds()))
        .1
}

#[test]
fn the_gear_and_a_switch_of_the_settings_answer_as_stock_does() {
    let mut ear = Ear::at_menu();
    let gear: &[&str] = &["DOTASettingsRebornButton"];
    check(&mut ear, BESIDE_THE_MENU, &[(gear, [&[], GEAR, &[], &[]])]);
    settle(&mut ear, BESIDE_THE_MENU);
    let switch = first_on_screen(&ear, "ToggleButton");
    expect(
        visit(&mut ear, switch, BESIDE_THE_MENU),
        Expected::contract("a switch makes no sound", steps(SILENT)),
    );
}

#[test]
fn a_control_of_the_match_answers_each_step_of_the_pointer_as_stock_does() {
    let mut ear = Ear::in_demo(HeroId::SHADOW_FIEND);
    let shop: &[&str] = &["quickbuy", "ShopButton"];
    check(
        &mut ear,
        ON_THE_GROUND,
        &[
            (shop, [&[], &[], &["Shop.PanelUp"], &[]]),
            (&["shop", "GridUpgradesTab"], SILENT),
            (&["shop", "GridBasicsTab"], SILENT),
            (
                &["shop", "GridBasicItemsCategory", "@first:DOTAShopItem"],
                SILENT,
            ),
            (shop, [&[], &[], &["Shop.PanelDown"], &[]]),
            (&["inventory_slot_0", "AbilityButton"], SILENT),
        ],
    );
}

#[test]
fn a_press_that_is_dragged_away_is_heard_as_a_press_and_no_more() {
    let mut ear = Ear::at_menu();
    let mut dragged = |path: &[&str]| -> Steps {
        settle(&mut ear, BESIDE_THE_MENU);
        let at = ear.panel(path);
        let away = BESIDE_THE_MENU;
        let drag = [
            (Gesture::Move, at),
            (Gesture::Down, at),
            (Gesture::Move, away),
            (Gesture::Up, away),
        ];
        drag.map(|made| step(&mut ear, made))
    };
    expect(
        [
            dragged(&["TopBarLearn"]),
            dragged(&["DOTASettingsRebornButton"]),
        ],
        Expected::contract(
            "nothing is heard of letting go elsewhere",
            [steps(SILENT), steps([&[], GEAR, &[], &[]])],
        ),
    );
}
