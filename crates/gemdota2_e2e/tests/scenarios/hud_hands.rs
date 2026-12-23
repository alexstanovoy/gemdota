//! What the HUD of a match shows a player who points at things and holds keys down.
use super::{deterministic_capture::native_harness, menu_screens::menu_pack_dir, screen::Screen};
use dotaoss_proto::{Cheat, HeroId, ItemId};
use gemdota2_engine::api::Action;
use gemdota2_present::Modifiers;
use gemdota2_testkit::{Expected, expect};

fn demo_of_axe() -> Screen {
    let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), [1920, 1080]);
    screen.play_demo(HeroId::AXE);
    screen
}

/// The key that is written over the tree of talents, if one is.
fn key_of_the_talents(screen: &Screen) -> Option<String> {
    let ui = screen.ui();
    let badge = ui
        .resolve(ui.root(), "StatBranchHotkey")
        .expect("the badge");
    let within = ui.descendants(badge).expect("what is on the badge").iter();
    let mut texts = within.filter(|panel| panel.geometry.visible);
    texts.find_map(|panel| panel.text.clone().filter(|text| !text.is_empty()))
}

/// Build 7029 tells the key of the talents only while Ctrl turns it into one that learns, even when
/// there is a talent to choose.
#[test]
fn the_key_of_the_talents_is_told_only_while_ctrl_is_held() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let early = key_of_the_talents(&screen);
    screen.act(Action::Setup(Cheat::Levels { count: 9 }));
    let free = key_of_the_talents(&screen);
    screen.save("hud_talent_free");
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    screen.key("ControlLeft", ctrl, true);
    screen.settle();
    let held = key_of_the_talents(&screen);
    screen.save("hud_ctrl_held");
    screen.key("ControlLeft", Modifiers::default(), false);
    screen.settle();
    expect(
        [early, free, held, key_of_the_talents(&screen)],
        Expected::contract(
            "nothing stands over the tree until Ctrl is held",
            [None, None, Some("U".to_owned()), None],
        ),
    );
}

/// Left, top, width and height of a panel, or nothing where it does not show.
fn place(screen: &Screen, path: &[&str]) -> Option<[i32; 4]> {
    let ui = screen.ui();
    let id = path
        .iter()
        .try_fold(ui.root(), |parent, name| ui.resolve(parent, name));
    let panel = ui.panel(id.expect("a known panel")).expect("a known panel");
    let bounds = ui.viewport().physical(panel.geometry.bounds());
    panel
        .geometry
        .visible
        .then(|| bounds.map(|edge| (edge.raw() + 32) / 64))
}

/// As filmed in the game: with a talent to choose the tree glows under a golden tab like those of
/// the abilities, and Ctrl puts a badge of one letter on its corner. The tab opens the talents.
#[test]
fn a_talent_to_choose_lights_the_tree_and_its_tab_opens_the_choice() {
    const TAB: [&str; 2] = ["level_stats_frame", "LevelUpTab"];
    const LIGHT: [&str; 2] = ["level_stats_frame", "LevelUpGlow"];
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let before = [place(&screen, &TAB), place(&screen, &LIGHT)];
    expect(
        before,
        Expected::contract("nothing to choose at level 1", [None, None]),
    );
    screen.act(Action::Setup(Cheat::Levels { count: 9 }));
    let [Some([left, _, width, _]), Some(_)] = [place(&screen, &TAB), place(&screen, &LIGHT)]
    else {
        panic!("a tab and a light with a talent to choose");
    };
    let tree = place(&screen, &["StatBranch"]).expect("the tree");
    let is_over = (2 * left + width).abs_diff(2 * tree[0] + tree[2]) <= 4;
    expect(
        is_over,
        Expected::contract("the tab is over the tree", true),
    );

    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    screen.key("ControlLeft", ctrl, true);
    screen.settle();
    let [.., width, height] = place(&screen, &["StatBranchHotkey"]).expect("a badge");
    expect(
        [width, height].map(|side| (14..=18).contains(&side)),
        Expected::contract("a badge as wide as its letter", [true, true]),
    );
    screen.key("ControlLeft", Modifiers::default(), false);

    screen.click(&["level_stats_frame", "LevelUpButton"], 30);
    let is_open = place(&screen, &["statbranchdialog", "StatBranchColumn"]).is_some();
    expect(
        is_open,
        Expected::contract("the tab opens the talents", true),
    );
}

/// The ground of the heading over what an item does, and the colour of its letters.
fn heading(screen: &Screen) -> [[u8; 3]; 2] {
    let ui = screen.ui();
    let window = ui.resolve(ui.root(), "DOTATooltipAbilityWindow");
    let heading = ui.resolve(window.expect("a tooltip"), "DescHeader0");
    let bounds = ui
        .panel(heading.expect("a heading"))
        .expect("a heading")
        .geometry
        .bounds();
    let [x, y, ..] = ui
        .viewport()
        .physical(bounds)
        .map(|edge| edge.raw() as usize / 64);
    let colours = screen.colours([x + 8, y + 4, 110, 18]);
    let middle = |channel: usize| {
        let mut values: Vec<u8> = colours.iter().map(|colour| colour[channel]).collect();
        values.sort_unstable();
        values[values.len() / 2]
    };
    let brightest = colours
        .iter()
        .max_by_key(|colour| colour.map(u32::from).iter().sum::<u32>());
    [
        [0, 1, 2].map(middle),
        *brightest.expect("a heading with pixels"),
    ]
}

/// Taken from the tooltips of build 7029: blue over what an item does when it is used, green when
/// that uses it up, and grey over what it does by itself.
#[test]
fn the_headings_of_items_have_the_colours_of_the_game() {
    const HEADINGS: [(&str, [[u8; 3]; 2]); 3] = [
        ("item_blink", [[48, 52, 111], [177, 177, 255]]),
        ("item_vladmir", [[36, 50, 61], [146, 161, 181]]),
        ("item_tango", [[37, 59, 39], [150, 193, 123]]),
    ];
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let mut wrong = Vec::new();
    for (slot, (key, wanted)) in HEADINGS.into_iter().enumerate() {
        let item = ItemId::from_key(key).expect("a known item");
        screen.act(Action::Setup(Cheat::Item { item }));
        let pixel = screen.middle_of(&[&format!("inventory_slot_{slot}")]);
        screen.hand(gemdota2_engine::api::Gesture::Move, pixel);
        for _ in 0..40 {
            screen.settle();
        }
        screen.save(&format!("tooltip_{key}"));
        let shown = heading(&screen);
        let is_near = shown.as_flattened().iter().zip(wanted.as_flattened());
        if !is_near.into_iter().all(|(a, b)| a.abs_diff(*b) <= 8) {
            wrong.push(format!("{key} {shown:?} instead of {wanted:?}"));
        }
    }
    expect(
        wrong,
        Expected::contract("headings as filmed in the game", Vec::<String>::new()),
    );
}
