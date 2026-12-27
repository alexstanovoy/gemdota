//! The shop with what is around it, the marks of what a hero has learned and of what comes back to it,
//! and the bar at the top. Every number is measured in pictures of build 7029 of the same scene.
use super::{
    hud_demo::{cell, has, hero, item, open_shop, press, press_control, take, type_in, wait},
    hud_heroes::{demo_of, demo_pack_dir, expect_that, hover, panel, place, place_of, texts},
    screen::Screen,
};
use dotaoss_proto::{
    AbilitySlot, AbilityView, Cheat, Fixed, HeroId, ItemId, ItemSlot, ModifierSpec, SlotId,
    TalentSlot, Target, UnitKind, Vec2,
};
use gemdota2_engine::api::{Action, AllyClick, Gesture};
use gemdota2_testkit::{Expected, expect};
use gemdota2_ui::Ui;

/// Where nothing of the HUD is, so that no tooltip covers what is looked at.
const ASIDE: [u32; 2] = [960, 700];

fn look_away(screen: &mut Screen) {
    screen.hand(Gesture::Move, ASIDE);
    wait(screen, 30);
}

/// Opens a tab of the shop and clicks an item there with the left button.
fn show_tree(screen: &mut Screen, key: &str) {
    let id = cell(screen, key, None);
    press(screen, id);
    look_away(screen);
}

fn is_shown(screen: &Screen, path: &[&str]) -> bool {
    let ui = screen.ui();
    ui.panel(panel(ui, path)).unwrap().geometry.visible
}

/// Whether the shop shows what an item is made of and goes into.
fn has_tree(screen: &Screen) -> bool {
    is_shown(screen, &["shop", "ItemCombines", "CombineSelected"])
}

fn light([r, g, b]: [u8; 3]) -> i32 {
    i32::from(r) + i32::from(g) + i32::from(b)
}

// ---- the stash ----

const STASH: [usize; 4] = [1629, 875, 291, 67];

fn stash_slots() -> [[usize; 4]; 6] {
    core::array::from_fn(|slot| [1652 + 42 * slot, 908, 38, 28])
}

#[test]
fn the_slots_of_the_stash_stand_in_its_frame_beside_the_open_shop() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridBasicsTab");
    look_away(&mut screen);
    screen.save("stash_empty");
    let at = |path: &[&str]| place(screen.ui(), path);
    expect(
        at(&["stash", "stash_bg"]),
        Expected::contract("the frame is where the game has it", STASH),
    );
    let slots: [_; 6] =
        core::array::from_fn(|slot| at(&["stash", &format!("stash_slot_{slot}"), "ButtonSize"]));
    expect(
        slots,
        Expected::contract("so are its six slots", stash_slots()),
    );
    // Across the middle of the slots, the wells are darker than the frame between them.
    let [left, _, width, _] = STASH;
    let row = screen.colours([left, 922, width, 1]);
    let frame = light(row[8]);
    let wells: Vec<_> = (0..row.len())
        .filter(|&x| 10 * light(row[x]) < 8 * frame)
        .collect();
    let mut runs: Vec<[usize; 2]> = Vec::new();
    for x in wells {
        match runs.last_mut() {
            Some([_, end]) if x - *end <= 2 => *end = x,
            _ => runs.push([x, x]),
        }
    }
    let widths: Vec<_> = runs.iter().map(|[start, end]| end - start + 1).collect();
    expect_that(
        &runs,
        widths.len() == 6 && widths.iter().all(|width| (36..=40).contains(width)),
        "six wells of 38 pixels are drawn within the frame",
    );
}

#[test]
fn items_in_the_stash_are_drawn_in_its_slots_alone() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    // The courier would take them out of the stash.
    screen.keep_the_courier_waiting();
    let courier = {
        let seen = screen
            .presenter
            .match_snapshot(super::screen::at(screen.now));
        let frame = seen.frame.as_ref().expect("a match is on");
        let mut units = frame.units().map(|unit| unit.observation());
        let found = units
            .find(|unit| unit.kind == UnitKind::Courier && unit.owner == Some(SlotId::of::<0>()));
        found.expect("the courier is at home").pos
    };
    screen.act(Action::Setup(Cheat::Teleport { at: courier }));
    let keys = [
        "item_boots",
        "item_gloves",
        "item_yasha",
        "item_holy_locket",
    ];
    for key in keys {
        screen.act(Action::Setup(Cheat::Item { item: item(key) }));
    }
    open_shop(&mut screen, "GridBasicsTab");
    look_away(&mut screen);
    let slots = stash_slots();
    let before = slots.map(|slot| screen.colours(slot));
    for slot in 0..keys.len() as u8 {
        screen.act(Action::MoveItem(
            ItemSlot::new(slot).expect("valid slot"),
            ItemSlot::new(9 + slot).expect("valid slot"),
        ));
    }
    look_away(&mut screen);
    screen.save("stash_filled");
    let changed = |part: usize| {
        let after = screen.colours(slots[part]);
        let pairs = before[part].iter().zip(&after);
        let changed = pairs.filter(|(old, new)| (light(**old) - light(**new)).abs() > 24);
        100 * changed.count() / after.len()
    };
    let shares: [usize; 6] = core::array::from_fn(changed);
    expect_that(
        shares,
        shares[..4].iter().all(|&share| share > 40) && shares[4..].iter().all(|&share| share == 0),
        "four slots are full of their items and two are as they were",
    );
}

// ---- what a click does ----

#[test]
fn a_left_click_shows_the_tree_of_an_item_and_only_the_right_button_takes_it() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let boots = item("item_boots");
    let held = |screen: &Screen| {
        let unit = hero(screen, HeroId::AXE);
        unit.items
            .iter()
            .flatten()
            .filter(|held| held.id == boots)
            .count()
    };
    open_shop(&mut screen, "GridBasicsTab");
    expect(
        has_tree(&screen),
        Expected::contract("no tree before a click", false),
    );
    show_tree(&mut screen, "item_boots");
    screen.save("shop_left_click");
    let seen = |screen: &Screen| (held(screen), has_tree(screen));
    let first = seen(&screen);
    show_tree(&mut screen, "item_boots");
    let again = seen(&screen);
    let tree = panel(screen.ui(), &["shop", "ItemCombines", "CombineSelected"]);
    press(&mut screen, tree);
    let in_tree = seen(&screen);
    expect(
        [first, again, in_tree],
        Expected::contract(
            "the left button takes nothing, wherever it clicks",
            [(0, true); 3],
        ),
    );
    take(&mut screen, "item_gloves", None);
    expect(
        (
            has(&screen, HeroId::AXE, item("item_gloves")),
            seen(&screen),
        ),
        Expected::contract(
            "another item is taken and the tree stays",
            (true, (0, true)),
        ),
    );
    take(&mut screen, "item_boots", None);
    look_away(&mut screen);
    screen.save("shop_right_click");
    expect(
        seen(&screen),
        Expected::contract("the item is taken once and its tree closes", (1, false)),
    );
}

/// The first line of the screen where the shop is, over the world with its many colours: it has one
/// from side to side.
fn top_of_the_shop(screen: &Screen) -> usize {
    const WIDTH: usize = 340;
    let strip = screen.colours([1560, 0, WIDTH, 400]);
    let mut lines = strip.chunks(WIDTH);
    let is_plain = |line: &[[u8; 3]]| {
        let first = line[0];
        let mut parts = line.iter().flat_map(|colour| colour.iter().zip(&first));
        parts.all(|(part, first)| part.abs_diff(*first) <= 2)
    };
    lines.position(is_plain).expect("the shop is open")
}

/// The game keeps the ground of the tree without one, so that nothing moves under the mouse.
#[test]
fn the_shop_stays_where_it_is_as_a_tree_comes_and_goes() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let seen = |screen: &mut Screen, name: &str| {
        look_away(screen);
        screen.save(&format!("shop_{name}"));
        let ground = place(screen.ui(), &["shop", "ItemCombines"]);
        (has_tree(screen), top_of_the_shop(screen), ground)
    };
    open_shop(&mut screen, "GridBasicsTab");
    let opened = seen(&mut screen, "no_tree");
    show_tree(&mut screen, "item_boots");
    let chosen = seen(&mut screen, "tree");
    take(&mut screen, "item_boots", None);
    let bought = seen(&mut screen, "bought");
    screen.click(&["shop", "GridNeutralsTab"], 30);
    let neutral = seen(&mut screen, "neutrals");
    screen.click(&["shop", "SearchTextEntry"], 4);
    type_in(&mut screen, "tread");
    let sought = seen(&mut screen, "sought");
    let ground = [1520, 776, 400, 98];
    expect(
        [opened, chosen, bought, neutral, sought],
        Expected::contract(
            "the top of the shop is at line 36, with a tree and without",
            [false, true, false, false, false].map(|tree| (tree, 36, ground)),
        ),
    );
}

/// The game has 84 pixels of pinned items between the shelves and the tree of an item. The shelves reach
/// down to the tree here: on their right margin, where no item is, one ground goes all the way down.
#[test]
fn the_shelves_of_the_shop_reach_down_to_the_tree_with_no_items_pinned_between() {
    const SHELVES: [usize; 4] = [1520, 36, 400, 740];
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridBasicsTab");
    look_away(&mut screen);
    screen.save("shop_no_pinned");
    let at = |name: &str| place(screen.ui(), &["shop", name]);
    let [shelves, tree, stash] = [
        at("HeightLimiter"),
        at("ItemCombines"),
        place(screen.ui(), &["stash", "stash_bg"]),
    ];
    expect(
        (is_shown(&screen, &["shop", "PinnedItems"]), shelves, tree),
        Expected::contract(
            "nothing is pinned, and the shelves end where the tree starts",
            (false, SHELVES, [1520, 776, 400, 98]),
        ),
    );
    expect(
        stash[1] - (tree[1] + tree[3]),
        Expected::contract("the stash hangs a pixel under the tree, as in the game", 1),
    );
    let ui = screen.ui();
    let mut within = ui.descendants(panel(ui, &["shop"])).unwrap().iter();
    let hint = within.find(|row| {
        row.classes
            .iter()
            .any(|class| class == "ItemContextMenuInstructionsContainer")
    });
    let [_, y, _, high] = place_of(ui, hint.expect("how to get the options of an item").id);
    expect_that(
        (y, high),
        (tree[1] - y - high).abs_diff(8) <= 1,
        "the hint is at the lower edge of the shelves, 8 pixels from it as in the game",
    );
    let [left, top, width, height] = SHELVES;
    let margin = screen.colours([left + width - 6, 640, 1, top + height - 641]);
    let step = margin
        .windows(2)
        .map(|pair| (light(pair[0]) - light(pair[1])).abs());
    let step = step.max().expect("a margin");
    expect_that(
        step,
        step <= 6,
        "no edge of another shelf crosses the margin",
    );
}

