//! What the HUD shows of the state of things: the faces of items, what is not ready yet, the box of a
//! drag, and places that nobody has. The colours and the numbers were measured on build 7029.
use super::{
    hud_demo::{cell, find_cell, hero, item, open_shop, press, type_in, wait},
    hud_heroes::{demo_of, expect_that, panel, place, place_of, texts},
    screen::{Screen, at},
};
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, ItemSlot};
use gemdota2_engine::api::{Action, Gesture};
use gemdota2_present::{HostEvent, Modifiers};
use gemdota2_testkit::{Expected, expect};
use gemdota2_ui::Ratio;

const NOWHERE: [u32; 2] = [960, 500];
/// The keys of the slots of the bag.
const SLOT_KEYS: [&str; 6] = ["KeyZ", "KeyX", "KeyC", "KeyV", "KeyB", "KeyN"];

fn press_key(screen: &mut Screen, code: &str, frames: usize) {
    for down in [true, false] {
        screen.key(code, Modifiers::default(), down);
        screen.settle();
    }
    wait(screen, frames);
}

fn give(screen: &mut Screen, keys: &[&str]) {
    for key in keys {
        let item = item(key);
        screen.act(Action::Setup(Cheat::Item { item }));
    }
    screen.hand(Gesture::Move, NOWHERE);
    wait(screen, 20);
}

fn mean(colours: &[[u8; 3]]) -> [f32; 3] {
    let sum = |channel: usize| colours.iter().map(|c| f32::from(c[channel])).sum::<f32>();
    [sum(0), sum(1), sum(2)].map(|sum| sum / colours.len() as f32)
}

/// The middle of an icon, without the key, the charges and the edges.
const MIDDLE: [usize; 4] = [15, 13, 30, 18];

fn face(screen: &Screen, slot: usize) -> [f32; 3] {
    part_of_face(screen, slot, MIDDLE)
}

/// The mean colour of a part of an icon.
fn part_of_face(screen: &Screen, slot: usize, part: [usize; 4]) -> [f32; 3] {
    let name = format!("inventory_slot_{slot}");
    let [x, y, width, height] = place(screen.ui(), &[&name, "ButtonSize"]);
    expect_that(
        (width, height),
        width >= 58 && height >= 42,
        "a slot of the bag",
    );
    let [left, top, wide, high] = part;
    mean(&screen.colours([x + left, y + top, wide, high]))
}

fn expect_face(seen: [f32; 3], filmed: [u8; 3], what: &'static str) {
    let pairs = seen.iter().zip(filmed);
    let is_near = pairs
        .into_iter()
        .all(|(a, b)| (a - f32::from(b)).abs() < 18.0);
    expect_that((seen, filmed), is_near, what);
}

// ---- items ----

#[test]
fn a_radiance_and_an_armlet_show_whether_they_are_on() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    give(&mut screen, &["item_radiance", "item_armlet"]);
    screen.save("faces_fresh");
    expect_face(face(&screen, 0), [221, 175, 39], "Radiance is on at first");
    expect_face(face(&screen, 1), [107, 77, 89], "Armlet is off at first");
    for slot in [0, 1] {
        press_key(&mut screen, SLOT_KEYS[slot], 20);
    }
    screen.save("faces_switched");
    expect_face(face(&screen, 0), [149, 105, 44], "Radiance is switched off");
    expect_face(face(&screen, 1), [140, 94, 106], "Armlet is switched on");
    for slot in [0, 1] {
        press_key(&mut screen, SLOT_KEYS[slot], 20);
    }
    expect_face(face(&screen, 0), [221, 175, 39], "Radiance is on again");
    expect_face(face(&screen, 1), [107, 77, 89], "Armlet is off again");
}

#[test]
fn power_treads_have_the_colour_of_their_attribute() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    give(&mut screen, &["item_power_treads"]);
    let filmed = [
        ([139, 75, 52], "strength is red"),
        ([97, 107, 101], "intelligence is blue"),
        ([101, 108, 50], "agility is green"),
        ([139, 75, 52], "strength comes after agility"),
    ];
    for (n, (colour, what)) in filmed.into_iter().enumerate() {
        screen.save(&format!("faces_treads_{n}"));
        expect_face(face(&screen, 0), colour, what);
        press_key(&mut screen, SLOT_KEYS[0], 20);
    }
}

