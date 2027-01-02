//! What the HUD shows of the state of things: the faces of items, what is not ready yet, the box of a
//! drag, and places that nobody has. The colours and the numbers were measured on build 7029.
use super::{
    duel::{Aim, Duel},
    hud_demo::{cell, find_cell, hero, item, open_shop, press, take, type_in, wait},
    hud_heroes::{
        demo_of, expect_that, fresh_demo, hero as hero_by_slug, panel, place, place_of, step_ticks,
        texts,
    },
    screen::{Screen, at},
};
use dotaoss_proto::{
    AbilityId, AbilitySlot, ActionPhase, Cheat, CheatMana, CheatVitals, ControlKind, Fixed, HeroId,
    ItemSlot, ItemView, ModifierTicks, SlotId, Target, Vec2,
};
use gemdota_engine::api::{Action, Gesture, Input};
use gemdota_present::{HostEvent, Modifiers};
use gemdota_testkit::{Expected, Install, expect};
use gemdota_ui::{Ratio, Ui};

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

fn has_panel_class(ui: &Ui, path: &[&str], class: &str) -> bool {
    let id = panel(ui, path);
    ui.panel(id)
        .expect("a panel")
        .classes
        .iter()
        .any(|c| c == class)
}

fn four_stats(screen: &Screen) -> Vec<String> {
    let mut all = texts(screen.ui(), &["stats"]);
    all.truncate(4);
    all
}

fn hero_dies_by_own_hand(slug: &str) -> (Duel, Vec<String>) {
    let mut duel = Duel::alone(hero_by_slug(slug));
    let alive = four_stats(&duel.screen);
    duel.screen.forget();
    duel.cheat(Cheat::Suicide);
    duel.ticks(50);
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "hero death is heard aloud",
    );
    (duel, alive)
}

fn with_armlet_on() -> Duel {
    let mut duel = Duel::alone(HeroId::HUSKAR);
    duel.give("item_armlet");
    duel.screen.forget();
    duel.cast("item_armlet", Aim::Nobody);
    duel.ticks(60);
    duel.expect_heard(&[("DOTA_Item.Armlet.Activate", 1)]);
    duel
}

fn razor_with_costs() -> (Screen, super::roster_sweep::AudioWatch, super::Permit) {
    let gpu = super::gpu_permit();
    let mut screen = Screen::new(super::hud_heroes::roster_pack(), [1920, 1080]);
    screen.play_demo(hero_by_slug("razor"));
    let mut audio = super::roster_sweep::AudioWatch::attach(&mut screen);
    screen.order(Action::Setup(Cheat::CreepSpawning { on: false }));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    audio.ticks(&mut screen, 2);
    screen.order(Action::Setup(Cheat::MaxAbilities));
    audio.ticks(&mut screen, 150);
    audio.forget(&mut screen);
    (screen, audio, gpu)
}

fn expect_refused_cast(
    screen: &mut Screen,
    audio: &mut super::roster_sweep::AudioWatch,
    voice_prefix: &str,
    cast_fail_event: &str,
    told_part: &str,
) {
    audio.ticks(screen, 150);
    audio.forget(screen);
    let before = screen.picture();
    let slot = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("hero")
        .observation()
        .abilities
        .iter()
        .position(|a| a.id == AbilityId::from_key("razor_plasma_field").expect("plasma field"))
        .expect("plasma field slot");
    let now = at(screen.now);
    let stamp = screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("frame")
        .presented();
    drop(screen.presenter.input(
        now,
        Input::Play(
            stamp,
            Action::Cast(AbilitySlot::new(slot as u8).expect("slot"), Target::None),
        ),
    ));
    audio.ticks(screen, 12);
    let after = screen.picture();
    let changed = before
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
        .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 12))
        .count();
    expect_that(
        changed,
        changed > 200,
        "the refusal banner appears on screen",
    );
    let written: Vec<String> = texts(screen.ui(), &[])
        .into_iter()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    expect_that(
        &written,
        written.iter().any(|t| t.contains(told_part)),
        "the HUD tells why the spell was refused",
    );
    let voice_lines = audio.heard_prefix(voice_prefix);
    let fail_events = audio.heard_event(cast_fail_event);
    expect_that(
        (
            voice_prefix,
            voice_lines,
            cast_fail_event,
            fail_events,
            audio.peak,
        ),
        voice_lines >= 1 && fail_events == 1 && audio.peak > 0.05,
        "the refusal plays Razor's voice line and the stock CastFail event aloud",
    );
}

