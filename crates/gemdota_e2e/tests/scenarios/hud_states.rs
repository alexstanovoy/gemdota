//! What the HUD shows of the state of things: the faces of items, what is not ready yet, the box of a
//! drag, and places that nobody has. The colours and the numbers were measured on build 7029.
use super::{
    hud_demo::{cell, find_cell, hero, item, open_shop, press, type_in, wait},
    hud_heroes::{demo_of, expect_that, panel, place, place_of, texts},
    screen::{Screen, at},
};
use dotaoss_proto::{AbilitySlot, Cheat, Fixed, HeroId, ItemSlot, ItemView, Target};
use gemdota_engine::api::{Action, Gesture};
use gemdota_present::{HostEvent, Modifiers};
use gemdota_testkit::{Expected, Install, expect};
use gemdota_ui::Ratio;

const NOWHERE: [u32; 2] = [960, 500];
/// The keys of the slots of the bag.
const SLOT_KEYS: [&str; 6] = ["KeyZ", "KeyX", "KeyC", "KeyV", "KeyB", "KeyN"];

pub(super) fn press_key(screen: &mut Screen, code: &str, frames: usize) {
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

pub(super) fn mean(colours: &[[u8; 3]]) -> [f32; 3] {
    let sum = |channel: usize| colours.iter().map(|c| f32::from(c[channel])).sum::<f32>();
    [sum(0), sum(1), sum(2)].map(|sum| sum / colours.len() as f32)
}

/// The middle of an icon, without the key, the charges and the edges.
const MIDDLE: [usize; 4] = [15, 13, 30, 18];

pub(super) fn face(screen: &Screen, slot: usize) -> [f32; 3] {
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

pub(super) fn expect_face(seen: [f32; 3], filmed: [u8; 3], what: &'static str) {
    let pairs = seen.iter().zip(filmed);
    let is_near = pairs
        .into_iter()
        .all(|(a, b)| (a - f32::from(b)).abs() < 18.0);
    expect_that((seen, filmed), is_near, what);
}

// ---- items ----

/// Whether an Armlet is on is told by its effect. Of a Radiance nothing tells it, and it keeps the
/// icon that it has in the shop.
#[test]
fn an_armlet_shows_whether_it_is_on_and_a_radiance_stays_as_in_the_shop() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    give(&mut screen, &["item_radiance", "item_armlet"]);
    let armlets = [
        ("fresh", [107, 77, 89], "Armlet is off at first"),
        ("switched", [140, 94, 106], "Armlet is switched on"),
        ("again", [107, 77, 89], "Armlet is off again"),
    ];
    for (name, armlet, what) in armlets {
        screen.save(&format!("faces_{name}"));
        expect_face(face(&screen, 0), [221, 175, 39], "Radiance as in the shop");
        expect_face(face(&screen, 1), armlet, what);
        for key in &SLOT_KEYS[..2] {
            press_key(&mut screen, key, 20);
        }
    }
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
    let shown = |screen: &Screen, label: &str| {
        let id = panel(screen.ui(), &["inventory_slot_0", label]);
        let label = screen.ui().panel(id).unwrap();
        label.geometry.visible.then(|| label.text.clone()).flatten()
    };
    // Two of the one and one of the other, each with its number in its own corner.
    give(&mut screen, &["item_ward_observer"]);
    let counts = [["2", "1"], ["1", "2"], ["2", "1"]];
    for (n, ((colour, what), wanted)) in filmed.into_iter().zip(counts).enumerate() {
        screen.save(&format!("faces_dispenser_{n}"));
        expect_face(face(&screen, 0), colour, what);
        expect(
            ["ItemCharges", "ItemAltCharges"].map(|label| shown(&screen, label)),
            Expected::contract(
                "the ward that is next, and how many there are of the other",
                wanted.map(|count| Some(count.to_owned())),
            ),
        );
        screen.act(Action::SwitchWard(ItemSlot::of::<0>()));
    }
}

#[test]
fn power_treads_have_another_green_for_the_colour_blind() {
    let _gpu = super::gpu_permit();
    let install = Install::open();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    give(&mut screen, &["item_power_treads"]);
    let pictures = [
        "power_treads_str",
        "power_treads_int",
        "power_treads_agi",
        "power_treads_agi_colorblind",
    ];
    for _ in 0..2 {
        press_key(&mut screen, SLOT_KEYS[0], 20);
    }
    for (is_on, wanted) in [(false, pictures[2]), (true, pictures[3])] {
        let client = screen.presenter.client_mut();
        client.set_setting("dota_hud_colorblind", is_on);
        wait(&mut screen, 10);
        expect_icon(&screen, &install, "inventory_slot_0", wanted, &pictures);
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

/// A picture of an item as the install has it.
struct StockIcon {
    size: [usize; 2],
    colours: Vec<u8>,
}

impl StockIcon {
    fn read(install: &Install, name: &str) -> Self {
        let path = format!("panorama/images/items/{name}_png.vtex_c");
        let picture = install.read(&path).expect("a picture of the install");
        let picture = heatel::Texture::parse(&picture).expect("a picture");
        Self {
            size: [picture.width() as usize, picture.height() as usize],
            colours: picture.to_rgba8().expect("its colours"),
        }
    }

    /// The colour at a place of a slot that the whole of the picture covers.
    fn at(&self, slot: [usize; 2], place: [usize; 2]) -> [u8; 3] {
        let [across, down] = [0, 1].map(|axis| self.size[axis] as f32 / slot[axis] as f32);
        let [x, y] = [0, 1].map(|axis| {
            let from_middle = place[axis] as f32 + 0.5 - slot[axis] as f32 / 2.0;
            (self.size[axis] as f32 / 2.0 + from_middle * across.min(down)) as usize
        });
        let [r, g, b, _] = self.colours.as_chunks::<4>().0[y * self.size[0] + x];
        [r, g, b]
    }
}

/// How far the icon of a slot is from a picture: the mean over the cells of a grid. The edges are left
/// out, which a slot covers.
fn distance(screen: &Screen, slot: &str, icon: &StockIcon) -> f32 {
    const GRID: [usize; 2] = [6, 4];
    let [x, y, width, height] = place(screen.ui(), &[slot, "ButtonSize"]);
    let shown = screen.colours([x, y, width, height]);
    let size = [width, height];
    let ends = |axis: usize, cell: usize| {
        let edge = size[axis] / 5;
        let end = |cell: usize| edge + (size[axis] - 2 * edge) * cell / GRID[axis];
        end(cell)..end(cell + 1)
    };
    let apart = (0..GRID[0] * GRID[1]).map(|cell| {
        let [across, down] = [ends(0, cell % GRID[0]), ends(1, cell / GRID[0])];
        let within = down.flat_map(|y| across.clone().map(move |x| [x, y]));
        let pairs = within.map(|[x, y]| (shown[y * width + x], icon.at(size, [x, y])));
        let (shown, stock): (Vec<_>, Vec<_>) = pairs.unzip();
        let pairs = mean(&shown).into_iter().zip(mean(&stock));
        pairs.map(|(a, b)| (a - b).abs()).sum::<f32>() / 3.0
    });
    apart.sum::<f32>() / (GRID[0] * GRID[1]) as f32
}

/// The slot shows one of the pictures of its item, and none of the others is as near.
pub(super) fn expect_icon(
    screen: &Screen,
    install: &Install,
    slot: &str,
    wanted: &str,
    others: &[&str],
) {
    screen.save(&format!("icon_{wanted}"));
    let near = distance(screen, slot, &StockIcon::read(install, wanted));
    let others = others.iter().filter(|name| **name != wanted);
    let others: Vec<_> = others
        .map(|name| {
            (
                *name,
                distance(screen, slot, &StockIcon::read(install, name)),
            )
        })
        .collect();
    expect_that(
        (wanted, near, &others),
        near < 12.0 && others.iter().all(|(_, far)| *far > near + 4.0),
        "it is the picture that the state asks for",
    );
}

fn held(screen: &Screen, slot: usize) -> ItemView {
    let bag = hero(screen, HeroId::JUGGERNAUT).items;
    bag[slot].expect("the item")
}

#[test]
fn what_is_switched_by_hand_shows_the_picture_of_its_state() {
    let _gpu = super::gpu_permit();
    let install = Install::open();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    let items = [
        ("item_rapier", "rapier", "rapier_alt"),
        (
            "item_berserkers_sabatons",
            "berserkers_sabatons",
            "berserkers_sabatons_active",
        ),
    ];
    give(&mut screen, &items.map(|(key, ..)| key));
    for (slot, (_, off, on)) in items.into_iter().enumerate() {
        let name = format!("inventory_slot_{slot}");
        for wanted in [off, on, off] {
            // A Rapier is not ready for a while, and dark until then.
            while !held(&screen, slot).cooldown_left().is_zero() {
                wait(&mut screen, 10);
            }
            wait(&mut screen, 10);
            expect_icon(&screen, &install, &name, wanted, &[off, on]);
            press_key(&mut screen, SLOT_KEYS[slot], 20);
        }
    }
    let artifact = item("item_stonefeather_satchel");
    let satchel = Cheat::EquipNeutral {
        tier: dotaoss_proto::CheatNeutralTier::new(
            dotaoss_core::neutral_artifact_tier(artifact).expect("a neutral item"),
        ),
        artifact: Some(artifact),
        enchantment: None,
        curio_boost: false,
    };
    screen.act(Action::Setup(satchel));
    // Not every match tells its side, so it has the icon of the shop on both of them.
    let icons = [
        "stonefeather_satchel",
        "stonefeather_satchel_feathers",
        "stonefeather_satchel_rocks",
    ];
    let slot = "inventory_neutral_slot";
    for _ in 0..3 {
        // It takes six seconds until it can be used again.
        wait(&mut screen, 400);
        expect_icon(&screen, &install, slot, icons[0], &icons);
        let neutral = ItemSlot::NEUTRAL;
        screen.act(Action::Use(neutral, Target::None));
    }
}

#[test]
fn tranquil_boots_have_another_picture_while_they_are_broken() {
    let _gpu = super::gpu_permit();
    let install = Install::open();
    let mut screen = demo_of(HeroId::JUGGERNAUT);
    give(&mut screen, &["item_tranquil_boots"]);
    // The name of the brown ones says the opposite of what they are shown for.
    let sides = ["tranquil_boots", "tranquil_boots_active"];
    let slot = "inventory_slot_0";
    expect_icon(&screen, &install, slot, sides[0], &sides);
    let mut beside = hero(&screen, HeroId::JUGGERNAUT).pos;
    beside.x += Fixed::from_int(150);
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::AXE,
        enemy: true,
        at: beside,
    }));
    let enemy = hero(&screen, HeroId::AXE).id;
    screen.act(Action::Attack(Target::Unit(enemy)));
    wait(&mut screen, 120);
    expect_that(
        held(&screen, 0).cooldown_left(),
        !held(&screen, 0).cooldown_left().is_zero(),
        "an attack breaks them",
    );
    // Dark, as it is not ready.
    screen.save("icon_boots_broken");
    expect_face(face(&screen, 0), [40, 41, 37], "the brown ones");
}