#[test]
fn a_ward_dispenser_shows_which_ward_is_next() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    give(&mut screen, &["item_ward_observer", "item_ward_sentry"]);
    let filmed = [
        ([128, 116, 56], "an Observer Ward has yellow eyes"),
        ([50, 120, 140], "a Sentry Ward has blue ones"),
        ([128, 116, 56], "and the other one is next again"),
    ];
    for (n, (colour, what)) in filmed.into_iter().enumerate() {
        screen.save(&format!("faces_dispenser_{n}"));
        expect_face(face(&screen, 0), colour, what);
        screen.act(Action::SwitchWard(ItemSlot(0)));
    }
}

#[test]
fn a_bottle_is_as_full_as_it_has_charges() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    give(&mut screen, &["item_bottle"]);
    // How high it is filled shows best near its neck, and with less in it in its middle.
    const NECK: [usize; 4] = [20, 8, 20, 10];
    let filmed = [
        (NECK, [47, 165, 191], "three charges fill it"),
        (NECK, [62, 96, 107], "two charges"),
        (MIDDLE, [63, 126, 140], "one charge"),
        (MIDDLE, [56, 64, 68], "nothing is left in it"),
    ];
    for (n, (part, colour, what)) in filmed.into_iter().enumerate() {
        wait(&mut screen, 60);
        screen.save(&format!("faces_bottle_{n}"));
        expect_face(part_of_face(&screen, 0, part), colour, what);
        press_key(&mut screen, SLOT_KEYS[0], 20);
    }
}

// ---- what is not ready ----

const CURSOR: &str = "CursorCooldown";

/// The number at the cursor, if it is there.
fn at_cursor(screen: &Screen) -> Option<String> {
    let ui = screen.ui();
    let is_there = ui.panel(panel(ui, &[CURSOR])).unwrap().geometry.visible;
    is_there.then(|| texts(ui, &[CURSOR]).concat())
}

/// How it is told that `ticks` are left, by tenths of a second.
fn told(ticks: u32) -> [String; 3] {
    let tenths = f64::from(ticks) / 3.0;
    [-1.0, 0.0, 1.0].map(|off| format!("{:.1}", (tenths + off).round() / 10.0))
}

/// Presses a key again while what it does is not ready. Both numbers of the time that is left: that
/// at the cursor, and the whole seconds of the slot.
fn expect_unready(screen: &mut Screen, key: &str, slot: &[&str], left: impl Fn(&Screen) -> u32) {
    screen.hand(Gesture::Move, NOWHERE);
    for down in [true, false] {
        let event = HostEvent::Key {
            code: key,
            modifiers: Modifiers::default(),
            down,
            repeat: false,
        };
        // A host is told of an order that is refused, and goes on.
        if let Err(refused) = screen.presenter.on_event(at(screen.now), event) {
            let why = format!("{refused:?}");
            expect_that(
                &why,
                why.contains("OnCooldown"),
                "it is refused for its cooldown",
            );
        }
        screen.settle();
    }
    let ticks = left(screen);
    let seen = at_cursor(screen).unwrap_or_default();
    expect_that(
        (&seen, ticks),
        told(ticks).contains(&seen),
        "the cursor tells the tenths",
    );
    let digits = panel(screen.ui(), &[slot, &["CooldownTimer"][..]].concat());
    let digits = screen.ui().panel(digits).unwrap();
    let whole = digits.text.clone().unwrap_or_default();
    let near = [ticks, ticks + 1, ticks + 2].map(|ticks| ticks.div_ceil(30).to_string());
    expect_that(
        (&whole, ticks),
        near.contains(&whole),
        "a slot has whole seconds, rounded up",
    );
    // The letters stand beside the cursor, white on what is dark behind them.
    let [x, y, width, height] = place(screen.ui(), &[CURSOR]);
    let by = [
        x.abs_diff(NOWHERE[0] as usize),
        y.abs_diff(NOWHERE[1] as usize),
    ];
    expect_that(by, by[0] <= 2 && by[1] <= 2, "it stands at the cursor");
    let bright = screen.colours([x, y, width, height]);
    let bright = bright.iter().filter(|c| c.iter().all(|&v| v > 200)).count();
    expect_that(bright, bright > 20, "it can be read");
}

fn ability_left(screen: &Screen) -> u32 {
    hero(screen, HeroId::AXE).abilities[0].cooldown_left.count()
}