#[test]
#[ignore = "red: GD-G09-021: the attack and armour of a dead hero are filled with zeros"]
fn a_dead_hero_keeps_its_attack_and_armour_on_the_bar() {
    let (duel, alive) = hero_dies_by_own_hand("juggernaut");
    expect(
        alive.len(),
        Expected::contract("all four stat numbers are shown while alive", 4),
    );
    expect_that(
        &alive,
        alive.iter().all(|text| text != "0"),
        "none of the four live stats is zero",
    );
    expect(
        four_stats(&duel.screen),
        Expected::contract(
            "a dead hero keeps its live attack and armour numbers",
            alive,
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-022: a dead hero is shown with no mana"]
fn a_dead_hero_keeps_its_mana_on_the_bar() {
    let (duel, _) = hero_dies_by_own_hand("jakiro");
    let bars = texts(duel.screen.ui(), &["health_mana"]);
    let empty = bars.iter().filter(|text| text.starts_with("0 /")).count();
    expect_that(&bars, bars.len() > 3, "both health and mana bars are told");
    expect(
        (empty, &bars),
        Expected::contract("only health is 0 while mana stays filled", (1, &bars)),
    );
}

#[test]
#[ignore = "red: GD-G09-023: the slots of a dead hero lose the keys that cast them"]
fn a_dead_hero_keeps_the_keys_on_its_slots() {
    let mut duel = Duel::alone(hero_by_slug("jakiro"));
    let ability_keys = |screen: &Screen| -> Vec<String> {
        texts(screen.ui(), &["abilities"])
            .into_iter()
            .filter(|text| text.len() == 1 && text.chars().all(char::is_alphabetic))
            .collect()
    };
    let alive = ability_keys(&duel.screen);
    duel.screen.forget();
    duel.cheat(Cheat::Suicide);
    duel.ticks(50);
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "hero death is heard",
    );
    expect_that(
        &alive,
        alive.len() > 3,
        "ability hotkeys are shown while alive",
    );
    expect(
        ability_keys(&duel.screen),
        Expected::contract("a dead hero keeps its ability slot hotkeys", alive),
    );
}

#[test]
#[ignore = "red: GD-G09-010: the costs of items are held against the mana that Huskar does not have"]
fn huskar_pays_for_items_with_health_and_none_of_them_turns_blue() {
    let mut duel = Duel::alone(HeroId::HUSKAR);
    duel.cheat(Cheat::Wtf { on: false });
    duel.give("item_force_staff");
    duel.ticks(10);
    duel.screen.forget();
    let hp_before = duel.read(duel.own(), |u| u.hp);
    duel.cast("item_force_staff", Aim::Own);
    duel.ticks(8);
    let hp_after = duel.read(duel.own(), |u| u.hp);
    duel.expect_heard(&[("DOTA_Item.ForceStaff.Activate", 1)]);
    expect_that(
        (hp_before, hp_after),
        hp_after < hp_before,
        "Huskar pays for Force Staff with health",
    );
    for slot in ["inventory_slot_0", "inventory_tpscroll_slot"] {
        expect(
            (
                slot,
                has_panel_class(duel.screen.ui(), &[slot], "insufficient_mana"),
            ),
            Expected::contract(
                "no item slot on Huskar gets insufficient_mana",
                (slot, false),
            ),
        );
    }
}

#[test]
#[ignore = "red: GD-G09-018: no slot is told that its owner is silenced, so nothing lies over the abilities"]
fn a_silenced_hero_sees_it_on_every_ability() {
    let mut duel = Duel::against(HeroId::ANTIMAGE, HeroId::LION, [450, 0]);
    duel.give("item_mask_of_madness");
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("item_mask_of_madness", Aim::Nobody);
    duel.ticks(20);
    duel.expect_heard(&[("DOTA_Item.MaskOfMadness.Activate", 1)]);

    // Own hero silenced: all active slots (Ability1..=Ability3) carry `silenced`.
    // Ability0 (Mana Break) is a pure passive: Silence does not disable passives (Break sets
    // `passives_disabled` below), and stock `dota_hud_ability_panel.vcss_c` paints
    // `spells_silenced_psd.vtex` unconditionally on `.silenced` with no `:not(.is_passive)` guard.
    let own_silenced = (1..4).all(|slot| {
        has_panel_class(
            duel.screen.ui(),
            &["abilities", &format!("Ability{slot}")],
            "silenced",
        )
    });

    // Inspected silenced enemy hero (Lion: all 4 slots active) carries `silenced` on every slot.
    let foe = duel.foe.expect("foe");
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Silence,
        ticks: ModifierTicks::new(150).expect("ticks"),
    });
    let select = |duel: &mut Duel, unit| {
        let now = at(duel.screen.now);
        let stamp = duel
            .screen
            .presenter
            .match_snapshot(now)
            .frame
            .expect("frame")
            .presented();
        duel.screen
            .presenter
            .input(now, Input::Select(stamp, unit))
            .expect("select unit");
        duel.ticks(10);
    };
    select(&mut duel, foe);
    let foe_silenced = (0..4).all(|slot| {
        has_panel_class(
            duel.screen.ui(),
            &["abilities", &format!("Ability{slot}")],
            "silenced",
        )
    });
    let own = duel.own();
    select(&mut duel, own);
    duel.ticks(200);

    // Muted: item slot carries `unitmuted`.
    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Mute,
        ticks: ModifierTicks::new(60).expect("ticks"),
    });
    duel.ticks(10);
    let muted = has_panel_class(duel.screen.ui(), &["inventory_slot_0"], "unitmuted");
    duel.ticks(65);

    // Hexed: active abilities `silenced` and items `unitmuted` (Hex does not break passives).
    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Hex,
        ticks: ModifierTicks::new(60).expect("ticks"),
    });
    duel.ticks(10);
    let hexed = has_panel_class(duel.screen.ui(), &["abilities", "Ability1"], "silenced")
        && has_panel_class(duel.screen.ui(), &["inventory_slot_0"], "unitmuted");
    duel.ticks(65);

    // Rooted: Blink (Ability1) carries `rooted_or_leashed`.
    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Root,
        ticks: ModifierTicks::new(60).expect("ticks"),
    });
    duel.ticks(10);
    let rooted = has_panel_class(
        duel.screen.ui(),
        &["abilities", "Ability1"],
        "rooted_or_leashed",
    );
    duel.ticks(65);

    // Broken: Mana Break (Ability0, breakable passive) carries `passives_disabled`.
    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Break,
        ticks: ModifierTicks::new(60).expect("ticks"),
    });
    duel.ticks(10);
    let broken = has_panel_class(
        duel.screen.ui(),
        &["abilities", "Ability0"],
        "passives_disabled",
    );
    drop(duel);

    // Disarmed: attack-modifier ability (Huskar's Burning Spear, Ability1) carries `disarmed`.
    let mut huskar = Duel::alone(HeroId::HUSKAR);
    let huskar_id = huskar.own();
    huskar.cheat(Cheat::Control {
        target: Target::Unit(huskar_id),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(60).expect("ticks"),
    });
    huskar.ticks(10);
    let disarmed = has_panel_class(huskar.screen.ui(), &["abilities", "Ability1"], "disarmed");

    expect(
        [
            ("own_silenced", own_silenced),
            ("foe_silenced", foe_silenced),
            ("muted", muted),
            ("hexed", hexed),
            ("rooted", rooted),
            ("disarmed", disarmed),
            ("broken", broken),
        ],
        Expected::contract(
            "ability and item slots carry stock state classes for silenced, muted, hexed, rooted, disarmed, and broken",
            [
                ("own_silenced", true),
                ("foe_silenced", true),
                ("muted", true),
                ("hexed", true),
                ("rooted", true),
                ("disarmed", true),
                ("broken", true),
            ],
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-019: the slots are always told that an ability costs no health"]
fn an_ability_that_costs_health_says_how_much() {
    let mut duel = Duel::alone(HeroId::HUSKAR);
    duel.cheat(Cheat::Wtf { on: false });
    let whole = duel.read(duel.own(), |u| u.hp);
    let told = texts(duel.screen.ui(), &["abilities", "Ability0"]);
    duel.screen.forget();
    duel.cast("huskar_inner_fire", Aim::Nobody);
    let mut heard = 0;
    for _ in 0..30 {
        duel.ticks(1);
        heard = duel.screen.heard("Hero_Huskar.Inner_Fire.Cast");
        if heard > 0 {
            break;
        }
    }
    let paid = whole.saturating_sub(duel.read(duel.own(), |u| u.hp));
    expect(
        (heard, duel.screen.peak() > 0.05),
        Expected::contract("Inner Fire is heard once", (1, true)),
    );
    expect_that(paid, paid > 50, "Huskar pays over 50 health for Inner Fire");
    let is_told = told
        .iter()
        .filter_map(|text| text.parse::<i32>().ok())
        .any(|cost| (cost - paid).abs() < 20);
    expect_that(
        (paid, &told),
        is_told,
        "Ability0 displays the health cost paid for Inner Fire",
    );
}

#[test]
#[ignore = "red: GD-G09-020: no slot of the bag is told that its item is locked from combining"]
fn an_item_that_is_locked_from_combining_wears_a_lock() {
    let mut duel = Duel::alone(HeroId::JUGGERNAUT);
    duel.give("item_branches");
    duel.ticks(20);
    let [x, y, width, _] = place(duel.screen.ui(), &["inventory_slot_0", "AbilityButton"]);
    let corner = [x + width - 20, y + 2, 18, 18];
    let before_lock = duel.screen.colours(corner);
    duel.screen
        .order(Action::LockCombining(ItemSlot::of::<0>(), true));
    duel.ticks(20);
    let locked = duel.read(duel.own(), |u| {
        u.items.iter().flatten().next().and_then(ItemView::locked)
    });
    expect(
        locked,
        Expected::contract(
            "the server marks the Iron Branch locked from combining",
            Some(true),
        ),
    );
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "match audio is heard",
    );
    let lock_class = has_panel_class(duel.screen.ui(), &["inventory_slot_0"], "combine_locked");
    let lock_painted = duel.screen.colours(corner) != before_lock;
    let mut branch = duel.read(duel.own(), |u| u.items[0].expect("Iron Branch in slot 0"));
    drop(duel);

    // Part 2: An item marked to be sold away from the shop (`ItemView::selling() == Some(true)`)
    // carries `mark_for_sell` and reveals `#MarkForSellOverlay` on its inventory slot.
    branch.set_locked(Some(false));
    branch.set_selling(Some(true));
    let mut stage = super::sounds::places::Stage::open();
    let own_id = stage.hero.id;
    let own_unit = stage
        .view()
        .units
        .iter_mut()
        .find(|u| u.id == own_id)
        .expect("own hero on stage");
    own_unit.items[0] = Some(branch);
    stage.raised([], 3);
    let sell_ui = stage.ear.client.active_ui().expect("match UI");
    let sell_class = has_panel_class(sell_ui, &["inventory_slot_0"], "mark_for_sell");
    let sell_overlay_visible = sell_ui
        .resolve(panel(sell_ui, &["inventory_slot_0"]), "MarkForSellOverlay")
        .ok()
        .and_then(|id| sell_ui.panel(id).ok())
        .is_some_and(|p| p.geometry.visible);

    expect(
        (lock_class, lock_painted, sell_class, sell_overlay_visible),
        Expected::contract(
            "combine-locked and mark-for-sell items wear combine_locked and mark_for_sell overlays",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-026: the one charge that the match counts for a branch is written on it"]
fn an_iron_branch_wears_no_number() {
    let mut duel = Duel::alone(HeroId::JUGGERNAUT);
    open_shop(&mut duel.screen, "GridBasicsTab");
    duel.screen.forget();
    for key in ["item_branches", "item_magic_stick"] {
        take(&mut duel.screen, key, None);
    }
    duel.ticks(15);
    duel.expect_heard(&[("General.Buy", 2)]);
    expect(
        has_panel_class(duel.screen.ui(), &["inventory_slot_1"], "show_item_charges"),
        Expected::contract("Magic Stick shows its charges badge", true),
    );
    expect(
        has_panel_class(duel.screen.ui(), &["inventory_slot_0"], "show_item_charges"),
        Expected::contract("Iron Branch hides show_item_charges", false),
    );
}

#[test]
#[ignore = "red: GD-G09-027: no slot is told that its ability is being cast"]
fn an_ability_turns_green_while_it_is_being_cast() {
    let mut duel = Duel::alone(hero_by_slug("jakiro"));
    let button = place(
        duel.screen.ui(),
        &["abilities", "Ability1", "AbilityButton"],
    );
    let before = mean(&duel.screen.colours(button));
    duel.screen.forget();
    duel.cast("jakiro_ice_path", Aim::Ground([600, 0]));
    let mut greenest = 0.0f32;
    let mut saw_phase_class = false;
    for _ in 0..30 {
        duel.ticks(1);
        let phase = duel.read(duel.own(), |u| u.action.map(|a| a.phase));
        if phase == Some(ActionPhase::CastPoint) {
            saw_phase_class |= has_panel_class(
                duel.screen.ui(),
                &["abilities", "Ability1"],
                "ability_phase",
            );
            let [red, green, _] = mean(&duel.screen.colours(button));
            greenest = greenest.max((green - red).max(0.0));
        }
    }
    duel.expect_heard(&[("Hero_Jakiro.IcePath.Cast", 1)]);
    let plain = (before[1] - before[0]).max(0.0);
    expect_that(
        (saw_phase_class, greenest, plain),
        saw_phase_class && greenest > plain + 15.0,
        "Ability1 carries ability_phase and tints green during its cast point",
    );
}

#[test]
#[ignore = "red: GD-G09-040: an ability that is switched on is told to be chosen, and wears no green frame"]
fn an_ability_that_is_switched_on_wears_a_green_frame() {
    let mut duel = Duel::alone(HeroId::PUDGE);
    duel.screen.forget();
    duel.cast("pudge_rot", Aim::Nobody);
    let mut cloud = 0u32;
    for _ in 0..30 {
        duel.ticks(1);
        cloud = cloud.max(duel.screen.drawn("pudge_rot"));
    }
    expect_that(cloud, cloud > 10, "Rot particles are drawn");
    duel.expect_heard(&[("Hero_Pudge.Rot", 1)]);
    let toggled_class = has_panel_class(
        duel.screen.ui(),
        &["abilities", "Ability1"],
        "toggle_enabled",
    );
    let [x, y, width, _] = place(
        duel.screen.ui(),
        &["abilities", "Ability1", "AbilityStatusOverlay"],
    );
    let [red, green, blue] = mean(&duel.screen.colours([x + width / 4, y, width / 2, 2]));
    let is_green = green > red + 30.0 && green > blue + 30.0;
    expect_that(
        (toggled_class, [red, green, blue]),
        toggled_class && is_green,
        "active Rot carries toggle_enabled and renders a green status frame",
    );
}

#[test]
#[ignore = "red: GD-G09-041: the steps in which the strength of an Armlet grows are shown as stacks"]
fn an_armlet_at_work_wears_no_number() {
    let duel = with_armlet_on();
    expect(
        texts(duel.screen.ui(), &["buffs"]),
        Expected::contract(
            "active Armlet buff shows no stack counter",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-042: what an Armlet drains is left out of the regeneration on the bar"]
fn an_armlet_at_work_is_seen_to_drain() {
    let mut duel = with_armlet_on();
    let before = duel.read(duel.own(), |u| u.hp);
    duel.ticks(30);
    let after = duel.read(duel.own(), |u| u.hp);
    expect_that(
        (before, after),
        after < before,
        "Armlet drains health while active",
    );
    let bars = texts(duel.screen.ui(), &["health_mana"]);
    expect_that(
        &bars,
        bars.iter().any(|text| text.starts_with('-')),
        "health bar regeneration reflects the net Armlet drain with a minus sign",
    );
}

#[test]
#[ignore = "red: GD-G15-019: an effect that ends goes before those that last, and they all move"]
fn a_new_effect_leaves_the_others_where_they_are_in_the_bar() {
    let mut duel = Duel::against(hero_by_slug("omniknight"), HeroId::AXE, [400, 0]);
    duel.give("item_assault");
    duel.ticks(15);
    let buff_images = |ui: &Ui| -> Vec<Option<gemdota_ui::Image>> {
        let host = panel(ui, &["buffs"]);
        ui.descendants(host)
            .expect("buffs")
            .iter()
            .filter(|row| row.kind == "DOTABuff" && row.geometry.visible)
            .map(|row| {
                ui.resolve(row.id, "BuffImage")
                    .ok()
                    .and_then(|img| ui.panel(img).ok())
                    .and_then(|p| p.image.clone())
            })
            .collect()
    };
    let before = buff_images(duel.screen.ui());
    expect_that(
        &before,
        !before.is_empty(),
        "Assault Cuirass aura icon is in the buff bar",
    );
    duel.screen.forget();
    duel.cast("omniknight_martyr", Aim::Own);
    duel.ticks(30);
    duel.expect_heard(&[("Hero_Omniknight.Repel", 1)]);
    duel.expect_drawn("omniknight_heavenly_grace_buff", 1);
    let after = buff_images(duel.screen.ui());
    expect_that(
        (before.len(), after.len(), after.first() == before.first()),
        after.len() > before.len() && after.first() == before.first(),
        "a newly applied timed buff appends after the existing aura icon rather than shifting it",
    );
}

#[test]
#[ignore = "red: GD-G17-020: a spell that silence refuses is refused without a word and with the plain sound"]
fn a_silenced_hero_is_told_and_heard_why_a_spell_is_refused() {
    use dotaoss_proto::{RejectReason, ServerMsg};

    // Exhaustive contract table over every RejectReason variant (no wildcard arm so a new reason
    // cannot be added without declaring its sound and HUD text expectation).
    const ALL_REASONS: [RejectReason; 44] = [
        RejectReason::HeroDead,
        RejectReason::UnknownTarget,
        RejectReason::WrongTargetKind,
        RejectReason::OnCooldown,
        RejectReason::NotEnoughMana,
        RejectReason::NotEnoughGold,
        RejectReason::EmptySlot,
        RejectReason::NotCastable,
        RejectReason::NotLearned,
        RejectReason::NoCharges,
        RejectReason::NotReady,
        RejectReason::NotYourUnit,
        RejectReason::UnknownItem,
        RejectReason::NotAtShop,
        RejectReason::InventoryFull,
        RejectReason::Disabled,
        RejectReason::NotYourItem,
        RejectReason::ClosedGround,
        RejectReason::NotInBag,
        RejectReason::NoCheats,
        RejectReason::BadCheat,
        RejectReason::OutOfStock,
        RejectReason::CannotLearn,
        RejectReason::Unsellable,
        RejectReason::NotAdmitted,
        RejectReason::SeatHeld,
        RejectReason::QueueFull,
        RejectReason::NotDisassemblable,
        RejectReason::CannotLockCombining,
        RejectReason::HoldsRune,
        RejectReason::ItemRestricted,
        RejectReason::NothingToBuy,
        RejectReason::HeroAlive,
        RejectReason::NotAHero,
        RejectReason::BadVersion,
        RejectReason::VersionNotAllowed,
        RejectReason::NoScanCharge,
        RejectReason::NeutralItemsDisabled,
        RejectReason::NeutralTierLocked,
        RejectReason::NotEnoughMadstone,
        RejectReason::InvalidNeutralChoice,
        RejectReason::NoUpgradeToChoose,
        RejectReason::InvalidUpgradeOption,
        RejectReason::Silenced,
    ];
    let expectation = |reason: RejectReason| -> Option<(&'static str, &'static str)> {
        match reason {
            RejectReason::HeroDead => Some(("General.Dead", "dead")),
            RejectReason::UnknownTarget => Some(("General.Cancel", "target")),
            RejectReason::WrongTargetKind => Some(("General.Cancel", "target")),
            RejectReason::OnCooldown => Some(("General.CastFail_AbilityInCooldown", "recharging")),
            RejectReason::NotEnoughMana => Some(("General.CastFail_NoMana", "mana")),
            RejectReason::NotEnoughGold => Some(("General.NoGold", "gold")),
            RejectReason::EmptySlot => Some(("General.Cancel", "active")),
            RejectReason::NotCastable => Some(("General.Cancel", "active")),
            RejectReason::NotLearned => Some(("General.CastFail_AbilityNotLearned", "learned")),
            RejectReason::NoCharges => Some(("General.CastFail_NoCharges", "charge")),
            RejectReason::Disabled => Some(("General.CastFail_Silenced", "act")),
            RejectReason::NotYourUnit => Some(("General.Cancel", "act")),
            RejectReason::NotAtShop => Some(("General.SecretShopNotInRange", "shop")),
            RejectReason::InventoryFull => Some(("General.Cancel", "full")),
            RejectReason::NotYourItem | RejectReason::Unsellable => {
                Some(("General.Cancel", "sold"))
            }
            RejectReason::ClosedGround => Some(("General.InvalidTarget_OutOfRange", "location")),
            RejectReason::NotInBag => Some(("General.Cancel", "inventory")),
            RejectReason::OutOfStock => Some(("General.Cancel", "stock")),
            RejectReason::CannotLearn => Some(("General.CastFail_AbilityNotLearned", "point")),
            RejectReason::QueueFull => Some(("General.Cancel", "queue")),
            RejectReason::CannotLockCombining => Some(("General.CastFail_CantLockCombine", "")),
            RejectReason::HoldsRune => Some(("General.Cancel", "drop")),
            RejectReason::NoScanCharge => Some(("General.CastFail_NoCharges", "recharging")),
            RejectReason::Silenced => Some(("General.CastFail_Silenced", "silenced")),
            RejectReason::NotReady
            | RejectReason::UnknownItem
            | RejectReason::NoCheats
            | RejectReason::BadCheat
            | RejectReason::NotAdmitted
            | RejectReason::SeatHeld
            | RejectReason::NotDisassemblable
            | RejectReason::ItemRestricted
            | RejectReason::NothingToBuy
            | RejectReason::HeroAlive
            | RejectReason::NotAHero
            | RejectReason::BadVersion
            | RejectReason::VersionNotAllowed
            | RejectReason::NeutralItemsDisabled
            | RejectReason::NeutralTierLocked
            | RejectReason::NotEnoughMadstone
            | RejectReason::InvalidNeutralChoice
            | RejectReason::NoUpgradeToChoose
            | RejectReason::InvalidUpgradeOption => None,
        }
    };

    // Part 1: Live silenced Queen of Pain cast.
    let mut duel = Duel::alone(HeroId::QUEEN_OF_PAIN);
    duel.screen.forget();
    duel.cheat(Cheat::Control {
        target: Target::None,
        control: ControlKind::Silence,
        ticks: ModifierTicks::new(150).expect("ticks"),
    });
    duel.ticks(30);
    duel.expect_drawn("generic_silenced", 1);
    duel.screen.forget();
    press_key(&mut duel.screen, "KeyE", 12);
    let told = texts(duel.screen.ui(), &[]);
    let is_told = told.iter().any(|text| text.contains("ilenced"));
    let heard = duel.screen.heard("General.CastFail_Silenced");
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "refusal is heard aloud",
    );
    drop(duel);

    // Part 2: Verify every HUD-facing RejectReason via OrderRejected on a live network Client.
    let (mut ear, _) = super::sounds::ear::Ear::in_quiet();
    let mut table_failures = Vec::new();
    for (idx, reason) in ALL_REASONS.into_iter().enumerate() {
        let Some((want_sound, want_word)) = expectation(reason) else {
            continue;
        };
        ear.forget();
        let now = ear.now();
        ear.client
            .on_server_msg(
                now,
                ServerMsg::OrderRejected {
                    seq: (idx as u32) + 100,
                    reason,
                },
            )
            .expect("deliver OrderRejected");
        ear.frames(3);
        let got_sound = super::sounds::ear::times(&ear.heard, want_sound);
        let error_msg = ear
            .client
            .active_ui()
            .and_then(|ui| {
                let panel = ui.resolve(ui.root(), "ErrorMessages").ok()?;
                let shown = ui.panel(panel).ok()?;
                let on = shown.classes.iter().any(|c| c == "ShowErrorMsg");
                let label = ui.resolve(panel, "ErrorMsg").ok()?;
                let text = ui.panel(label).ok()?.text.as_deref()?.to_ascii_lowercase();
                on.then_some(text)
            })
            .unwrap_or_default();
        let has_word = want_word.is_empty() || error_msg.contains(want_word);
        if got_sound != 1 || !has_word {
            table_failures.push(format!(
                "{reason:?}: sound {want_sound}={got_sound}, word {want_word:?} in {error_msg:?}"
            ));
        }
    }
    expect(
        (is_told, heard, table_failures),
        Expected::contract(
            "a silenced cast and every HUD-facing RejectReason play their stock CastFail sound and error text",
            (true, 1, Vec::<String>::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-046: nothing flashes over a spell whose cooldown has just ended"]
fn a_spell_shines_as_its_cooldown_ends() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::QUEEN_OF_PAIN);
    screen.order(Action::Setup(Cheat::CreepSpawning { on: false }));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    step_ticks(&mut screen, 2);
    screen.order(Action::Setup(Cheat::MaxAbilities));
    step_ticks(&mut screen, 20);
    screen.forget();
    let scream_idx = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("hero")
        .observation()
        .abilities
        .iter()
        .position(|a| a.id == AbilityId::from_key("queenofpain_scream_of_pain").expect("scream"))
        .expect("scream slot");
    let button = place(
        screen.ui(),
        &[
            "abilities",
            &format!("Ability{scream_idx}"),
            "AbilityButton",
        ],
    );
    screen.order(Action::Cast(
        AbilitySlot::new(scream_idx as u8).expect("slot"),
        Target::None,
    ));
    let is_cooling = |screen: &Screen| {
        screen
            .presenter
            .match_snapshot(at(screen.now))
            .frame
            .expect("frame")
            .hero(SlotId::of::<0>())
            .expect("hero")
            .observation()
            .abilities[scream_idx]
            .cooldown()
            .is_some()
    };
    step_ticks(&mut screen, 10);
    expect(
        is_cooling(&screen),
        Expected::contract("Scream of Pain enters cooldown", true),
    );
    for _ in 0..600 {
        if !is_cooling(&screen) {
            break;
        }
        step_ticks(&mut screen, 1);
    }
    let mut most_white = 0.0f32;
    let mut saw_shine_class = false;
    let slot_name = format!("Ability{scream_idx}");
    for _ in 0..20 {
        saw_shine_class |= has_panel_class(screen.ui(), &["abilities", &slot_name], "do_shine");
        let colours = screen.colours(button);
        let white = colours
            .iter()
            .filter(|c| c.iter().all(|&part| part > 235))
            .count() as f32
            / colours.len().max(1) as f32;
        most_white = most_white.max(white);
        step_ticks(&mut screen, 1);
    }
    expect(
        (
            screen.heard("Hero_QueenOfPain.ScreamOfPain"),
            screen.peak() > 0.05,
        ),
        Expected::contract("Scream of Pain was heard once", (1, true)),
    );
    expect_that(
        (saw_shine_class, most_white),
        saw_shine_class && most_white > 0.1,
        "Ability2 gets do_shine and flashes white as its cooldown finishes",
    );
}

#[test]
fn a_spell_that_is_not_ready_is_refused_on_the_screen_and_aloud() {
    let (mut screen, mut audio, _gpu) = razor_with_costs();
    let slot = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("hero")
        .observation()
        .abilities
        .iter()
        .position(|a| a.id == AbilityId::from_key("razor_plasma_field").expect("plasma"))
        .expect("slot");
    screen.order(Action::Cast(
        AbilitySlot::new(slot as u8).expect("slot"),
        Target::None,
    ));
    expect_refused_cast(
        &mut screen,
        &mut audio,
        "razor_raz_notyet_",
        "General.CastFail_AbilityInCooldown",
        "recharging",
    );
}

#[test]
fn a_spell_without_mana_is_refused_on_the_screen_and_aloud() {
    let (mut screen, mut audio, _gpu) = razor_with_costs();
    let vitals = CheatVitals::Mana(CheatMana::new(0).expect("no mana"));
    screen.order(Action::Setup(Cheat::SetVitals {
        target: Target::None,
        vitals,
    }));
    expect_refused_cast(
        &mut screen,
        &mut audio,
        "razor_raz_nomana_",
        "General.CastFail_NoMana",
        "mana",
    );
}

#[test]
#[ignore = "red: GD-G24-022: a pause leaves all the colour in the world"]
fn a_paused_world_loses_its_colour() {
    let mut duel = Duel::alone(HeroId::VENOMANCER);
    duel.ticks(20);
    let saturation = |screen: &Screen| -> i32 {
        let colours = screen.colours([1290, 90, 550, 600]);
        let sum: i32 = colours
            .iter()
            .map(|&[r, g, b]| {
                let most = i32::from(r.max(g).max(b));
                let least = i32::from(r.min(g).min(b));
                100 * (most - least) / most.max(1)
            })
            .sum();
        sum / colours.len().max(1) as i32
    };
    let running = saturation(&duel.screen);
    press_key(&mut duel.screen, "F9", 20);
    let paused = duel
        .screen
        .presenter
        .match_snapshot(at(duel.screen.now))
        .pause
        .is_some();
    expect(paused, Expected::contract("F9 pauses the match", true));
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "match audio was heard",
    );
    let paused_sat = saturation(&duel.screen);
    expect_that(
        (running, paused_sat),
        100 * paused_sat < 80 * running,
        "pausing the match desaturates the world by more than 20%",
    );
}

/// Both a charge-based ability and a charge-restoring item sweep their radial charge-restore border
/// clockwise as the next charge refills.
#[test]
fn a_recharging_ability_and_item_sweep_their_charge_ring() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::SNIPER);
    screen.order(Action::Setup(Cheat::CreepSpawning { on: false }));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    step_ticks(&mut screen, 2);
    screen.order(Action::Setup(Cheat::MaxAbilities));
    screen.order(Action::Setup(Cheat::Item {
        item: item("item_holy_locket"),
    }));
    step_ticks(&mut screen, 10);

    let own = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .expect("frame")
        .hero(SlotId::of::<0>())
        .expect("hero")
        .observation()
        .clone();
    let shrapnel_idx = own
        .abilities
        .iter()
        .position(|a| a.id == AbilityId::from_key("sniper_shrapnel").expect("shrapnel"))
        .expect("shrapnel slot");
    screen.order(Action::Cast(
        AbilitySlot::new(shrapnel_idx as u8).expect("slot"),
        Target::Pos(own.pos + Vec2::from_ints(350, 0)),
    ));
    let sweep_of = |screen: &Screen, path: &[&str]| -> Option<i32> {
        let id = panel(screen.ui(), path);
        screen
            .ui()
            .draw_list()
            .quads()
            .iter()
            .filter(|q| q.panel == id)
            .find_map(|q| q.radial_clip.map(|c| c.sweep_turn))
    };
    let ability_path = [
        format!("Ability{shrapnel_idx}"),
        "AbilityChargesBorder".into(),
    ];
    step_ticks(&mut screen, 45);
    let early_ability = sweep_of(&screen, &["abilities", &ability_path[0], &ability_path[1]]);
    let early_item = sweep_of(&screen, &["inventory_slot_0", "ItemChargesBorder"]);
    step_ticks(&mut screen, 90);
    let later_ability = sweep_of(&screen, &["abilities", &ability_path[0], &ability_path[1]]);
    let later_item = sweep_of(&screen, &["inventory_slot_0", "ItemChargesBorder"]);
    expect_that(
        (early_ability, later_ability, early_item, later_item),
        early_ability.is_some()
            && later_ability > early_ability
            && early_item.is_some()
            && later_item > early_item,
        "recharging Shrapnel and Holy Locket both advance their clockwise radial charge rings",
    );
}
