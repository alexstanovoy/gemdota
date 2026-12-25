//! The shop with what is around it, the marks of what a hero has learned and of what comes back to it,
//! and the bar at the top. Every number is measured in pictures of build 7029 of the same scene.
use super::{
    hud_demo::{cell, has, hero, item, open_shop, press, press_control, take, type_in, wait},
    hud_heroes::{demo_of, demo_pack_dir, expect_that, panel, place, place_of, texts},
    screen::Screen,
};
use dotaoss_proto::{
    AbilitySlot, AbilityView, Cheat, Fixed, HeroId, ItemId, ItemSlot, SlotId, Target, UnitKind,
    Vec2,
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
        let found =
            units.find(|unit| unit.kind == UnitKind::Courier && unit.owner == Some(SlotId(0)));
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
        screen.act(Action::MoveItem(ItemSlot(slot), ItemSlot(9 + slot)));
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
    let full = (shrapnel(&screen).charges, ring(&screen, &RING));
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
    screen.act(Action::Cast(AbilitySlot(0), Target::Pos(ahead)));
    let mut seen = Vec::new();
    for step in 1..=5 {
        wait(&mut screen, 200);
        screen.save(&format!("ring_{step}"));
        let ability = shrapnel(&screen);
        let gone = PERIOD - ability.charge_restore_left.count() as i32;
        seen.push((ability.charges, 360 * gone / PERIOD, ring(&screen, &RING)));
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
/// writes others as a bare number. When the next charge comes is not told to this client yet, so that
/// the ring of an item is open until all of them are there.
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
            ring(&screen, &midas),
        ),
        Expected::contract(
            "Hand of Midas alone has a badge, open with one charge of two",
            ([true, false, false], Some(1), None),
        ),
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