fn item_left(screen: &Screen) -> u32 {
    let held = hero(screen, HeroId::AXE).items[0];
    held.expect("the item").cooldown_left.count()
}

#[test]
fn an_ability_that_is_not_ready_tells_tenths_at_the_cursor() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    screen.act(Action::Setup(Cheat::Levels { count: 5 }));
    screen.act(Action::Learn(AbilitySlot(0)));
    press_key(&mut screen, "KeyQ", 30);
    let slot = ["abilities", "Ability0"];
    expect_unready(&mut screen, "KeyQ", &slot, ability_left);
    screen.save("cursor_ability_long");
    while ability_left(&screen) > 105 {
        wait(&mut screen, 2);
    }
    expect_unready(&mut screen, "KeyQ", &slot, ability_left);
    screen.save("cursor_ability_short");
    wait(&mut screen, 90);
    let id = panel(screen.ui(), &[CURSOR]);
    let opacity = screen.ui().panel(id).unwrap().style.opacity;
    expect_that(
        opacity,
        opacity < Ratio::fraction(1, 20).unwrap(),
        "it goes away by itself",
    );
}

#[test]
fn an_item_that_is_not_ready_tells_tenths_at_the_cursor() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    give(&mut screen, &["item_phase_boots"]);
    press_key(&mut screen, SLOT_KEYS[0], 30);
    let slot = ["inventory_slot_0"];
    expect_unready(&mut screen, SLOT_KEYS[0], &slot, item_left);
    screen.save("cursor_item_long");
    while item_left(&screen) > 105 {
        wait(&mut screen, 2);
    }
    expect_unready(&mut screen, SLOT_KEYS[0], &slot, item_left);
    screen.save("cursor_item_short");
}

// ---- the box of a drag ----

/// How strong the green within the box is, by the median of what the game made of its ground.
const STRENGTH: f32 = 10.0 / 255.0;

fn to_light(value: f32) -> f32 {
    ((value / 255.0 + 0.055) / 1.055).powf(2.4)
}

fn to_screen(light: f32) -> f32 {
    255.0 * (1.055 * light.powf(1.0 / 2.4) - 0.055)
}

#[test]
fn the_box_of_a_drag_is_green() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let [from, to] = [[600u32, 300u32], [900, 480]];
    screen.hand(Gesture::Move, from);
    screen.settle();
    let inside = [700, 340, 100, 100];
    let ground = mean(&screen.colours(inside));
    screen.hand(Gesture::Down, from);
    screen.settle();
    screen.hand(Gesture::Move, to);
    screen.settle();
    screen.save("selection_box");
    let filled = mean(&screen.colours(inside));
    let across = screen.colours([590, 400, 20, 1]);
    let line: Vec<_> = (0..across.len())
        .filter(|&x| across[x] == [0, 255, 0])
        .map(|x| x + 590)
        .collect();
    expect(
        line,
        Expected::contract(
            "one line of pure green right outside of the drag",
            vec![599],
        ),
    );
    let down = screen.colours([700, 290, 1, 20]);
    let line = down.iter().filter(|colour| **colour == [0, 255, 0]);
    expect(line.count(), Expected::contract("and one along the top", 1));
    // A quarter as strong on either side of it.
    for x in [598, 600] {
        let [r, g, b] = across[x - 590].map(i32::from);
        expect_that(
            [r, g, b],
            g > r + 30 && g > b + 30,
            "it fades to both sides",
        );
    }
    let wanted = [0, 1, 2].map(|channel| {
        let green = if channel == 1 { 1.0 } else { 0.0 };
        to_screen(to_light(ground[channel]) * (1.0 - STRENGTH) + green * STRENGTH)
    });
    let is_near = filled.iter().zip(&wanted).all(|(a, b)| (a - b).abs() < 1.5);
    expect_that(
        (ground, filled, wanted),
        is_near,
        "a little green lies over the ground within",
    );
    screen.hand(Gesture::Up, to);
    wait(&mut screen, 2);
    let after = screen.colours([590, 400, 20, 1]);
    expect(
        after.contains(&[0, 255, 0]),
        Expected::contract("it goes with the button", false),
    );
}

// ---- the shop ----