// ---- what is not ready ----

const CURSOR: &str = "CursorCooldown";

/// The number at the cursor, if it is there.
pub(super) fn at_cursor(screen: &Screen) -> Option<String> {
    let ui = screen.ui();
    let is_there = ui.panel(panel(ui, &[CURSOR])).unwrap().geometry.visible;
    is_there.then(|| texts(ui, &[CURSOR]).concat())
}

/// How it is told that `ticks` are left, by tenths of a second.
fn told(ticks: u32) -> [String; 3] {
    let tenths = f64::from(ticks) / 3.0;
    [-1.0, 0.0, 1.0].map(|off| format!("{:.1}", (tenths + off).round() / 10.0))
}

/// Presses a key whose order is refused for `reason`. A host is told so, and goes on.
pub(super) fn expect_refused(screen: &mut Screen, key: &str, reason: &str) {
    for down in [true, false] {
        let event = HostEvent::Key {
            code: key,
            modifiers: Modifiers::default(),
            down,
            repeat: false,
        };
        if let Err(refused) = screen.presenter.on_event(at(screen.now), event) {
            let why = format!("{refused:?}");
            expect_that(&why, why.contains(reason), "it is refused for its reason");
        }
        screen.settle();
    }
}

/// Presses a key again while what it does is not ready. Both numbers of the time that is left: that
/// at the cursor, and the whole seconds of the slot.
fn expect_unready(screen: &mut Screen, key: &str, slot: &[&str], left: impl Fn(&Screen) -> u32) {
    screen.hand(Gesture::Move, NOWHERE);
    expect_refused(screen, key, "OnCooldown");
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
    let by = [x, y].map(|edge| edge as i32);
    let by = [0, 1].map(|axis| by[axis] - NOWHERE[axis] as i32);
    expect_that(
        by,
        (17..=19).contains(&by[0]) && by[1].abs() <= 2,
        "it stands beside the cursor by the margin of the game",
    );
    let bright = screen.colours([x, y, width, height]);
    let bright = bright.iter().filter(|c| c.iter().all(|&v| v > 200)).count();
    expect_that(bright, bright > 20, "it can be read");
}