/// The lines at the top and at the bottom of the golden button, from the ground above it to the button and
/// from the button to the ground under it, in three columns of a picture of the shop.
fn golden_frame(
    colours: &dyn Fn([usize; 4]) -> Vec<[u8; 3]>,
    ui: &Ui,
) -> [[[&'static str; 5]; 3]; 2] {
    const TOP: usize = 1029;
    const BOTTOM: usize = 1070;
    let kind = |[red, green, blue]: [u8; 3]| match (red, blue) {
        (120.., ..=70) => "gold",
        _ if red.max(green).max(blue) < 12 => "black",
        _ => "ground",
    };
    let [left, _, width, _] = place(ui, &["quickbuy", "ShopButton"]);
    let columns = [1, 2, 3].map(|quarters| left + width * quarters / 4);
    [TOP - 1, BOTTOM - 3].map(|from| {
        let lines = columns.map(|column| colours([column, from, 1, 5]));
        lines.map(|line| std::array::from_fn(|row| kind(line[row])))
    })
}

/// What build 7029 has there. The style sheet gives the frame a pixel and a half.
const GOLDEN_FRAME: [[[&str; 5]; 3]; 2] = [
    [["ground", "gold", "black", "black", "gold"]; 3],
    [["gold", "black", "black", "gold", "ground"]; 3],
];

#[test]
fn the_golden_button_has_one_line_over_it_and_one_under_it() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridBasicsTab");
    look_away(&mut screen);
    screen.save("shop_golden_button");
    expect(
        golden_frame(&|part| screen.colours(part), screen.ui()),
        Expected::contract("build 7029: the same above and below", GOLDEN_FRAME),
    );
}

/// How wide the ring around a round button of 28 pixels is, in pixels of its own colour: where it runs
/// straight, which is at the top, at the bottom and at both sides, and halfway between those.
fn ring_widths(
    colours: &dyn Fn([usize; 4]) -> Vec<[u8; 3]>,
    [left, top, width, height]: [usize; 4],
) -> [f64; 2] {
    const AROUND: usize = 4;
    expect(
        [width, height],
        Expected::contract("the size of the button", [28; 2]),
    );
    let across = width + 2 * AROUND;
    let picture = colours([left - AROUND, top - AROUND, across, across]);
    // Everything is told by how far the middle of a pixel is from that of the button.
    let light = |x: f64, y: f64| {
        let [column, row] = [x, y].map(|at| (at + across as f64 / 2.0) as usize);
        f64::from(
            picture[row * across + column]
                .map(u16::from)
                .iter()
                .sum::<u16>(),
        )
    };
    let share = |x: f64, y: f64| {
        let far = x.hypot(y);
        let ground = [11.0, 16.5].map(|at| light(x / far * at, y / far * at));
        let ground = (ground[0] + ground[1]) / 2.0;
        // The ring gets darker from its top to its bottom, and has a whole pixel in every line.
        let line = (-14..14).map(|column| f64::from(column) + 0.5);
        let ring = line.filter(|&column| (12.0..14.5).contains(&column.hypot(y)));
        let whole = ring.map(|column| light(column, y)).fold(0.0, f64::max);
        (light(x, y) - ground).max(0.0) / (whole - ground)
    };
    let inward = |near: f64, side: f64| {
        let pixels = [11.5, 12.5, 13.5].map(|far| far * side);
        pixels.map(|far| share(near, far) + share(far, near))
    };
    let straight = [(-0.5, -1.0), (-0.5, 1.0), (0.5, -1.0), (0.5, 1.0)];
    let straight = straight.map(|(near, side)| inward(near, side).iter().sum::<f64>());
    let quarter = (0..14).flat_map(|y| (0..14).map(move |x| [x, y].map(|at| f64::from(at) + 0.5)));
    let between = quarter.filter(|[x, y]| {
        (y.atan2(*x).to_degrees() - 45.0).abs() <= 15.0 && (11.4..15.2).contains(&x.hypot(*y))
    });
    let mirrored = |[x, y]: [f64; 2]| {
        let four = [[x, y], [-x, y], [x, -y], [-x, -y]];
        four.map(|[x, y]| share(x, y)).iter().sum::<f64>()
    };
    let arc = 13.4 * 30_f64.to_radians();
    [
        straight.iter().sum::<f64>() / 8.0,
        between.map(mirrored).sum::<f64>() / (4.0 * arc),
    ]
}

/// The style sheet gives these rings a pixel and a half. The game draws hardly more than one where they run
/// straight, and nearly all of it between. These are the same measure of its picture.
fn expect_rings_of_the_game(
    colours: &dyn Fn([usize; 4]) -> Vec<[u8; 3]>,
    buttons: [[usize; 4]; 2],
) {
    const GAME: [f64; 2] = [1.15, 1.41];
    let rings = buttons.map(|button| ring_widths(colours, button));
    let is_alike = |ring: &[f64; 2]| ring.iter().zip(GAME).all(|(a, b)| (a - b).abs() <= 0.12);
    expect_that(
        rings,
        rings.iter().all(is_alike),
        "build 7029: 1.13 and 1.16 pixels straight, 1.40 and 1.41 between",
    );
}

const COURIER_BUTTONS: [&str; 2] = ["CourierBurstButton", "CourierShieldButton"];

#[test]
fn the_ring_of_a_courier_button_is_wider_between_its_sides_than_on_them() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    look_away(&mut screen);
    screen.save("courier_rings");
    let buttons = COURIER_BUTTONS.map(|button| place(screen.ui(), &[button]));
    expect_rings_of_the_game(&|part| screen.colours(part), buttons);
}

/// As a player does who looks at an item and then takes two of it: the mouse rests all the time.
#[test]
fn a_mouse_that_rests_takes_the_same_item_each_time() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let keys = [
        "item_ogre_axe",
        "item_ring_of_protection",
        "item_blink",
        "item_boots",
    ];
    open_shop(&mut screen, "GridBasicsTab");
    let bag = |screen: &Screen| -> Vec<ItemId> {
        let unit = hero(screen, HeroId::AXE);
        unit.items.iter().flatten().map(|held| held.id).collect()
    };
    let mut wanted = Vec::new();
    for key in keys {
        let [x, y, width, height] = place_of(screen.ui(), cell(&screen, key, None));
        let pixel = [x + width / 2, y + height / 2].map(|side| side as u32);
        let right = Gesture::Context(AllyClick::Follow);
        for gesture in [Gesture::Move, Gesture::Down, Gesture::Up, right, right] {
            screen.hand(gesture, pixel);
            wait(&mut screen, 30);
        }
        wanted.extend([item(key); 2]);
        let mut held = bag(&screen);
        held.sort_unstable();
        wanted.sort_unstable();
        expect(
            (key, held),
            Expected::contract("left, right, right: two of the item", (key, wanted.clone())),
        );
    }
}

/// Gold buys no neutral item, so none waits in the quick buy for it, wherever the shop shows it.
/// The game (build 7029) does put a neutral item there from the tree, though gold never buys it;
/// that is a client quirk we intentionally do not repeat.
#[test]
fn shift_with_a_left_click_puts_no_neutral_item_into_the_quick_buy() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridNeutralsTab");
    screen.click(&["shop", "ViewAllButton"], 30);
    let chosen = ["shop", "ItemCombines", "CombineSelected"];
    let state = |screen: &Screen| {
        let hud = screen.presenter.client().match_hud().unwrap().hud();
        let shown = hud.shop_item_at_panel(panel(&hud.ui, &chosen));
        let is_filled = is_shown(screen, &["quickbuy", "QuickBuySlot0"]);
        (shown.map(|shown| shown.get() - 1), is_filled)
    };
    let number = |key| Some(u32::from(item(key).0));
    let in_grid = place_of(screen.ui(), cell(&screen, "item_chipped_vest", Some(1)));
    let [x, y, width, height] = in_grid;
    screen.click_with_shift([x + width / 2, y + height / 2].map(|side| side as u32));
    wait(&mut screen, 30);
    let from_grid = state(&screen);
    let pixel = screen.middle_of(&chosen);
    screen.click_with_shift(pixel);
    wait(&mut screen, 30);
    screen.save("quick_buy_neutral");
    let vest = number("item_chipped_vest");
    expect(
        [from_grid, state(&screen)],
        Expected::contract("the item is chosen, and no more", [(vest, false); 2]),
    );
    screen.click(&["shop", "GridBasicsTab"], 30);
    show_tree(&mut screen, "item_boots");
    let pixel = screen.middle_of(&chosen);
    screen.click_with_shift(pixel);
    wait(&mut screen, 30);
    expect(
        state(&screen),
        Expected::contract("what gold buys goes there", (number("item_boots"), true)),
    );
}

#[test]
fn a_left_click_on_the_quick_buy_takes_nothing_either() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let count = |screen: &Screen| {
        let unit = hero(screen, HeroId::AXE);
        let scrolls = unit.town_portal.and_then(|scroll| scroll.charges);
        (unit.items.iter().flatten().count(), scrolls)
    };
    let before = count(&screen);
    let sticky = ["quickbuy", "StickySlot"];
    screen.click(&sticky, 30);
    expect(
        count(&screen),
        Expected::contract("the left button takes no scroll", before),
    );
    let pixel = screen.middle_of(&sticky);
    let right = Gesture::Context(AllyClick::Follow);
    screen.hand(right, pixel);
    wait(&mut screen, 20);
    let after = count(&screen);
    expect_that((before, after), after.1 > before.1, "the right button does");
}

// ---- the tree ----

/// Left and top of the items that a tree shows, from the corner of the tree.
fn tree_places(screen: &Screen) -> Vec<(String, [usize; 2])> {
    let ui = screen.ui();
    let tree = panel(ui, &["shop", "ItemCombines"]);
    let [left, top, ..] = place_of(ui, tree);
    let rows = ui.descendants(tree).unwrap().iter();
    let items = rows.filter(|row| row.kind == "DOTAShopItem" && row.geometry.visible);
    items
        .map(|row| {
            let [x, y, ..] = place_of(ui, row.id);
            (row.name.clone().unwrap(), [x - left, y - top])
        })
        .collect()
}

#[test]
fn the_tree_of_an_item_tells_no_price_and_stands_as_in_the_game() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    // The rows are where the game has them. It has 512 pixels for a row and this shop has 400, each cut
    // into as many equal parts as there are items.
    let row = |name: &str, count: usize, top: usize| {
        let middle = move |index| (400 * (2 * index + 1) + count) / (2 * count);
        let named = move |index| (format!("{name}{index}"), [middle(index) - 20, top]);
        (0..count).map(named).collect::<Vec<_>>()
    };
    let chosen = |top| vec![("CombineSelected".to_owned(), [180, top])];
    let cases = [
        (
            "GridUpgradesTab",
            "item_power_treads",
            [vec![], chosen(14), row("CombinePart", 3, 55)],
        ),
        (
            "GridUpgradesTab",
            "item_yasha",
            [
                row("CombineInto", 3, 4),
                chosen(34),
                row("CombinePart", 3, 65),
            ],
        ),
        (
            "GridBasicsTab",
            "item_blink",
            [row("CombineInto", 3, 14), chosen(55), vec![]],
        ),
    ];
    screen.click(&["quickbuy", "ShopButton"], 30);
    for (tab, key, rows) in cases {
        screen.click(&["shop", tab], 30);
        show_tree(&mut screen, key);
        screen.save(&format!("tree_{key}"));
        expect(
            texts(screen.ui(), &["shop", "ItemCombines"]),
            Expected::contract("the tree has no number in it", Vec::<String>::new()),
        );
        expect(
            tree_places(&screen),
            Expected::contract("the items stand where the game has them", rows.concat()),
        );
        // Beside the chosen item is nothing but the dark ground and a way to another item. The number
        // that was once there was yellow and light.
        let [x, y, width, height] =
            place(screen.ui(), &["shop", "ItemCombines", "CombineSelected"]);
        let beside = screen.colours([x + width + 6, y, 44, height]);
        let lit = beside
            .iter()
            .filter(|&&[r, g, _]| r > 200 && g > 170)
            .count();
        expect(
            (key, lit),
            Expected::contract("no light pixel beside the item", (key, 0)),
        );
    }
}