#[test]
fn the_basics_have_the_column_of_the_secret_shop() {
    // `scripts/shops.txt` of build 7029, from the top.
    const SECRET: [&str; 16] = [
        "item_ring_of_health",
        "item_void_stone",
        "item_talisman_of_evasion",
        "item_platemail",
        "item_ring_of_tarrasque",
        "item_tiara_of_selemene",
        "item_hyperstone",
        "item_demon_edge",
        "item_vitality_booster",
        "item_energy_booster",
        "item_point_booster",
        "item_relic",
        "item_reaver",
        "item_eagle",
        "item_mystic_staff",
        "item_ultimate_orb",
    ];
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridBasicsTab");
    screen.save("shop_basics");
    let hud = screen.presenter.client().match_hud().unwrap().hud();
    let missing: Vec<_> = SECRET
        .into_iter()
        .filter(|key| find_cell(hud, key, None).is_none())
        .collect();
    expect(
        missing,
        Expected::contract("every item of the Secret Shop is there", Vec::new()),
    );
    let places = SECRET.map(|key| place_of(screen.ui(), cell(&screen, key, None)));
    let of_equipment = place_of(screen.ui(), cell(&screen, "item_blink", None));
    expect(
        places.windows(2).all(|two| {
            let [[x, y, ..], [next_x, next_y, ..]] = [two[0], two[1]];
            next_y > y && next_x == places[0][0] || next_y == y && next_x > x
        }),
        Expected::contract("they stand in the order of the game", true),
    );
    expect_that(
        (places[0], of_equipment),
        places.iter().all(|cell| cell[2..] == of_equipment[2..]),
        "they are as large as the others",
    );
}

#[test]
fn a_search_finds_what_the_game_finds_and_lights_the_first() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridBasicsTab");
    screen.click(&["shop", "SearchTextEntry"], 14);
    type_in(&mut screen, "tread");
    screen.save("shop_search_tread");
    let names = texts(screen.ui(), &["shop", "SearchResults"]);
    let wanted = [
        "Power Treads",
        "Broadsword",
        "Guardian Greaves",
        "Hydra's Breath",
        "Red Ledger",
        "Mind Breaker",
        "Book of the Dead",
    ];
    let found: Vec<_> = names
        .iter()
        .filter(|name| wanted.iter().any(|item| item.eq_ignore_ascii_case(name)))
        .map(|name| name.to_lowercase())
        .collect();
    expect(
        found,
        Expected::contract(
            "seven items in the order of the game",
            wanted.map(str::to_lowercase).to_vec(),
        ),
    );
    let hud = screen.presenter.client().match_hud().unwrap().hud();
    let results = panel(&hud.ui, &["shop", "SearchResults"]);
    let within = hud.ui.descendants(results).unwrap().iter();
    let cells = within.filter(|row| row.kind == "DOTAShopItem" && row.geometry.visible);
    expect(
        cells.count(),
        Expected::contract("and no rows without an item", 7),
    );
    // The head of the shop is blue around an empty field, and grey once the first item is lit.
    let head = mean(&screen.colours([1700, 38, 40, 6])).map(|v| v.round() as u8);
    let is_near = head
        .iter()
        .zip([33, 41, 49])
        .all(|(a, b)| a.abs_diff(b) <= 4);
    expect_that(head, is_near, "the field is grey");
}

/// The upper edge of a neutral item that is chosen is as golden as that of one to buy.
#[test]
fn a_neutral_item_has_a_golden_frame_in_the_tree() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridNeutralsTab");
    screen.click(&["shop", "ViewAllButton"], 30);
    let chosen = cell(&screen, "item_chipped_vest", Some(1));
    press(&mut screen, chosen);
    screen.hand(Gesture::Move, NOWHERE);
    wait(&mut screen, 20);
    screen.save("neutral_tree");
    let [x, y, width, _] = place(screen.ui(), &["shop", "ItemCombines", "CombineSelected"]);
    let edge = mean(&screen.colours([x + 8, y, width - 16, 2]));
    let [red, green, blue] = edge;
    expect_that(
        edge,
        red > 150.0 && green > 100.0 && blue < 80.0,
        "the frame is golden",
    );
}

// ---- the top bar ----