fn ability_left(screen: &Screen) -> u32 {
    hero(screen, HeroId::AXE).abilities[0]
        .cooldown_left()
        .count()
}

fn item_left(screen: &Screen) -> u32 {
    let held = hero(screen, HeroId::AXE).items[0];
    held.expect("the item").cooldown_left().count()
}

#[test]
fn an_ability_that_is_not_ready_tells_tenths_at_the_cursor() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    screen.act(Action::Setup(Cheat::Levels { count: 5 }));
    screen.act(Action::Learn(AbilitySlot::of::<0>()));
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

/// As filmed in the game: the words stand where the time stands that is left of a cooldown.
#[test]
fn a_key_without_the_mana_for_it_tells_so_at_the_cursor() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    screen.act(Action::Setup(Cheat::Levels { count: 5 }));
    screen.act(Action::Learn(AbilitySlot::of::<0>()));
    screen.act(Action::Setup(Cheat::SetVitals {
        target: Target::None,
        vitals: dotaoss_proto::CheatVitals::Mana(dotaoss_proto::CheatMana::of::<5>()),
    }));
    screen.hand(Gesture::Move, NOWHERE);
    expect_refused(&mut screen, "KeyQ", "Mana");
    screen.save("cursor_no_mana");
    let words = panel(screen.ui(), &[CURSOR, "NotEnoughManaLabel"]);
    let words = screen.ui().panel(words).unwrap();
    expect(
        (words.geometry.visible, words.text.as_deref()),
        Expected::contract("the words of the game", (true, Some("NO MANA"))),
    );
    let [x, y, ..] = place(screen.ui(), &[CURSOR]);
    let wanted = [NOWHERE[0] as usize + 18, NOWHERE[1] as usize];
    expect_that(
        [x, y],
        x.abs_diff(wanted[0]) <= 1 && y.abs_diff(wanted[1]) <= 2,
        "beside the cursor",
    );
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
    // Column, first row and height of the white line in the field.
    let caret = |screen: &Screen| {
        let [left, top, width, height] = [1560usize, 46, 140, 38];
        let colours = screen.colours([left, top, width, height]);
        let is_lit = |x: usize, y: usize| colours[y * width + x].iter().all(|&v| v > 230);
        let mut columns = (0..width).filter_map(|x| {
            let lit = (0..height).filter(|&y| is_lit(x, y));
            let first = lit.clone().next()?;
            (lit.count() >= 20).then_some((x, first))
        });
        let (x, first) = columns.next()?;
        let rows = (first..height).take_while(|&y| is_lit(x, y)).count();
        Some((x + left, first + top, rows))
    };
    let mut carets = vec![caret(&screen)];
    screen.click(&["shop", "SearchTextEntry"], 14);
    screen.save("shop_search_empty");
    carets.push(caret(&screen));
    type_in(&mut screen, "tread");
    screen.save("shop_search_tread");
    carets.push(caret(&screen));
    // Two pixels behind the last letter, from the eighth row above the small letters.
    expect(
        carets,
        Expected::contract(
            "a caret of 23 rows moves with the text",
            vec![None, Some((1580, 52, 23)), Some((1626, 52, 23))],
        ),
    );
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