/// The orders are those of pictures of the game. It goes by its own numbers of items, and neither by
/// their places in the shop nor by the script.
#[test]
fn what_an_item_goes_into_stands_in_the_order_of_the_game() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let cases = [
        (
            "item_boots",
            &[
                "travel_boots",
                "phase_boots",
                "power_treads",
                "arcane_boots",
                "tranquil_boots",
            ][..],
        ),
        (
            "item_ring_of_protection",
            &["buckler", "urn_of_shadows", "soul_ring", "pavise"],
        ),
        (
            "item_blink",
            &["overwhelming_blink", "swift_blink", "arcane_blink"],
        ),
    ];
    open_shop(&mut screen, "GridBasicsTab");
    for (key, wanted) in cases {
        show_tree(&mut screen, key);
        screen.save(&format!("tree_order_{key}"));
        let hud = screen.presenter.client().match_hud().unwrap().hud();
        let rows = hud
            .ui
            .descendants(panel(&hud.ui, &["shop", "ItemCombines"]));
        let upgrades = rows.unwrap().iter().filter(|row| {
            let name = row.name.as_deref().unwrap_or_default();
            name.starts_with("CombineInto") && row.geometry.visible
        });
        let shown: Vec<_> = upgrades
            .map(|row| hud.shop_item_at_panel(row.id).unwrap().get() - 1)
            .collect();
        let wanted = wanted
            .iter()
            .map(|name| u32::from(item(&format!("item_{name}")).0));
        expect(
            (key, shown),
            Expected::contract("from the left as in the game", (key, wanted.collect())),
        );
    }
}

#[test]
fn a_part_that_the_hero_has_is_ticked_in_the_tree() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    screen.act(Action::Setup(Cheat::Item {
        item: item("item_boots"),
    }));
    open_shop(&mut screen, "GridUpgradesTab");
    show_tree(&mut screen, "item_power_treads");
    screen.save("tree_partly_owned");
    let whites = [0, 1, 2].map(|part| {
        let name = format!("CombinePart{part}");
        let [x, y, width, _] = place(screen.ui(), &["shop", "ItemCombines", &name]);
        let corner = screen.colours([x + width - 14, y + 1, 13, 13]);
        corner
            .iter()
            .filter(|colour| colour.iter().all(|&part| part > 225))
            .count()
    });
    expect_that(
        whites,
        whites[0] >= 8 && whites[1..] == [0, 0],
        "the boots alone have the white tick in their corner",
    );
}

// ---- the search ----

#[test]
fn the_cross_of_the_search_empties_it_and_brings_the_whole_shop_back() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridBasicsTab");
    look_away(&mut screen);
    let [left, top, width, _] = place(screen.ui(), &["shop", "GridMainShop"]);
    let part = [left, top, width, 480];
    let before = screen.colours(part);
    let written = |screen: &Screen| {
        let ui = screen.ui();
        let entry = ui.panel(panel(ui, &["shop", "SearchTextEntry"])).unwrap();
        entry.text.clone().unwrap_or_default()
    };
    let state = |screen: &Screen| {
        let shown = |name| is_shown(screen, &["shop", name]);
        (
            written(screen),
            [
                shown("SearchResults"),
                shown("GridBasicItems"),
                shown("ClearSearchButton"),
            ],
        )
    };
    screen.click(&["shop", "SearchTextEntry"], 4);
    type_in(&mut screen, "tread");
    look_away(&mut screen);
    screen.save("search_typed");
    let typed = state(&screen);
    screen.click(&["shop", "ClearSearchButton"], 4);
    look_away(&mut screen);
    screen.save("search_cleared");
    let cleared = state(&screen);
    expect(
        [typed, cleared.clone()],
        Expected::contract(
            "what is found stands in the place of the shop until the cross is clicked",
            [
                ("tread".to_owned(), [true, false, true]),
                (String::new(), [false, true, false]),
            ],
        ),
    );
    let differs = before
        .iter()
        .zip(&screen.colours(part))
        .filter(|(old, new)| old != new)
        .count();
    expect(
        differs,
        Expected::contract("the shop looks as it did before the search", 0),
    );
    type_in(&mut screen, "boo");
    expect(
        state(&screen),
        Expected::contract(
            "the search is left, so that keys do not write in it",
            cleared,
        ),
    );
}

#[test]
fn shop_search_and_combine_tree_expose_multilevel_upgrades_dagon_and_travel_boots_2() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridUpgradesTab");
    look_away(&mut screen);

    let upgrades_grid_items = |screen: &Screen| -> Vec<ItemId> {
        let hud = screen.presenter.client().match_hud().unwrap().hud();
        let grid = panel(&hud.ui, &["shop", "GridUpgradeItems"]);
        hud.ui
            .descendants(grid)
            .unwrap()
            .iter()
            .filter(|row| row.kind == "DOTAShopItem")
            .filter_map(|row| hud.shop_product_at_panel(row.id))
            .map(|p| ItemId((p.id.get() - 1) as u16))
            .collect()
    };
    let grid_before = upgrades_grid_items(&screen);
    expect_that(
        grid_before.contains(&item("item_dagon"))
            && grid_before.contains(&item("item_travel_boots")),
        grid_before.contains(&item("item_dagon"))
            && grid_before.contains(&item("item_travel_boots"))
            && !grid_before.contains(&item("item_dagon_2"))
            && !grid_before.contains(&item("item_travel_boots_2")),
        "the upgrades grid keeps only stock level-1 cells without duplicating multi-level tiers",
    );

    let visible_results = |screen: &Screen| -> Vec<(ItemId, String)> {
        let hud = screen.presenter.client().match_hud().unwrap().hud();
        let results = panel(&hud.ui, &["shop", "SearchResults", "SearchResultsContents"]);
        let mut rows: Vec<(usize, ItemId, String)> = hud
            .ui
            .descendants(results)
            .unwrap()
            .iter()
            .filter(|row| {
                row.parent == Some(results)
                    && row.geometry.visible
                    && row.name.as_deref().is_some_and(|n| n.starts_with("Result"))
            })
            .filter_map(|row| {
                let idx: usize = row.name.as_deref()?.strip_prefix("Result")?.parse().ok()?;
                let prod = hud.shop_product_at_panel(row.id)?;
                let cost = hud
                    .ui
                    .resolve(row.id, "ItemCost")
                    .ok()
                    .and_then(|id| hud.ui.panel(id).ok())
                    .and_then(|p| p.text.clone())
                    .unwrap_or_default();
                Some((idx, ItemId((prod.id.get() - 1) as u16), cost))
            })
            .collect();
        rows.sort_by_key(|(idx, _, _)| *idx);
        rows.into_iter().map(|(_, id, cost)| (id, cost)).collect()
    };

    let combine_row = |screen: &Screen, prefix: &str| -> Vec<ItemId> {
        let hud = screen.presenter.client().match_hud().unwrap().hud();
        let tree = panel(&hud.ui, &["shop", "ItemCombines"]);
        let mut nodes: Vec<(usize, ItemId)> = hud
            .ui
            .descendants(tree)
            .unwrap()
            .iter()
            .filter(|row| {
                row.geometry.visible && row.name.as_deref().is_some_and(|n| n.starts_with(prefix))
            })
            .filter_map(|row| {
                let idx: usize = row.name.as_deref()?.strip_prefix(prefix)?.parse().ok()?;
                let id = hud.shop_item_at_panel(row.id)?;
                Some((idx, ItemId((id.get() - 1) as u16)))
            })
            .collect();
        nodes.sort_by_key(|(idx, _)| *idx);
        nodes.into_iter().map(|(_, id)| id).collect()
    };

    // 1. Search "dagon": all 5 tiers appear in ascending cost order and chain in the combine tree.
    screen.click(&["shop", "SearchTextEntry"], 4);
    type_in(&mut screen, "dagon");
    look_away(&mut screen);
    let dagon_rows = visible_results(&screen);
    let expected_dagons = vec![
        (item("item_dagon"), "3000".to_owned()),
        (item("item_dagon_2"), "4100".to_owned()),
        (item("item_dagon_3"), "5200".to_owned()),
        (item("item_dagon_4"), "6300".to_owned()),
        (item("item_dagon_5"), "7400".to_owned()),
    ];
    let top5: Vec<_> = dagon_rows.into_iter().take(5).collect();
    expect(
        top5,
        Expected::contract(
            "searching 'dagon' lists all 5 Dagon levels in ascending cost order",
            expected_dagons,
        ),
    );
    let dagon1_cell = cell(&screen, "item_dagon", None);
    press(&mut screen, dagon1_cell);
    look_away(&mut screen);
    screen.save("shop_dagon_search");
    expect(
        combine_row(&screen, "CombineInto"),
        Expected::contract("Dagon 1 builds into Dagon 2", vec![item("item_dagon_2")]),
    );
    let into0 = panel(screen.ui(), &["shop", "ItemCombines", "CombineInto0"]);
    press(&mut screen, into0);
    look_away(&mut screen);
    expect(
        (
            combine_row(&screen, "CombineInto"),
            combine_row(&screen, "CombinePart"),
        ),
        Expected::contract(
            "Dagon 2 builds into Dagon 3 from Dagon 1 and its recipe",
            (
                vec![item("item_dagon_3")],
                vec![item("item_dagon"), item("item_recipe_dagon")],
            ),
        ),
    );

    // 2. Search "travel": both Boots of Travel tiers appear, chain in the tree, and buy directly.
    screen.click(&["shop", "ClearSearchButton"], 4);
    screen.click(&["shop", "SearchTextEntry"], 4);
    type_in(&mut screen, "travel");
    look_away(&mut screen);
    let travel_rows = visible_results(&screen);
    let expected_travel = vec![
        (item("item_travel_boots"), "2500".to_owned()),
        (item("item_travel_boots_2"), "4500".to_owned()),
    ];
    expect(
        travel_rows.into_iter().take(2).collect::<Vec<_>>(),
        Expected::contract(
            "searching 'travel' lists Boots of Travel and Boots of Travel 2",
            expected_travel,
        ),
    );
    let bot1_cell = cell(&screen, "item_travel_boots", None);
    press(&mut screen, bot1_cell);
    look_away(&mut screen);
    screen.save("shop_dagon_bot2");
    expect(
        combine_row(&screen, "CombineInto"),
        Expected::contract(
            "Boots of Travel builds into Boots of Travel 2",
            vec![item("item_travel_boots_2")],
        ),
    );
    // Verify Boots of Travel 2 icon in search result has real rendered artwork (non-uniform pixels).
    let bot2_icon = place_of(screen.ui(), cell(&screen, "item_travel_boots_2", None));
    let bot2_px = screen.colours(bot2_icon);
    let bot2_unique: std::collections::BTreeSet<[u8; 3]> = bot2_px.into_iter().collect();
    expect_that(
        bot2_unique.len(),
        bot2_unique.len() > 30,
        "Boots of Travel 2 renders its cooked item icon",
    );

    // 3. Purchase Boots of Travel 2 and Dagon 2 directly from shop search, then upgrade to Dagon 3.
    take(&mut screen, "item_travel_boots_2", None);
    expect(
        has(&screen, HeroId::AXE, item("item_travel_boots_2")),
        Expected::contract(
            "Boots of Travel 2 is purchased directly from the shop",
            true,
        ),
    );
    screen.click(&["shop", "ClearSearchButton"], 4);
    screen.click(&["shop", "SearchTextEntry"], 4);
    type_in(&mut screen, "dagon");
    look_away(&mut screen);
    take(&mut screen, "item_dagon_2", None);
    expect(
        has(&screen, HeroId::AXE, item("item_dagon_2")),
        Expected::contract("Dagon 2 is purchased directly from the shop", true),
    );
    take(&mut screen, "item_dagon_3", None);
    expect(
        (
            has(&screen, HeroId::AXE, item("item_dagon_3")),
            has(&screen, HeroId::AXE, item("item_dagon_2")),
        ),
        Expected::contract(
            "Dagon 2 upgrades directly into Dagon 3 from the shop",
            (true, false),
        ),
    );
}