#[test]
fn a_place_of_the_top_bar_that_nobody_has_is_white() {
    let _gpu = super::gpu_permit();
    let screen = demo_of(HeroId::AXE);
    screen.save("top_bar");
    let strip = |name: &str| {
        let [x, y, width, _] = place(screen.ui(), &[name, "PlayerColor"]);
        mean(&screen.colours([x + width / 4, y, width / 2, 2])).map(|v| v.round() as u8)
    };
    let own = strip("RadiantPlayer0");
    let is_near = own
        .iter()
        .zip([51, 117, 255])
        .all(|(a, b)| a.abs_diff(b) <= 2);
    expect_that(own, is_near, "the player has the first colour");
    let empty = ["RadiantPlayer1", "RadiantPlayer4", "DirePlayer4"].map(strip);
    let is_white = empty.as_flattened().iter().all(|&channel| channel >= 250);
    expect_that(empty, is_white, "nobody has the others");
}

// ---- tooltips ----

/// The texts of the tooltip over a pixel.
fn told_at(screen: &mut Screen, pixel: [u32; 2], name: &str) -> Vec<String> {
    screen.hand(Gesture::Move, pixel);
    wait(screen, 40);
    screen.save(&format!("tooltip_{name}"));
    texts(screen.ui(), &["Tooltips"])
}

fn hold_alt(screen: &mut Screen, down: bool) {
    let alt = Modifiers {
        alt: down,
        ..Modifiers::default()
    };
    screen.key("AltLeft", alt, down);
    wait(screen, 20);
}

fn has_line(told: &[String], line: &str) -> bool {
    told.iter()
        .any(|text| text.split('\n').any(|own| own == line))
}

#[test]
fn the_tooltip_of_an_item_tells_from_how_far_it_is_used() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::KUNKKA);
    give(&mut screen, &["item_blink", "item_tango", "item_radiance"]);
    let filmed = [
        ("blink", Some("1200")),
        ("tango", Some("165")),
        ("radiance", None),
    ];
    for (slot, (name, wanted)) in filmed.into_iter().enumerate() {
        let pixel = screen.middle_of(&[&format!("inventory_slot_{slot}")]);
        told_at(&mut screen, pixel, name);
        let ui = screen.ui();
        let within = ui.descendants(panel(ui, &["Tooltips"])).unwrap().iter();
        let mut ranges = within.filter(|row| {
            let is_range = row.classes.iter().any(|class| class == "CastRange");
            is_range && row.geometry.visible
        });
        let range = ranges.next().and_then(|row| row.text.clone());
        expect(
            range.as_deref(),
            Expected::contract("the range is in the head of its use", wanted),
        );
    }
}

/// The two lines that Dota shows of Blink Dagger while Alt is held, and the hint for it otherwise.
#[test]
fn alt_brings_the_notes_of_an_item() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::KUNKKA);
    give(&mut screen, &["item_blink"]);
    let pixel = screen.middle_of(&["inventory_slot_0"]);
    let seen = [false, true].map(|is_held| {
        hold_alt(&mut screen, is_held);
        let told = told_at(&mut screen, pixel, &format!("blink_notes_{is_held}"));
        let has_note = has_line(&told, "Can't be cast while rooted.");
        (has_line(&told, "More Details"), has_note)
    });
    expect(
        seen,
        Expected::contract(
            "either the hint or the notes",
            [(true, false), (false, true)],
        ),
    );
}

#[test]
fn the_tooltip_of_an_innate_ability_tells_its_cooldown_and_that_it_breaks() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::KUNKKA);
    let hud = screen.presenter.client().match_hud().unwrap().hud();
    let badge = place_of(&hud.ui, hud.innate_icon().expect("a badge"));
    let middle = [badge[0] + badge[2] / 2, badge[1] + badge[3] / 2];
    let told = told_at(&mut screen, middle.map(|side| side as u32), "innate");
    let wanted = [
        "BREAKABLE: Yes",
        "BONUS MOVESPEED: 8%",
        "COOLDOWN: 50",
        "50",
        "More Details",
    ];
    let missing: Vec<_> = wanted
        .into_iter()
        .filter(|line| !has_line(&told, line))
        .collect();
    expect_that((missing.clone(), &told), missing.is_empty(), "as filmed");
    // The number beside the clock is as bright as the values above it.
    let [x, y, width, height] = place(
        screen.ui(),
        &["Tooltips", "InnateAbilityDetails", "AbilityCooldown"],
    );
    let digits = screen.colours([x + 25, y, width - 25, height]);
    let most = digits.iter().map(|colour| colour[1]).max();
    expect_that(most, most > Some(210), "the cooldown is bright");
}
