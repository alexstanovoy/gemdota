//! What the HUD of a match shows a player who points at things and holds keys down.
use super::{
    deterministic_capture::native_harness,
    hud_heroes::{expect_that, panel},
    hud_states::mean,
    menu_screens::menu_pack_dir,
    screen::{LOADING, Screen},
};
use dotaoss_proto::{Cheat, HeroId, ItemId};
use gemdota2_engine::api::Action;
use gemdota2_present::Modifiers;
use gemdota2_testkit::{Expected, expect};

fn demo_of_axe() -> Screen {
    let mut screen =
        Screen::with_menu(menu_pack_dir(native_harness()), [1920, 1080]).with_filmed_settings();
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

/// Which talents are marked as learned, by the number that the layout has for each.
fn learned_talents(screen: &Screen) -> Vec<u8> {
    let ui = screen.ui();
    let is_chosen = |&number: &u8| {
        let name = format!("Upgrade{number}");
        let choice = panel(ui, &["statbranchdialog", "StatBranchColumn", &name]);
        let classes = &ui.panel(choice).expect("a choice").classes;
        classes.iter().any(|class| class == "BranchChosen")
    };
    (1..=8).filter(is_chosen).collect()
}

/// Pointing at the icon shows the tree as well, but not as one that is open.
fn is_tree_open(screen: &Screen) -> bool {
    let tree = panel(screen.ui(), &["statbranchdialog"]);
    let classes = &screen.ui().panel(tree).expect("the tree").classes;
    classes.iter().any(|class| class == "ShowStatBranch")
}

/// Presses a key and lets go of it, and waits until what it does is done.
fn press_key(screen: &mut Screen, code: &str) {
    for down in [true, false] {
        screen.key(code, Modifiers::default(), down);
        screen.settle();
    }
    for _ in 0..30 {
        screen.settle();
    }
}

/// The key table of the game binds 1 and 2 to the left and the right talent, and 3 to the attributes.
/// As filmed in the game, the tree stays open while there is something to learn, and then closes.
#[test]
fn the_tree_opens_and_closes_after_all_talents_are_learned_with_keys() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    screen.act(Action::Setup(Cheat::Levels { count: 29 }));
    screen.click(&["StatBranch"], 30);
    screen.save("talents_open");
    let mut seen = vec![(learned_talents(&screen).len(), is_tree_open(&screen))];
    for code in ["Digit1", "Digit2"].into_iter().cycle().take(8) {
        press_key(&mut screen, code);
        seen.push((learned_talents(&screen).len(), is_tree_open(&screen)));
    }
    screen.save("talents_learned");
    let wanted = (0..=8).map(|learned| (learned, true)).collect();
    expect(
        seen,
        Expected::contract("each key learns a talent of the open tree", wanted),
    );
    let bonuses = [(); 7].map(|()| {
        press_key(&mut screen, "Digit3");
        is_tree_open(&screen)
    });
    screen.save("talents_and_attributes_learned");
    let mut wanted = [true; 7];
    wanted[6] = false;
    expect(
        bonuses,
        Expected::contract("the last thing to learn closes the tree", wanted),
    );
    // Down the middle of the trunk, as measured on build 7029.
    const TRUNK: [(usize, [u8; 3]); 6] = [
        (963, [241, 116, 32]),
        (973, [239, 145, 68]),
        (978, [237, 160, 86]),
        (983, [235, 175, 103]),
        (988, [233, 190, 121]),
        (998, [219, 200, 141]),
    ];
    let off = TRUNK.map(|(y, filmed)| {
        let seen = screen.colours([741, y, 1, 1])[0];
        let apart = seen.iter().zip(filmed).map(|(a, b)| a.abs_diff(b));
        (y, apart.max().unwrap_or(0))
    });
    expect(
        off.into_iter()
            .filter(|&(_, by)| by > 3)
            .collect::<Vec<_>>(),
        Expected::contract("the trunk goes from orange to gold", Vec::new()),
    );
    // The four levels from the top, each with the ground around its number.
    const LEVELS: [(usize, [f32; 3]); 4] = [
        (622, [69.5, 52.2, 38.3]),
        (677, [71.2, 53.4, 38.5]),
        (732, [62.0, 47.0, 35.3]),
        (787, [64.1, 48.5, 35.8]),
    ];
    let shown = LEVELS.map(|(y, _)| mean(&screen.colours([742, y, 40, 32])));
    let pairs = shown.iter().zip(LEVELS);
    let is_near = pairs.into_iter().all(|(seen, (_, filmed))| {
        let mut channels = seen.iter().zip(filmed);
        channels.all(|(a, b)| (a - b).abs() < 5.0)
    });
    expect_that(shown, is_near, "the levels glow");
    // The words of a learned talent, and the numbers in them, are of one colour.
    let [number, word] = [[566, 634, 26, 14], [600, 634, 130, 14]].map(|part| {
        let colours = screen.colours(part);
        let brightest = colours
            .iter()
            .max_by_key(|c| u32::from(c[0]) + u32::from(c[2]));
        *brightest.expect("a part with pixels")
    });
    expect_that(
        (number, word),
        number[0] > number[2] + 60 && word[0] > word[2] + 60,
        "a learned talent is golden, with its number",
    );
    let after = [(); 3].map(|()| {
        screen.click(&["StatBranch"], 30);
        is_tree_open(&screen)
    });
    expect(
        after,
        Expected::contract("the tree still opens and closes", [true, false, true]),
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

/// An item comes into the hands of a hero while its picture is not loaded, with nothing wrong with the
/// GPU: the host was short of memory and has let go of it. The slot is about as dark as it was
/// until the picture is there, and shows it then as if it had never been late.
#[test]
fn an_item_whose_picture_is_late_leaves_its_slot_empty_until_it_comes() {
    /// More than a file takes to load.
    const FRAMES: usize = 40;
    let _gpu = super::gpu_permit();
    let [in_time, late] = [false, true].map(|is_late| {
        let mut screen = demo_of_axe();
        let [x, y, width, height] = place(&screen, &["inventory_slot_0"]).expect("a slot");
        // Without the key and the edges of the slot, which change with an item in it.
        let inside = [x + 24, y + 16, width - 32, height - 24].map(|edge| edge as usize);
        let empty = screen.colours(inside);
        if is_late {
            screen.let_go_of_pictures();
        }
        let item = ItemId::from_key("item_radiance").expect("a known item");
        screen.order(Action::Setup(Cheat::Item { item }));
        let mut seen = vec![empty];
        let mut is_late = false;
        for _ in 0..FRAMES {
            screen.stream();
            is_late |= screen.is_waiting();
            let shown = screen.colours(inside);
            if seen.last() != Some(&shown) {
                seen.push(shown);
            }
        }
        (is_late, seen)
    });
    expect(
        [in_time.0, late.0],
        Expected::contract("only the one waits for a picture", [false, true]),
    );
    expect(
        in_time.1.len(),
        Expected::contract("the slot is empty, and then has the item in it", 2),
    );
    let ends = |seen: &[Vec<[u8; 3]>]| [seen.first().cloned(), seen.last().cloned()];
    expect(
        ends(&late.1) == ends(&in_time.1),
        Expected::contract("so it is when the picture is late", true),
    );
    // The styles take the picture of the well from a slot that has an item.
    let empty = in_time.1[0].as_flattened();
    let [_, waits @ .., _] = &late.1[..] else {
        panic!("the slot has not changed");
    };
    let lightness = waits.iter().map(|shown| -> u32 {
        let parts = shown.as_flattened().iter();
        parts.map(|&part| u32::from(part)).sum()
    });
    let lightness: Vec<_> = lightness.collect();
    expect(
        (
            lightness.len() <= LOADING,
            lightness.is_sorted_by(|before, after| before > after),
        ),
        Expected::contract(
            "its shadow falls once while the file loads, and nothing flickers",
            (true, true),
        ),
    );
    let apart = waits.iter().flat_map(|shown| {
        let pairs = shown.as_flattened().iter().zip(empty);
        pairs.map(|(a, b)| a.abs_diff(*b))
    });
    expect(
        apart.max().is_none_or(|most| most <= 12),
        Expected::contract("and is about as dark as an empty one until then", true),
    );
}