// ---- the marks of the Attribute Bonus ----

/// The middles of the seven marks, from the left.
const MARKS: [[usize; 2]; 7] = [
    [714, 993],
    [722, 1001],
    [731, 1005],
    [742, 1007],
    [752, 1005],
    [761, 1001],
    [769, 993],
];

/// Which of the marks are golden, and whether the others are dark as in the game.
fn golden(screen: &Screen) -> [bool; 7] {
    MARKS.map(|[x, y]| {
        let [r, g, b] = screen.colours([x, y, 1, 1])[0];
        let is_golden = r > 170 && g > 150 && b < 170;
        expect_that([r, g, b], is_golden || r < 60, "a mark is golden or dark");
        is_golden
    })
}

#[test]
fn the_marks_of_the_attribute_bonus_turn_golden_one_by_one_from_the_left() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    look_away(&mut screen);
    let mut seen = vec![golden(&screen)];
    screen.act(Action::Setup(Cheat::Levels { count: 13 }));
    for level in 1..=7 {
        screen.act(Action::LearnAttributeBonus);
        look_away(&mut screen);
        screen.save(&format!("pips_{level}"));
        seen.push(golden(&screen));
    }
    let wanted = (0..=7).map(|level| core::array::from_fn(|mark| mark < level));
    expect(
        seen,
        Expected::contract(
            "as many are golden as levels are learned",
            wanted.collect::<Vec<_>>(),
        ),
    );
}

#[test]
fn a_hero_that_the_demo_raises_to_its_last_level_has_all_seven_marks() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    press_control(&mut screen, "MaxLevelUpSelectedHeroes");
    look_away(&mut screen);
    screen.save("pips_level_30");
    let level = hero(&screen, HeroId::JUGGERNAUT).level;
    expect(
        (level, golden(&screen)),
        Expected::contract("level 30 with every mark golden", (30, [true; 7])),
    );
}

// ---- the bar at the top ----

/// The last six pixels of an empty place of a hero, at 1080 lines, and how light the world is right
/// under it, in hundredths of what it is a little lower.
fn foot_of_the_bar(screen: &Screen, scale: usize) -> (Vec<i32>, i32) {
    let foot = screen.colours([740 * scale, 34 * scale, 1, 6 * scale]);
    let row = |y: usize| -> i32 {
        let sides = [560, 1070].map(|x| screen.colours([x * scale, y, 280 * scale, 1]));
        sides.concat().into_iter().map(light).sum()
    };
    (
        foot.iter().map(|colour| i32::from(colour[0])).collect(),
        100 * row(43 * scale) / row(45 * scale),
    )
}

/// The game darkens a place down to its end, and nothing lies on the world under it: 99 hundredths at
/// both sizes. A shade that hung out there took a third of the light.
#[test]
fn nothing_hangs_out_under_the_heroes_of_the_top_bar() {
    let _gpu = super::gpu_permit();
    let cases = [
        (1, vec![28, 26, 24, 19, 13, 9]),
        (2, vec![28, 27, 26, 25, 24, 23, 20, 17, 14, 12, 10, 9]),
    ];
    for (scale, wanted) in cases {
        let size = [1920, 1080].map(|side| side * scale as u32);
        let mut screen = Screen::with_menu(demo_pack_dir(), size);
        screen.play_demo(HeroId::AXE);
        wait(&mut screen, 20);
        screen.save(&format!("topbar_{}p", size[1]));
        let (foot, under) = foot_of_the_bar(&screen, scale);
        expect_that(
            (size, &foot),
            foot.iter()
                .zip(&wanted)
                .all(|(row, game)| (row - game).abs() <= 4),
            "a place ends as dark as in the game",
        );
        expect_that(
            (size, under),
            under >= 95,
            "the world begins right under it",
        );
    }
}

// ---- charges that come back ----

fn shrapnel(screen: &Screen) -> AbilityView {
    hero(screen, HeroId::SNIPER).abilities[0]
}

/// From where to where the ring around a number is green, in degrees from its top clockwise. None if
/// nothing of it is.
fn ring(screen: &Screen, path: &[&str]) -> Option<[i32; 2]> {
    let [x, y, width, height] = place(screen.ui(), path);
    let picture = screen.colours([x, y, width, height]);
    let is_green =
        |[r, g, b]: [u8; 3]| i32::from(g) > i32::from(r) + 40 && i32::from(g) > i32::from(b) + 70;
    let green = (0..picture.len()).filter(|&at| is_green(picture[at]));
    let turns: Vec<_> = green
        .map(|at| {
            let across = (at % width) as f32 + 0.5 - width as f32 / 2.0;
            let up = height as f32 / 2.0 - (at / width) as f32 - 0.5;
            across.atan2(up).to_degrees().rem_euclid(360.0) as i32
        })
        .collect();
    Some([*turns.iter().min()?, *turns.iter().max()?])
}

/// Shrapnel comes back in 35 seconds. In the game the ring is whole while no charge is away, opens with
/// the cast, and then closes from the top clockwise.
#[test]
fn the_ring_of_an_ability_closes_clockwise_as_its_charge_comes_back() {
    const RING: [&str; 3] = ["abilities", "Ability0", "AbilityChargesBorder"];
    const PERIOD: i32 = 35 * 30;
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::SNIPER);
    press_control(&mut screen, "MaxLevelUpSelectedHeroes");
    look_away(&mut screen);
    screen.save("ring_full");
    let full = (shrapnel(&screen).charges(), ring(&screen, &RING));
    expect_that(
        full,
        matches!(full, (3, Some([from, to])) if from < 12 && to > 348),
        "with all three charges the ring is whole",
    );
    let at = hero(&screen, HeroId::SNIPER).pos;
    let ahead = Vec2 {
        x: at.x + Fixed::from_int(300),
        y: at.y,
    };
    screen.act(Action::Cast(AbilitySlot::of::<0>(), Target::Pos(ahead)));
    let mut seen = Vec::new();
    for step in 1..=5 {
        wait(&mut screen, 200);
        screen.save(&format!("ring_{step}"));
        let ability = shrapnel(&screen);
        let gone = PERIOD - ability.charge_restore_left().count() as i32;
        seen.push((ability.charges(), 360 * gone / PERIOD, ring(&screen, &RING)));
    }
    expect_that(
        &seen,
        seen.iter().all(|&(charges, wanted, ring)| {
            charges == 2 && ring.is_some_and(|[from, to]| from < 14 && (to - wanted).abs() < 14)
        }),
        "it is green from the top as far as the time has gone",
    );
    expect_that(
        &seen,
        seen.is_sorted_by(|before, after| before.2.unwrap()[1] < after.2.unwrap()[1]),
        "and further with every look",
    );
}

/// The game puts a round badge with a ring around the charges that an item gets back by itself, and
/// writes others as a bare number. While a charge is restoring, the ring fills clockwise from the
/// top until all charges are back.
#[test]
fn an_item_that_gets_charges_back_has_a_ring_around_their_number() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let keys = ["item_hand_of_midas", "item_urn_of_shadows", "item_bottle"];
    for key in keys {
        screen.act(Action::Setup(Cheat::Item { item: item(key) }));
    }
    look_away(&mut screen);
    screen.save("item_rings_open");
    let border = |slot: usize| [format!("inventory_slot_{slot}"), "ItemChargesBorder".into()];
    let is_ringed = |screen: &Screen, slot| {
        let path = border(slot);
        is_shown(screen, &[&path[0], &path[1]])
    };
    let midas = border(0);
    let midas = [midas[0].as_str(), midas[1].as_str()];
    let charges =
        |screen: &Screen| hero(screen, HeroId::AXE).items[0].and_then(|item| item.charges);
    expect(
        (
            [0, 1, 2].map(|slot| is_ringed(&screen, slot)),
            charges(&screen),
        ),
        Expected::contract(
            "Hand of Midas alone has a badge, starting at one charge of two",
            ([true, false, false], Some(1)),
        ),
    );
    let partial = ring(&screen, &midas);
    expect_that(
        partial,
        matches!(partial, Some([from, to]) if from < 12 && to < 90),
        "with one charge of two the ring begins filling clockwise from the top",
    );
    screen.act(Action::Setup(Cheat::Refresh));
    look_away(&mut screen);
    screen.save("item_rings_full");
    let full = (charges(&screen), ring(&screen, &midas));
    expect_that(
        full,
        matches!(full, (Some(2), Some([from, to])) if from < 12 && to > 348),
        "with both charges the ring is whole",
    );
}

/// Build 7029 scales ability cooldowns (including charge restore times and unlearned levels),
/// ability mana costs, and held inventory/TP/neutral-artifact cooldowns and mana costs with the
/// hero's cast rates, applying flat talent reductions before multiplicative CDR and formatting
/// values with half-up tenths (stripping `.0`), while shop item tooltips remain unscaled.
#[test]
fn cooldown_reduction_scales_ability_charge_and_held_item_tooltips_with_tenths_while_shop_stays_unscaled()
 {
    let _gpu = super::gpu_permit();
    let label_text = |screen: &Screen, path: &[&str]| -> String {
        let ui = screen.ui();
        ui.panel(panel(ui, path))
            .unwrap()
            .text
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let ability_cd =
        |screen: &Screen| label_text(screen, &["DOTATooltipAbilityWindow", "AbilityCooldown"]);
    let ability_mana =
        |screen: &Screen| label_text(screen, &["DOTATooltipAbilityWindow", "AbilityManaCost"]);
    let current_ability_costs = |screen: &Screen| -> (Option<String>, Option<String>) {
        let ui = screen.ui();
        let costs = panel(ui, &["DOTATooltipAbilityWindow", "CurrentAbilityCosts"]);
        if !ui.panel(costs).unwrap().geometry.visible {
            return (None, None);
        }
        let vis = |name: &str| {
            let id = ui.resolve(costs, name).unwrap();
            let p = ui.panel(id).unwrap();
            p.geometry
                .visible
                .then(|| p.text.as_deref().unwrap_or("").trim().to_owned())
        };
        (vis("CurrentAbilityManaCost"), vis("CurrentAbilityCooldown"))
    };
    let item_header_cd = |screen: &Screen| -> Option<String> {
        let ui = screen.ui();
        let win = panel(ui, &["DOTATooltipAbilityWindow"]);
        if !ui
            .panel(win)
            .unwrap()
            .classes
            .iter()
            .any(|c| c == "HasCooldown")
        {
            return None;
        }
        let costs = ui.resolve(win, "CurrentItemCosts").unwrap();
        ui.descendants(costs).unwrap().iter().find_map(|p| {
            (p.geometry.visible && p.classes.iter().any(|c| c == "Cooldown"))
                .then(|| p.text.as_deref().unwrap_or("").trim().to_owned())
        })
    };
    let ability_texts = |screen: &Screen| {
        texts(
            screen.ui(),
            &["Tooltips", "@first:DOTATooltipAbility", "Contents"],
        )
    };
    let neutral_texts = |screen: &Screen| {
        texts(
            screen.ui(),
            &["Tooltips", "@first:DOTATooltipNeutralItem", "Contents"],
        )
    };
    let hover_id = |screen: &mut Screen, id: gemdota2_ui::PanelId| {
        let [x, y, w, h] = place_of(screen.ui(), id);
        screen.hand(Gesture::Move, [(x + w / 2) as u32, (y + h / 2) as u32]);
        wait(screen, 30);
    };

    // Part A: Axe — baseline vs Octarine Core (20%) vs stacked 49% CDR + 30% mana cost reduction.
    let mut screen = demo_of(HeroId::AXE);
    screen.act(Action::Learn(AbilitySlot::of::<0>()));
    for key in ["item_blink", "item_force_staff", "item_refresher"] {
        screen.act(Action::Setup(Cheat::Item { item: item(key) }));
    }
    screen.act(Action::Setup(Cheat::EquipNeutral {
        tier: Some(dotaoss_proto::CheatNeutralTier::of::<2>()),
        artifact: Some(item("item_psychic_headband")),
        enchantment: None,
        curio_boost: false,
    }));
    look_away(&mut screen);

    // Stage 1: Baseline (no CDR).
    let base_rates = hero(&screen, HeroId::AXE).cast_rates();
    hover(&mut screen, &["abilities", "Ability0", "AbilityButton"]);
    let base_q = (
        ability_cd(&screen),
        ability_mana(&screen),
        current_ability_costs(&screen),
    );
    screen.save("cdr_axe_q_base");
    hover(&mut screen, &["abilities", "Ability1", "AbilityButton"]);
    let base_w_lv0 = (ability_cd(&screen), current_ability_costs(&screen));
    hover(&mut screen, &["inventory_slot_0", "AbilityButton"]);
    let base_blink = ability_texts(&screen);
    hover(&mut screen, &["inventory_slot_1", "AbilityButton"]);
    let base_force = ability_texts(&screen);
    screen.save("cdr_item_force_base");
    hover(&mut screen, &["inventory_tpscroll_slot", "AbilityButton"]);
    let base_tp = ability_texts(&screen);
    hover(&mut screen, &["inventory_neutral_slot", "AbilityButton"]);
    let base_headband = neutral_texts(&screen);

    // Stage 2: Octarine Core (20% CDR -> 8000 bp).
    screen.act(Action::Setup(Cheat::Item {
        item: item("item_octarine_core"),
    }));
    look_away(&mut screen);
    let oct_rates = hero(&screen, HeroId::AXE).cast_rates();
    hover(&mut screen, &["abilities", "Ability0", "AbilityButton"]);
    let oct_q = (
        ability_cd(&screen),
        ability_mana(&screen),
        current_ability_costs(&screen),
    );
    screen.save("cdr_axe_q_octarine");
    hover(&mut screen, &["abilities", "Ability1", "AbilityButton"]);
    let oct_w_lv0 = (ability_cd(&screen), current_ability_costs(&screen));
    screen.save("cdr_axe_w_lv0_octarine");
    hover(&mut screen, &["abilities", "Ability2", "AbilityButton"]);
    let oct_e = ability_cd(&screen);
    hover(&mut screen, &["abilities", "Ability3", "AbilityButton"]);
    let oct_r = ability_cd(&screen);
    hover(&mut screen, &["inventory_slot_0", "AbilityButton"]);
    let oct_blink = ability_texts(&screen);
    hover(&mut screen, &["inventory_slot_1", "AbilityButton"]);
    let oct_force = ability_texts(&screen);
    screen.save("cdr_item_force_octarine");
    hover(&mut screen, &["inventory_slot_2", "AbilityButton"]);
    let oct_refresher = ability_texts(&screen);
    hover(&mut screen, &["inventory_tpscroll_slot", "AbilityButton"]);
    let oct_tp = ability_texts(&screen);

    // Shop Blink Dagger stays UNSCALED ("15", not "12") while Axe holds Octarine Core.
    open_shop(&mut screen, "GridBasicsTab");
    let shop_blink_cell = cell(&screen, "item_blink", None);
    hover_id(&mut screen, shop_blink_cell);
    let shop_blink_oct = ability_texts(&screen);
    screen.save("cdr_shop_blink_unscaled");
    screen.click(&["quickbuy", "ShopButton"], 20);
    look_away(&mut screen);

    // Stage 3: Stacked 49% CDR (Octarine 0.8 * Feverish 0.85 * 0.75 = 5100 bp) and 30% mana cost
    // reduction (7000 bp), matching Octarine + Arcane Rune + Feverish in build 7029.
    screen.act(Action::Setup(Cheat::EquipNeutral {
        tier: Some(dotaoss_proto::CheatNeutralTier::of::<4>()),
        artifact: Some(item("item_psychic_headband")),
        enchantment: Some(dotaoss_proto::NeutralEnchantmentView {
            item: item("item_enhancement_feverish"),
            level: dotaoss_core::neutral_enchantment_level(4, item("item_enhancement_feverish"))
                .expect("feverish level"),
        }),
        curio_boost: false,
    }));
    look_away(&mut screen);
    let oct_feverish_rates = hero(&screen, HeroId::AXE).cast_rates();
    screen.act(Action::Setup(Cheat::ApplyModifier {
        target: Target::None,
        spec: dotaoss_proto::BoundedModifierSpec::new(ModifierSpec {
            cooldown_rate: 7_500,
            mana_cost_rate: 7_000,
            ..ModifierSpec::NOMINAL
        })
        .expect("bounded modifier"),
        ticks: dotaoss_proto::ModifierTicks::of::<3600>(),
    }));
    look_away(&mut screen);
    let stacked_rates = hero(&screen, HeroId::AXE).cast_rates();
    hover(&mut screen, &["abilities", "Ability0", "AbilityButton"]);
    let stacked_q = (
        ability_cd(&screen),
        ability_mana(&screen),
        current_ability_costs(&screen),
    );
    screen.save("cdr_axe_q_49");
    hover(&mut screen, &["abilities", "Ability1", "AbilityButton"]);
    let stacked_w = ability_cd(&screen);
    hover(&mut screen, &["abilities", "Ability2", "AbilityButton"]);
    let stacked_e = ability_cd(&screen);
    hover(&mut screen, &["abilities", "Ability3", "AbilityButton"]);
    let stacked_r = (ability_cd(&screen), ability_mana(&screen));
    screen.save("cdr_axe_r_49");
    hover(&mut screen, &["inventory_slot_0", "AbilityButton"]);
    let stacked_blink = ability_texts(&screen);
    hover(&mut screen, &["inventory_slot_1", "AbilityButton"]);
    let stacked_force = ability_texts(&screen);
    screen.save("cdr_item_force_49");
    hover(&mut screen, &["inventory_slot_2", "AbilityButton"]);
    let stacked_refresher = ability_texts(&screen);
    hover(&mut screen, &["inventory_tpscroll_slot", "AbilityButton"]);
    let stacked_tp = ability_texts(&screen);
    hover(&mut screen, &["inventory_neutral_slot", "AbilityButton"]);
    let stacked_headband = neutral_texts(&screen);
    screen.save("cdr_item_neutral_headband_49");

    // Part B: Sniper Shrapnel charge restore scales in #AbilityCooldown while top-right header
    // displays mana only (no cast cooldown) and description text keeps base 35s restore time.
    let mut sniper = demo_of(HeroId::SNIPER);
    sniper.act(Action::Learn(AbilitySlot::of::<0>()));
    look_away(&mut sniper);
    hover(&mut sniper, &["abilities", "Ability0", "AbilityButton"]);
    let shrapnel_base_cd = ability_cd(&sniper);
    let shrapnel_base_top = current_ability_costs(&sniper);
    let shrapnel_base_has_35 = ability_texts(&sniper).iter().any(|t| t.contains("35"));
    sniper.save("cdr_sniper_shrapnel_base");
    sniper.act(Action::Setup(Cheat::Item {
        item: item("item_octarine_core"),
    }));
    look_away(&mut sniper);
    hover(&mut sniper, &["abilities", "Ability0", "AbilityButton"]);
    let shrapnel_oct_cd = ability_cd(&sniper);
    let shrapnel_oct_top = current_ability_costs(&sniper);
    let shrapnel_oct_keeps_base_35 = ability_texts(&sniper)
        .iter()
        .any(|t| t.contains("restore every 35"));
    sniper.save("cdr_sniper_shrapnel_octarine");
    sniper.act(Action::Setup(Cheat::ApplyModifier {
        target: Target::None,
        spec: dotaoss_proto::BoundedModifierSpec::new(ModifierSpec {
            cooldown_rate: 7_500,
            ..ModifierSpec::NOMINAL
        })
        .expect("bounded modifier"),
        ticks: dotaoss_proto::ModifierTicks::of::<3600>(),
    }));
    look_away(&mut sniper);
    hover(&mut sniper, &["abilities", "Ability0", "AbilityButton"]);
    let shrapnel_40_cd = ability_cd(&sniper);
    sniper.save("cdr_sniper_shrapnel_40");

    // Part C: Lina Dragon Slave flat -3s talent applies FIRST, then Octarine 20% CDR SECOND:
    // (11/10/9/8 - 3) * 0.8 = 6.4 / 5.6 / 4.8 / 4; learned Lv4 also prints top-right `120  4`.
    let mut lina = demo_of(HeroId::LINA);
    look_away(&mut lina);
    hover(&mut lina, &["abilities", "Ability0", "AbilityButton"]);
    let lina_base = ability_cd(&lina);
    lina.act(Action::Setup(Cheat::Levels { count: 9 }));
    wait(&mut lina, 10);
    for _ in 0..4 {
        lina.act(Action::Learn(AbilitySlot::of::<0>()));
    }
    lina.act(Action::LearnTalent(TalentSlot::of::<0>()));
    look_away(&mut lina);
    hover(&mut lina, &["abilities", "Ability0", "AbilityButton"]);
    let lina_talent = ability_cd(&lina);
    lina.act(Action::Setup(Cheat::Item {
        item: item("item_octarine_core"),
    }));
    look_away(&mut lina);
    hover(&mut lina, &["abilities", "Ability0", "AbilityButton"]);
    let lina_talent_oct = ability_cd(&lina);
    let lina_talent_oct_top = current_ability_costs(&lina);
    lina.save("cdr_lina_talent_octarine");

    // Part D: Charge-restoring items (Holy Locket) and toggle_cooldown-only items (Armlet,
    // Sabatons of Mordiggian) show NO header cooldown with or without CDR (while Holy Locket keeps
    // its 600 range header and unscaled body `COOLDOWN: 13`), whereas Divine Rapier keeps its
    // scaled 6 -> 4.8 header cooldown.
    let mut item_headers = demo_of(HeroId::AXE);
    for key in [
        "item_holy_locket",
        "item_armlet",
        "item_berserkers_sabatons",
        "item_rapier",
    ] {
        item_headers.act(Action::Setup(Cheat::Item { item: item(key) }));
    }
    look_away(&mut item_headers);
    hover(&mut item_headers, &["inventory_slot_0", "AbilityButton"]);
    let locket_base_cd = item_header_cd(&item_headers);
    let locket_base_texts = ability_texts(&item_headers);
    item_headers.save("cdr_item_holy_locket_base");
    hover(&mut item_headers, &["inventory_slot_1", "AbilityButton"]);
    let armlet_base_cd = item_header_cd(&item_headers);
    hover(&mut item_headers, &["inventory_slot_2", "AbilityButton"]);
    let sabatons_base_cd = item_header_cd(&item_headers);
    hover(&mut item_headers, &["inventory_slot_3", "AbilityButton"]);
    let rapier_base_cd = item_header_cd(&item_headers);

    item_headers.act(Action::Setup(Cheat::Item {
        item: item("item_octarine_core"),
    }));
    look_away(&mut item_headers);
    hover(&mut item_headers, &["inventory_slot_0", "AbilityButton"]);
    let locket_oct_cd = item_header_cd(&item_headers);
    let locket_oct_texts = ability_texts(&item_headers);
    item_headers.save("cdr_item_holy_locket_octarine");
    hover(&mut item_headers, &["inventory_slot_1", "AbilityButton"]);
    let armlet_oct_cd = item_header_cd(&item_headers);
    item_headers.save("cdr_item_armlet_octarine");
    hover(&mut item_headers, &["inventory_slot_2", "AbilityButton"]);
    let sabatons_oct_cd = item_header_cd(&item_headers);
    item_headers.save("cdr_item_sabatons_octarine");
    hover(&mut item_headers, &["inventory_slot_3", "AbilityButton"]);
    let rapier_oct_cd = item_header_cd(&item_headers);

    let has_token = |lines: &[String], needle: &str| lines.iter().any(|s| s == needle);
    let has_locket_body_cd = |lines: &[String]| {
        lines
            .iter()
            .any(|s| s.contains("COOLDOWN:") && s.contains("13"))
            && !lines.iter().any(|s| s.contains("10.4"))
    };
    expect(
        (
            (base_rates, oct_rates, oct_feverish_rates, stacked_rates),
            (base_q, base_w_lv0),
            (oct_q, oct_w_lv0, oct_e, oct_r),
            (stacked_q, stacked_w, stacked_e, stacked_r),
            (
                has_token(&base_blink, "15"),
                has_token(&base_force, "19") && has_token(&base_force, "150"),
                has_token(&base_tp, "80"),
                has_token(&base_headband, "14"),
            ),
            (
                has_token(&oct_blink, "12"),
                has_token(&oct_force, "15.2"),
                has_token(&oct_refresher, "144"),
                has_token(&oct_tp, "64"),
                has_token(&shop_blink_oct, "15") && !has_token(&shop_blink_oct, "12"),
            ),
            (
                has_token(&stacked_blink, "7.7"),
                has_token(&stacked_force, "9.7") && has_token(&stacked_force, "105"),
                has_token(&stacked_refresher, "91.8") && has_token(&stacked_refresher, "227"),
                has_token(&stacked_tp, "40.8") && has_token(&stacked_tp, "52"),
                has_token(&stacked_headband, "7.1"),
            ),
            (
                shrapnel_base_cd,
                shrapnel_base_top,
                shrapnel_base_has_35,
                shrapnel_oct_cd,
                shrapnel_oct_top,
                shrapnel_oct_keeps_base_35,
                shrapnel_40_cd,
            ),
            (lina_base, lina_talent, lina_talent_oct, lina_talent_oct_top),
            (
                (
                    locket_base_cd,
                    has_token(&locket_base_texts, "600"),
                    has_locket_body_cd(&locket_base_texts),
                ),
                (
                    locket_oct_cd,
                    has_token(&locket_oct_texts, "600"),
                    has_locket_body_cd(&locket_oct_texts),
                ),
                (armlet_base_cd, armlet_oct_cd),
                (sabatons_base_cd, sabatons_oct_cd),
                (rapier_base_cd, rapier_oct_cd),
            ),
        ),
        Expected::contract(
            "build 7029 CDR and mana reduction scaling across abilities, top-right current costs, charge restore, flat talents, held items, neutral items, and unscaled shop tooltips",
            (
                (
                    None,
                    Some((8_000, 10_000)),
                    Some((6_800, 10_000)),
                    Some((5_100, 7_000)),
                ),
                (
                    (
                        "18 / 16 / 14 / 12".to_owned(),
                        "90 / 100 / 110 / 120".to_owned(),
                        (Some("90".to_owned()), Some("18".to_owned())),
                    ),
                    ("20 / 15 / 10 / 5".to_owned(), (None, None)),
                ),
                (
                    (
                        "14.4 / 12.8 / 11.2 / 9.6".to_owned(),
                        "90 / 100 / 110 / 120".to_owned(),
                        (Some("90".to_owned()), Some("14.4".to_owned())),
                    ),
                    ("16 / 12 / 8 / 4".to_owned(), (None, None)),
                    "0.2".to_owned(),
                    "64 / 60 / 56".to_owned(),
                ),
                (
                    (
                        "9.2 / 8.2 / 7.1 / 6.1".to_owned(),
                        "63 / 70 / 77 / 84".to_owned(),
                        (Some("63".to_owned()), Some("9.2".to_owned())),
                    ),
                    "10.2 / 7.7 / 5.1 / 2.6".to_owned(),
                    "0.2".to_owned(),
                    ("40.8 / 38.3 / 35.7".to_owned(), "70 / 87 / 105".to_owned()),
                ),
                (true, true, true, true),
                (true, true, true, true, true),
                (true, true, true, true, true),
                (
                    "35".to_owned(),
                    (Some("75".to_owned()), None),
                    true,
                    "28".to_owned(),
                    (Some("75".to_owned()), None),
                    true,
                    "21".to_owned(),
                ),
                (
                    "11 / 10 / 9 / 8".to_owned(),
                    "8 / 7 / 6 / 5".to_owned(),
                    "6.4 / 5.6 / 4.8 / 4".to_owned(),
                    (Some("120".to_owned()), Some("4".to_owned())),
                ),
                (
                    (None, true, true),
                    (None, true, true),
                    (None, None),
                    (None, None),
                    (Some("6".to_owned()), Some("4.8".to_owned())),
                ),
            ),
        ),
    );
}

/// Abilities whose mana or cooldown drops to `0` at max level (Wraith King Reincarnation Lv3,
/// Enchantress Impetus Lv4) preserve the trailing `0` in the bottom cost row while hiding the
/// zero value in `#CurrentAbilityCosts`, and talent-granted charge abilities without a separate
/// restore key (Dark Seer Ion Shell) hide top-right cooldown once the charge talent is learned.
#[test]
fn zero_at_max_level_and_talent_charge_ability_tooltips_match_live_7029() {
    let _gpu = super::gpu_permit();
    let label_text = |screen: &Screen, path: &[&str]| -> String {
        let ui = screen.ui();
        ui.panel(panel(ui, path))
            .unwrap()
            .text
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let ability_cd =
        |screen: &Screen| label_text(screen, &["DOTATooltipAbilityWindow", "AbilityCooldown"]);
    let ability_mana =
        |screen: &Screen| label_text(screen, &["DOTATooltipAbilityWindow", "AbilityManaCost"]);
    let current_ability_costs = |screen: &Screen| -> (Option<String>, Option<String>) {
        let ui = screen.ui();
        let costs = panel(ui, &["DOTATooltipAbilityWindow", "CurrentAbilityCosts"]);
        if !ui.panel(costs).unwrap().geometry.visible {
            return (None, None);
        }
        let vis = |name: &str| {
            let id = ui.resolve(costs, name).unwrap();
            let p = ui.panel(id).unwrap();
            p.geometry
                .visible
                .then(|| p.text.as_deref().unwrap_or("").trim().to_owned())
        };
        (vis("CurrentAbilityManaCost"), vis("CurrentAbilityCooldown"))
    };
    let slot_of = |screen: &Screen, hero_id: HeroId, key: &str| -> AbilitySlot {
        let idx = hero(screen, hero_id)
            .abilities
            .iter()
            .position(|a| dotaoss_core::ability_def(a.id).is_some_and(|d| d.key == key))
            .expect(key);
        AbilitySlot::new(idx as u8).expect("valid slot")
    };

    // 1. Wraith King Reincarnation: mana 220 / 110 / 0, cooldown 180 / 150 / 120.
    // Lv2 shows top-right (110, 150); Lv3 hides zero mana (None, 120) and (None, 96) with Octarine,
    // while keeping trailing `0` in the bottom row (`220 / 110 / 0`).
    let mut wk = demo_of(HeroId::WRAITH_KING);
    wk.act(Action::Setup(Cheat::Levels { count: 17 }));
    wait(&mut wk, 10);
    let reinc_slot = slot_of(&wk, HeroId::WRAITH_KING, "skeleton_king_reincarnation");
    wk.act(Action::Learn(reinc_slot));
    wk.act(Action::Learn(reinc_slot));
    look_away(&mut wk);
    hover(&mut wk, &["abilities", "Ability3", "AbilityButton"]);
    let wk_lv2 = (
        ability_mana(&wk),
        ability_cd(&wk),
        current_ability_costs(&wk),
    );
    wk.act(Action::Learn(reinc_slot));
    look_away(&mut wk);
    hover(&mut wk, &["abilities", "Ability3", "AbilityButton"]);
    let wk_lv3 = (
        ability_mana(&wk),
        ability_cd(&wk),
        current_ability_costs(&wk),
    );
    wk.save("cdr_wk_reincarnation_lv3");
    wk.act(Action::Setup(Cheat::Item {
        item: item("item_octarine_core"),
    }));
    look_away(&mut wk);
    hover(&mut wk, &["abilities", "Ability3", "AbilityButton"]);
    let wk_lv3_oct = (
        ability_mana(&wk),
        ability_cd(&wk),
        current_ability_costs(&wk),
    );
    wk.save("cdr_wk_reincarnation_lv3_octarine");

    // 2. Enchantress Impetus: cooldown 6 / 4 / 2 / 0, mana 40 / 45 / 50 / 55.
    // Lv3 shows top-right (50, 2); Lv4 hides zero cooldown (55, None) both base and with Octarine,
    // while keeping trailing `0` in the bottom row (`6 / 4 / 2 / 0` -> `4.8 / 3.2 / 1.6 / 0`).
    let mut ench = demo_of(HeroId::ENCHANTRESS);
    ench.act(Action::Setup(Cheat::Levels { count: 17 }));
    wait(&mut ench, 10);
    let imp_slot = slot_of(&ench, HeroId::ENCHANTRESS, "enchantress_impetus");
    for _ in 0..3 {
        ench.act(Action::Learn(imp_slot));
    }
    look_away(&mut ench);
    hover(&mut ench, &["abilities", "Ability0", "AbilityButton"]);
    let ench_lv3 = (
        ability_mana(&ench),
        ability_cd(&ench),
        current_ability_costs(&ench),
    );
    ench.act(Action::Learn(imp_slot));
    look_away(&mut ench);
    hover(&mut ench, &["abilities", "Ability0", "AbilityButton"]);
    let ench_lv4 = (
        ability_mana(&ench),
        ability_cd(&ench),
        current_ability_costs(&ench),
    );
    ench.save("cdr_enchantress_impetus_lv4");
    ench.act(Action::Setup(Cheat::Item {
        item: item("item_octarine_core"),
    }));
    look_away(&mut ench);
    hover(&mut ench, &["abilities", "Ability0", "AbilityButton"]);
    let ench_lv4_oct = (
        ability_mana(&ench),
        ability_cd(&ench),
        current_ability_costs(&ench),
    );
    ench.save("cdr_enchantress_impetus_lv4_octarine");

    // 3. Dark Seer Ion Shell: Lv4 without charges talent shows top-right (130, 9); learning
    // `+2 Ion Shell Charges` hides top-right cooldown (130, None) while keeping bottom restore
    // cooldown scaled with Octarine (`9` -> `7.2`).
    let mut ds = demo_of(HeroId::DARK_SEER);
    ds.act(Action::Setup(Cheat::Levels { count: 24 }));
    wait(&mut ds, 10);
    let ion_slot = slot_of(&ds, HeroId::DARK_SEER, "dark_seer_ion_shell");
    for _ in 0..4 {
        ds.act(Action::Learn(ion_slot));
    }
    look_away(&mut ds);
    hover(&mut ds, &["abilities", "Ability1", "AbilityButton"]);
    let ds_base = (ability_cd(&ds), current_ability_costs(&ds));
    let ds_charge_talent = dotaoss_core::hero_data(HeroId::DARK_SEER)
        .unwrap()
        .talents
        .iter()
        .position(|&k| k == "special_bonus_unique_dark_seer_14")
        .unwrap() as u8;
    ds.act(Action::LearnTalent(
        TalentSlot::new(ds_charge_talent).expect("valid slot"),
    ));
    look_away(&mut ds);
    hover(&mut ds, &["abilities", "Ability1", "AbilityButton"]);
    let ds_charged = (ability_cd(&ds), current_ability_costs(&ds));
    ds.act(Action::Setup(Cheat::Item {
        item: item("item_octarine_core"),
    }));
    look_away(&mut ds);
    hover(&mut ds, &["abilities", "Ability1", "AbilityButton"]);
    let ds_charged_oct = (ability_cd(&ds), current_ability_costs(&ds));
    ds.save("cdr_dark_seer_ion_shell_charges_octarine");

    expect(
        (
            (wk_lv2, wk_lv3, wk_lv3_oct),
            (ench_lv3, ench_lv4, ench_lv4_oct),
            (ds_base, ds_charged, ds_charged_oct),
        ),
        Expected::contract(
            "build 7029 zero-at-max-level bottom-row zeros and hidden top-right zero or talent-charged costs",
            (
                (
                    (
                        "220 / 110 / 0".to_owned(),
                        "180 / 150 / 120".to_owned(),
                        (Some("110".to_owned()), Some("150".to_owned())),
                    ),
                    (
                        "220 / 110 / 0".to_owned(),
                        "180 / 150 / 120".to_owned(),
                        (None, Some("120".to_owned())),
                    ),
                    (
                        "220 / 110 / 0".to_owned(),
                        "144 / 120 / 96".to_owned(),
                        (None, Some("96".to_owned())),
                    ),
                ),
                (
                    (
                        "40 / 45 / 50 / 55".to_owned(),
                        "6 / 4 / 2 / 0".to_owned(),
                        (Some("50".to_owned()), Some("2".to_owned())),
                    ),
                    (
                        "40 / 45 / 50 / 55".to_owned(),
                        "6 / 4 / 2 / 0".to_owned(),
                        (Some("55".to_owned()), None),
                    ),
                    (
                        "40 / 45 / 50 / 55".to_owned(),
                        "4.8 / 3.2 / 1.6 / 0".to_owned(),
                        (Some("55".to_owned()), None),
                    ),
                ),
                (
                    (
                        "9".to_owned(),
                        (Some("130".to_owned()), Some("9".to_owned())),
                    ),
                    ("9".to_owned(), (Some("130".to_owned()), None)),
                    ("7.2".to_owned(), (Some("130".to_owned()), None)),
                ),
            ),
        ),
    );
}

/// Holy Locket, Hand of Midas, and Consecrated Wraps all display the stock circular charge-restore
/// border (`ItemChargesBorder`), while non-recharging charge items (Urn, Magic Wand, Bottle) hide
/// the border and print plain digits.
#[test]
fn holy_locket_hand_of_midas_and_consecrated_wraps_show_stock_charge_restore_rings() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    for key in [
        "item_holy_locket",
        "item_hand_of_midas",
        "item_consecrated_wraps",
        "item_urn_of_shadows",
        "item_magic_wand",
        "item_bottle",
    ] {
        screen.act(Action::Setup(Cheat::Item { item: item(key) }));
    }
    look_away(&mut screen);
    screen.save("item_rings_all_three_initial");
    let border = |slot: usize| [format!("inventory_slot_{slot}"), "ItemChargesBorder".into()];
    let is_ringed = |screen: &Screen, slot| {
        let path = border(slot);
        is_shown(screen, &[&path[0], &path[1]])
    };
    let ring_of = |screen: &Screen, slot| {
        let path = border(slot);
        let [x, y, width, height] = place(screen.ui(), &[&path[0], &path[1]]);
        let picture = screen.colours([x, y, width, height]);
        let is_green = |[r, g, b]: [u8; 3]| {
            i32::from(g) > i32::from(r) + 40 && i32::from(g) > i32::from(b) + 70
        };
        let turns: Vec<_> = (0..picture.len())
            .filter(|&at| is_green(picture[at]))
            .filter_map(|at| {
                let across = (at % width) as f32 + 0.5 - width as f32 / 2.0;
                let up = height as f32 / 2.0 - (at / width) as f32 - 0.5;
                let dist = across.hypot(up);
                // Restrict to the circular border annulus so underlying item art outside the circle
                // (such as Holy Locket's bright green corner gem) does not masquerade as a border arc.
                (6.0..=9.2)
                    .contains(&dist)
                    .then(|| across.atan2(up).to_degrees().rem_euclid(360.0) as i32)
            })
            .collect();
        (!turns.is_empty()).then(|| [*turns.iter().min().unwrap(), *turns.iter().max().unwrap()])
    };
    let sweep_of = |screen: &Screen, slot| -> Option<i32> {
        let path = border(slot);
        let id = panel(screen.ui(), &[&path[0], &path[1]]);
        screen
            .ui()
            .draw_list()
            .quads()
            .iter()
            .filter(|q| q.panel == id)
            .find_map(|q| q.radial_clip.map(|c| c.sweep_turn))
    };
    let charges_of = |screen: &Screen| {
        let axe = hero(screen, HeroId::AXE);
        [0, 1, 2].map(|slot| axe.items[slot].and_then(|item| item.charges))
    };
    let initial_visible = [0, 1, 2, 3, 4, 5].map(|slot| is_ringed(&screen, slot));
    let initial_charges = charges_of(&screen);
    let initial_sweeps = [0, 1, 2].map(|slot| sweep_of(&screen, slot));
    let initial_open = (ring_of(&screen, 0), ring_of(&screen, 1));
    let initial_wraps = ring_of(&screen, 2);

    // `-refresh` refills Hand of Midas's charge pool to 2/2 while resetting Holy Locket's passive
    // recharge clock at 1/25 charges. Both recharging items disclose live `recharge_left` so their
    // rings partially fill clockwise while recharging.
    screen.act(Action::Setup(Cheat::Refresh));
    look_away(&mut screen);
    screen.save("item_rings_all_three_refreshed");
    let refreshed_visible = [0, 1, 2, 3, 4, 5].map(|slot| is_ringed(&screen, slot));
    let refreshed_charges = charges_of(&screen);
    let refreshed_sweeps = [0, 1, 2].map(|slot| sweep_of(&screen, slot));
    let refreshed_locket = ring_of(&screen, 0);
    let refreshed_midas = ring_of(&screen, 1);
    let refreshed_wraps = ring_of(&screen, 2);

    expect(
        (
            initial_visible,
            initial_charges,
            initial_sweeps[2],
            refreshed_visible,
            refreshed_charges,
            refreshed_sweeps[1],
            refreshed_sweeps[2],
        ),
        Expected::contract(
            "only Holy Locket, Hand of Midas, and Consecrated Wraps show ItemChargesBorder",
            (
                [true, true, true, false, false, false],
                [Some(1), Some(1), Some(3)],
                Some(65_536),
                [true, true, true, false, false, false],
                [Some(1), Some(2), Some(3)],
                Some(65_536),
                Some(65_536),
            ),
        ),
    );
    expect_that(
        (initial_sweeps[0], initial_sweeps[1], refreshed_sweeps[0]),
        matches!(
            (initial_sweeps[0], initial_sweeps[1], refreshed_sweeps[0]),
            (Some(a), Some(b), Some(c))
                if (1..65_536).contains(&a)
                    && (1..65_536).contains(&b)
                    && (1..65_536).contains(&c)
        ),
        "recharging Holy Locket and Hand of Midas report live partial clockwise sweeps",
    );
    expect_that(
        (initial_open, refreshed_locket),
        matches!(
            (initial_open, refreshed_locket),
            ((Some([a0, a1]), Some([b0, b1])), Some([c0, c1]))
                if a0 < 12 && a1 < 180 && b0 < 12 && b1 < 180 && c0 < 12 && c1 < 180
        ),
        "recharging Holy Locket and Hand of Midas render partial clockwise green arcs from top",
    );
    expect_that(
        (initial_wraps, refreshed_midas, refreshed_wraps),
        matches!(
            (initial_wraps, refreshed_midas, refreshed_wraps),
            (Some([a0, a1]), Some([b0, b1]), Some([c0, c1]))
                if a0 < 12 && a1 > 348 && b0 < 12 && b1 > 348 && c0 < 12 && c1 > 348
        ),
        "Consecrated Wraps (3/3) and refreshed Hand of Midas (2/2) close full 360-degree green rings",
    );
}

/// Deterministic Vulkan GPU screenshot test exercising `ItemChargesBorder` at 0%, 35%, 75%, and
/// 100% charge-restoration progress (including 0 charges and two-digit 25 charges) alongside a
/// non-recharging control slot.
#[test]
fn item_charge_restore_ring_gpu_sweep_at_0_35_75_100_percent_matches_stock_border() {
    use super::deterministic_capture::{capture_out_dir, native_harness};
    use gemdota2_client::hud::{OffscreenAvailability, UiSurface};
    use gemdota2_render::{
        Batch, Batching, Config, Epoch, Overlay, Page, PageFormat, Renderer, Sample, Scene, View,
        to_wgpu_format,
    };
    use gemdota2_testkit::{capture::save_png, panorama as real};
    use gemdota2_ui::{
        DocumentId, UiTime, Viewport,
        hud::{
            Cooldown, HeroId as UiHeroId, HeroStats, Hud, HudFacts, ItemId as UiItemId,
            ItemSlot as HudItemSlot, Resource,
        },
    };
    use std::collections::BTreeMap;

    const SIZE: [u32; 2] = [1920, 1080];
    const PERIOD: u32 = 10_000_000;
    const IDENTITY: [[f32; 4]; 4] = [
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ];

    let _gpu = super::gpu_permit();
    let stock = real::install().mount(
        DocumentId::new(1).unwrap(),
        Viewport::new(SIZE[0] as i32, SIZE[1] as i32).unwrap(),
        UiTime::ZERO,
    );
    let mut hud = Hud::mount(stock, 4).unwrap();
    let cases: [(usize, u16, u32, Option<i32>); 5] = [
        (0, 0, PERIOD, None), // 0% restored, 0 charges -> open circle (no green arc)
        (1, 1, 6_500_000, Some(126)), // 35% restored, 1 charge -> 0..126 deg clockwise
        (2, 25, 2_500_000, Some(270)), // 75% restored, 25 (two-digit) -> 0..270 deg clockwise
        (3, 3, 0, Some(360)), // 100% restored, 3 charges -> closed 360 deg ring
        (4, 25, 0, Some(360)), // 100% restored, 25 charges -> closed 360 deg ring
    ];
    let mut facts = HudFacts {
        hero: Some(HeroStats {
            hero: UiHeroId::new(2).unwrap(),
            health: Some(Resource {
                current: 840,
                maximum: 840,
                regen_tenths: 52,
            }),
            mana: Some(Resource {
                current: 327,
                maximum: 327,
                regen_tenths: 11,
            }),
            barriers: Default::default(),
            level: 3,
            dead: false,
            experience: None,
            lifetime: None,
            stats: Default::default(),
        }),
        ..Default::default()
    };
    for (slot, charges, remaining_micros, _) in cases {
        facts.inventory.items[slot] = HudItemSlot {
            content: Some(UiItemId::new(slot as u32 + 10).unwrap()),
            enabled: true,
            learned: true,
            charges: Some(charges),
            recharge: Some(Cooldown {
                remaining_micros,
                duration_micros: PERIOD,
            }),
            ..Default::default()
        };
    }
    facts.inventory.items[5] = HudItemSlot {
        content: Some(UiItemId::new(15).unwrap()),
        enabled: true,
        learned: true,
        charges: Some(4),
        recharge: None,
        ..Default::default()
    };
    hud.bind(UiTime::ZERO, &facts).unwrap();
    hud.ui.flush();

    let mut surface = UiSurface::new(&hud.ui, Vec::new(), BTreeMap::new()).unwrap();
    surface
        .refresh_with_offscreen(&hud.ui, OffscreenAvailability::default())
        .unwrap();

    let native = native_harness();
    let device = native.device();
    let queue = native.queue();
    let config = Config {
        size: SIZE,
        format: PageFormat::Rgba8UnormSrgb,
        shadow_size: 256,
        batching: Batching::Direct,
        timestamps: false,
        max_bytes: 256 << 20,
    };
    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("item_rings_sweep"),
        size: wgpu::Extent3d {
            width: SIZE[0],
            height: SIZE[1],
            depth_or_array_layers: 1,
        },
        format: to_wgpu_format(config.format),
        usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::RENDER_ATTACHMENT,
        dimension: wgpu::TextureDimension::D2,
        sample_count: 1,
        mip_level_count: 1,
        view_formats: &[],
    });
    let target = output.create_view(&wgpu::TextureViewDescriptor::default());
    let blank = Page {
        size: [1, 1],
        display: [1, 1],
        layers: 1,
        mips: 1,
        format: PageFormat::R8Unorm,
        data: &[0],
    };
    let overlay_pages = vec![blank; gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize];
    let scene = Scene {
        epoch: Epoch::new(1),
        first_sequence: 0,
        pages: &[],
        materials: &[],
        models: &[],
        fog_size: [1; 2],
        overlay: Some(Overlay {
            pages: &overlay_pages,
            capacity: 8192,
        }),
    };
    let mut renderer = Renderer::new(device, queue, config, &scene).unwrap();
    renderer
        .resize_overlay_glyph_atlas(surface.glyph_atlas_side())
        .unwrap();
    let changes: Vec<_> = surface.publication.changes().collect();
    renderer
        .apply(Batch {
            epoch: Epoch::new(1),
            sequence: 0,
            changes: &changes,
        })
        .unwrap();
    let view = View {
        environment: None,
        view_projection: IDENTITY,
        light_projection: IDENTITY,
        sample: Sample::START,
        eye: [0, 0, 131_072],
        light_direction: [0., 0., 1.],
        sun: [1.; 3],
        ambient: [0.; 3],
        fog_bounds: [-1., -1., 2., 2.],
        fog_light: 0.,
        exposure: 1.,
    };
    renderer.draw(view, &target).unwrap();
    let snapshot = pollster::block_on(renderer.snapshot(&output)).unwrap();
    if let Some(out) = capture_out_dir() {
        let dir = out.join("single");
        std::fs::create_dir_all(&dir).expect("capture single dir");
        save_png(
            &dir.join("hands_item_rings_sweep_0_35_75_100.png"),
            SIZE[0],
            SIZE[1],
            &snapshot.color,
        )
        .expect("save item ring sweep png");
    }

    let rgba_ring = |[x, y, width, height]: [usize; 4]| -> (Option<[i32; 2]>, [u8; 3]) {
        let across = SIZE[0] as usize;
        let is_green = |[r, g, b]: [u8; 3]| {
            i32::from(g) > i32::from(r) + 40 && i32::from(g) > i32::from(b) + 70
        };
        let mut turns = Vec::new();
        let mut peak = [0u8; 3];
        for dy in 0..height {
            for dx in 0..width {
                let off = ((y + dy) * across + (x + dx)) * 4;
                let rgb = [
                    snapshot.color[off],
                    snapshot.color[off + 1],
                    snapshot.color[off + 2],
                ];
                if is_green(rgb) {
                    if rgb[1] > peak[1] {
                        peak = rgb;
                    }
                    let ax = dx as f32 + 0.5 - width as f32 / 2.0;
                    let up = height as f32 / 2.0 - dy as f32 - 0.5;
                    turns.push(ax.atan2(up).to_degrees().rem_euclid(360.0) as i32);
                }
            }
        }
        let span = (!turns.is_empty())
            .then(|| [*turns.iter().min().unwrap(), *turns.iter().max().unwrap()]);
        (span, peak)
    };

    for (slot, charges, _, expected_deg) in cases {
        let slot_name = format!("inventory_slot_{slot}");
        let rect = place(&hud.ui, &[&slot_name, "ItemChargesBorder"]);
        let label = hud
            .ui
            .panel(panel(&hud.ui, &[&slot_name, "ItemCharges"]))
            .unwrap()
            .text
            .as_deref()
            .unwrap_or("")
            .to_owned();
        let (arc, peak) = rgba_ring(rect);
        expect_that(
            (slot, rect, &label, arc, peak),
            rect[2] == 18
                && rect[3] == 18
                && label == charges.to_string()
                && match (expected_deg, arc) {
                    (None, None) => true,
                    (Some(360), Some([from, to])) => {
                        from < 12
                            && to > 348
                            && (128..=144).contains(&peak[0])
                            && (208..=222).contains(&peak[1])
                            && (70..=86).contains(&peak[2])
                    }
                    (Some(deg), Some([from, to])) => {
                        from < 12
                            && (to - deg).abs() <= 14
                            && (128..=144).contains(&peak[0])
                            && (208..=222).contains(&peak[1])
                            && (70..=86).contains(&peak[2])
                    }
                    _ => false,
                },
            "ItemChargesBorder renders an 18x18 clockwise #88d74f arc matching 0%, 35%, 75%, 100%",
        );
    }
    let plain_border = panel(&hud.ui, &["inventory_slot_5", "ItemChargesBorder"]);
    expect(
        hud.ui.panel(plain_border).unwrap().geometry.visible,
        Expected::contract("non-recharging charge item hides ItemChargesBorder", false),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use crate::scenarios::screen::look_at_page;
    use gemdota2_testkit::capture::PlayedPage;

    /// The demo as a page opens it, which has the settings of a fresh client: its minimap is on the left,
    /// and its shop on the right.
    fn twin_of_page() -> Screen {
        let mut twin = Screen::with_menu(demo_pack_dir(), [1920, 1080]);
        twin.play_demo(HeroId::AXE);
        twin
    }

    #[test]
    fn the_golden_button_of_a_page_has_the_same_frame() {
        const SCREEN: [u32; 2] = [1920, 1080];
        let _gpu = super::super::gpu_permit();
        let mut twin = twin_of_page();
        let query = "&mode=demo&hero=axe";
        let mut page = PlayedPage::open(demo_pack_dir(), query, SCREEN).expect("open the demo");
        for path in [["quickbuy", "ShopButton"], ["shop", "GridBasicsTab"]] {
            page.click(twin.middle_of(&path)).expect("click");
            page.frames(30).expect("let the shop open");
            twin.click(&path, 30);
        }
        page.point(ASIDE).expect("move the pointer away");
        page.frames(30).expect("let the shop rest");
        look_away(&mut twin);
        twin.save("beside_shop");
        let colours = look_at_page(&mut page, "shop", SCREEN);
        expect(
            (
                golden_frame(&colours, twin.ui()),
                page.errors().expect("read the console"),
            ),
            Expected::contract(
                "build 7029: the same above and below",
                (GOLDEN_FRAME, vec![]),
            ),
        );
    }

    #[test]
    fn the_ring_of_a_courier_button_of_a_page_is_as_wide() {
        const SCREEN: [u32; 2] = [1920, 1080];
        let _gpu = super::super::gpu_permit();
        let twin = twin_of_page();
        let query = "&mode=demo&hero=axe";
        let mut page = PlayedPage::open(demo_pack_dir(), query, SCREEN).expect("open the demo");
        page.point(ASIDE).expect("move the pointer away");
        page.frames(30).expect("let the demo rest");
        let colours = look_at_page(&mut page, "courier_rings", SCREEN);
        let buttons = COURIER_BUTTONS.map(|button| place(twin.ui(), &[button]));
        expect_rings_of_the_game(&colours, buttons);
        expect(
            page.errors().expect("read the console"),
            Expected::contract("nothing went wrong", vec![]),
        );
    }
}
