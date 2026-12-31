//! Each setting that the window offers, changed there with the mouse: what a player sees or does
//! before and after. A setting that would change nothing must not be offered.
use super::{
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    hud_demo::wait,
    hud_heroes::{expect_that, place_of},
    screen::{Screen, at},
    squads::{
        BARE, CTRL, call_double, call_treants, demo_of, distance, give, hand, looked_at, named,
        own_hero, tap, units,
    },
};
use dotaoss_proto::{
    Audience, Cheat, CreepSide, DamageKind, EntityId, HeroId, Target, UnitKind, UnitView, Vec2,
};
use gemdota_engine::api::{Action, AllyClick, Gesture, Input, Perspective, Phase};
use gemdota_feed::{LocalConfig, Match};
use gemdota_present::{Modifiers, api::HostCommand};
use gemdota_scratch::Scratch;
use gemdota_testkit::{Client, Expected, Server, expect};
use gemdota_ui::{
    PanelId,
    hud::{FloaterKind, PlateKind},
    menu::{Field, FieldKind},
};
use std::{collections::BTreeSet, fmt::Debug};

const ALT: Modifiers = Modifiers {
    ctrl: false,
    alt: true,
    shift: false,
};

/// What is done to a setting in the window.
#[derive(Clone, Copy, Debug)]
pub(super) enum To {
    /// A press on a box to tick.
    Toggled,
    /// A press on the choice with this value.
    Choice(&'static str),
    /// A press on a slider, so many hundredths of the way.
    Slid(i32),
    /// The option of a list with this name.
    Option(&'static str),
}

/// A setting with what is done to it.
pub(super) type Change = (&'static str, To);

/// All that the tests below change, by the test.
const MATCH_SETTINGS: [&[&str]; 9] = [
    &CAMERA, &CASTS, &ORDERS, &HANDS, &MINIMAP, &HUD, &MAIN_MAP, &DEVICES, &SOUND,
];
const CAMERA: [&str; 5] = [
    "dota_camera_edgemove",
    "dota_camera_disable_zoom",
    "dota_camera_hold_select_to_follow",
    "dota_camera_speed",
    "dota_reset_camera_on_spawn",
];
const CASTS: [&str; 7] = [
    "DefaultAbilityQuickcastCheckBox",
    "DefaultItemQuickcastCheckBox",
    "dota_quickcast_onkeydown",
    "dota_ability_quick_cast",
    "dota_item_double_tap_self_cast",
    "dota_smart_doubletap",
    "dota_ability_self_cast_timeout",
];
const ORDERS: [&str; 8] = [
    "dota_settings_quick_move",
    "dota_settings_quick_target_attack",
    "cl_dota_alt_unit_movetodirection",
    "dota_force_right_click_attack",
    "dota_player_teleport_requires_halt",
    "dota_player_channels_require_stop",
    "dota_continue_click_movement_after_cast_cancel",
    "dota_player_interaction_channels_require_stop",
];
pub(super) const HANDS: [&str; 3] = [
    "dota_player_multipler_orders",
    "dota_selection_groups",
    "dota_player_add_summoned_to_selection",
];
const MINIMAP: [&str; 6] = [
    "dota_minimap_position_option",
    "dota_hud_extra_large_minimap",
    "dota_minimap_hero_size",
    "dota_minimap_misclick_time",
    "dota_minimap_primary_option",
    "dota_minimap_secondary_option",
];
const HUD: [&str; 3] = [
    "dota_hud_colorblind",
    "dota_hud_disable_damage_numbers",
    "dota_shop_search_autofocus",
];
const MAIN_MAP: [&str; 4] = [
    "dota_minimap_background_option",
    "dota_alt_shows_tower_attack_range",
    "dota_alt_shows_neutral_spawn_boxes",
    "dota_courier_autodeliver",
];
const DEVICES: [&str; 4] = [
    "AutoCursorScaleButton",
    "cl_cursor_scale",
    "DisplayModeDropDown",
    "VSyncToggle",
];
const SOUND: [&str; 6] = [
    "volume",
    "snd_gamevolume",
    "snd_musicvolume",
    "snd_gamevoicevolume",
    "dota_speech_level",
    "chat_sound",
];

pub(super) fn field(screen: &Screen, name: &str) -> Field {
    let shown = screen.presenter.client().shown_settings().into_iter();
    let mut named = shown.filter(|field| field.name == name);
    named
        .next()
        .unwrap_or_else(|| panic!("{name} is not offered"))
}

/// Opens the part of the window that has the panel and turns the wheel until it is to be seen.
pub(super) fn bring(screen: &mut Screen, id: PanelId) {
    let ui = screen.ui();
    let parents = std::iter::successors(Some(id), |&id| ui.panel(id).unwrap().parent);
    let mut rows = parents.map(|id| ui.panel(id).unwrap());
    let section = rows.find(|row| {
        row.classes
            .iter()
            .any(|class| class == "SettingsSectionContainer")
    });
    let section = section.and_then(|row| row.name.clone()).expect("a section");
    let opened = screen.presenter.select_settings_section(&section);
    expect(
        opened.unwrap(),
        Expected::contract("the section opens", true),
    );
    wait(screen, 3);
    for _ in 0..200 {
        let geometry = &screen.ui().panel(id).unwrap().geometry;
        let (panel, seen) = (geometry.bounds(), geometry.clip);
        let [top, bottom] = [panel.origin[1], panel.origin[1] + panel.size[1]];
        if top >= seen.origin[1] && bottom <= seen.origin[1] + seen.size[1] {
            return;
        }
        screen.wheel(if top < seen.origin[1] { 1 } else { -1 });
        wait(screen, 1);
    }
    panic!("the wheel never brings a setting of {section} into view");
}

pub(super) fn press_at(screen: &mut Screen, pixel: [u32; 2]) {
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, pixel);
        screen.settle();
    }
}

/// Changes settings in the window, as a player does: with the mouse, one after the other.
pub(super) fn change(screen: &mut Screen, changes: &[Change]) {
    screen.presenter.open_settings(true);
    wait(screen, 25);
    for &(name, to) in changes {
        let field = field(screen, name);
        let is_choice = |(_, value): &&(PanelId, String)| matches!(to, To::Choice(v) if v == value);
        let pressed = match (&field.kind, to) {
            (FieldKind::Choice(choices), To::Choice(value)) => {
                let choice = choices.iter().find(is_choice);
                choice.unwrap_or_else(|| panic!("{name} has no {value}")).0
            }
            (FieldKind::Slider { .. }, To::Slid(_)) => screen
                .ui()
                .resolve(field.panel, "Slider")
                .expect("the bar of a slider"),
            (FieldKind::Check, To::Toggled) | (FieldKind::DropDown, To::Option(_)) => field.panel,
            (kind, to) => panic!("{name} is a {kind:?}, and cannot be {to:?}"),
        };
        bring(screen, field.panel);
        let [x, y, width, height] = place_of(screen.ui(), pressed);
        let across = match to {
            To::Slid(share) => (width - 1) * share as usize / 100,
            To::Option(_) => width / 2,
            _ => 12,
        };
        press_at(screen, [(x + across) as u32, (y + height / 2) as u32]);
        if let To::Choice(_) = to {
            let is_chosen = screen.ui().panel(pressed).unwrap().state.selected;
            expect(
                (name, is_chosen),
                Expected::contract("the choice is taken", (name, true)),
            );
        }
        if let To::Option(option) = to {
            wait(screen, 10);
            let ui = screen.ui();
            let options = ui.dropdown_options(field.panel).unwrap().iter();
            let mut named =
                options.filter(|&&id| ui.panel(id).unwrap().name.as_deref() == Some(option));
            let [x, y, _, height] = place_of(ui, *named.next().expect("an option"));
            press_at(screen, [(x + 12) as u32, (y + height / 2) as u32]);
        }
    }
    screen.presenter.open_settings(false);
    wait(screen, 25);
}

/// What `look` sees with the settings as they come, and with a setting changed. The setting is put
/// back at the end, which must bring back what was seen at first.
fn expect_change<T: Debug + PartialEq>(
    screen: &mut Screen,
    name: &'static str,
    [there, back]: [To; 2],
    look: impl Fn(&mut Screen) -> T,
    [usual, changed]: [T; 2],
) {
    let first = look(screen);
    change(screen, &[(name, there)]);
    let second = look(screen);
    change(screen, &[(name, back)]);
    let third = look(screen);
    let wanted = format!("{:?}", (name, &usual, &changed, &usual));
    expect(
        format!("{:?}", (name, first, second, third)),
        Expected::contract("as it comes, changed, and put back", wanted),
    );
}

fn expect_toggle<T: Debug + PartialEq>(
    screen: &mut Screen,
    name: &'static str,
    look: impl Fn(&mut Screen) -> T,
    seen: [T; 2],
) {
    expect_change(screen, name, [To::Toggled; 2], look, seen);
}

pub(super) fn hero(screen: &Screen) -> UnitView {
    let own = own_hero(screen);
    let hero = units(screen).into_iter().find(|unit| unit.id == own);
    hero.expect("the hero is there")
}

pub(super) fn beside(place: Vec2, [x, y]: [i32; 2]) -> Vec2 {
    Vec2::from_ints(place.x.to_int() + x, place.y.to_int() + y)
}

/// The pixel of a place on the ground, or of the middle of a unit that stands there.
pub(super) fn pixel(screen: &Screen, place: Vec2, above: i64) -> [u32; 2] {
    let client = screen.presenter.client();
    let pixel = client.pixel_of(at(screen.now), place, above);
    pixel.expect("the place is on the screen")
}

/// Stops the hero, has it whole again, and puts the camera over it.
pub(super) fn begin_again(screen: &mut Screen) {
    tap(screen, "Escape", BARE);
    if screen.presenter.settings_open() {
        screen.presenter.open_settings(false);
        wait(screen, 25);
    }
    tap(screen, "F1", BARE);
    screen.order(Action::Stop);
    screen.order(Action::Setup(Cheat::Refresh));
    wait(screen, 20);
    let now = at(screen.now);
    screen.presenter.center_on_hero(now);
    wait(screen, 10);
}

/// The hero is struck until it falls.
fn fell(screen: &mut Screen) {
    let own = own_hero(screen);
    let target = Target::None;
    let lives = |screen: &Screen| {
        units(screen)
            .iter()
            .any(|unit| unit.id == own && unit.hp > 0)
    };
    while lives(screen) {
        let (amount, kind) = (dotaoss_proto::CheatDamage::of::<1000>(), DamageKind::Pure);
        screen.order(Action::Cheat(Cheat::Damage {
            target,
            amount,
            kind,
        }));
        wait(screen, 15);
    }
}

/// How far the camera goes while the pointer or a key asks it to for a third of a second.
fn camera_way(screen: &mut Screen, ask: impl Fn(&mut Screen, bool)) -> i64 {
    begin_again(screen);
    let from = looked_at(screen);
    ask(screen, true);
    wait(screen, 20);
    ask(screen, false);
    let way = distance(looked_at(screen), from);
    wait(screen, 5);
    way
}

pub(super) const SQUAD_SIZE: [u32; 2] = [1920, 1080];
pub(super) const MIDDLE: [u32; 2] = [960, 540];

#[test]
fn the_settings_of_the_camera_change_how_it_moves() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    let at_the_edge = |screen: &mut Screen| {
        let way = camera_way(screen, |screen, is_there| {
            let left = [0, SQUAD_SIZE[1] / 2];
            screen.hand(Gesture::Move, if is_there { left } else { MIDDLE });
        });
        way > 200
    };
    expect_toggle(&mut screen, CAMERA[0], at_the_edge, [true, false]);

    let zooms = |screen: &mut Screen| {
        begin_again(screen);
        screen.hand(Gesture::Move, MIDDLE);
        let before = screen.presenter.camera().distance();
        screen.wheel(2);
        wait(screen, 5);
        let after = screen.presenter.camera().distance();
        screen.wheel(-2);
        wait(screen, 5);
        before != after
    };
    expect_toggle(&mut screen, CAMERA[1], zooms, [true, false]);

    // The key of the hero is held while the hero walks away, and let go of again.
    let follows = |screen: &mut Screen| {
        begin_again(screen);
        let from = hero(screen).pos;
        let middle = pixel(screen, from, 0);
        let is_in_the_middle = |screen: &Screen| {
            let place = pixel(screen, hero(screen).pos, 0);
            place[0].abs_diff(middle[0]) < 80
        };
        screen.order(Action::Move(beside(from, [-500, 0])));
        screen.key("F1", BARE, true);
        wait(screen, 90);
        let is_followed = is_in_the_middle(screen);
        screen.key("F1", BARE, false);
        screen.order(Action::Move(from));
        wait(screen, 90);
        (is_followed, is_in_the_middle(screen))
    };
    expect_toggle(
        &mut screen,
        CAMERA[2],
        follows,
        [(false, true), (true, false)],
    );

    let speed = |screen: &mut Screen| {
        camera_way(screen, |screen, is_down| {
            screen.key("ArrowUp", BARE, is_down)
        })
    };
    let usual = speed(&mut screen);
    change(&mut screen, &[(CAMERA[3], To::Slid(99))]);
    let fast = speed(&mut screen);
    change(&mut screen, &[(CAMERA[3], To::Slid(1))]);
    let slow = speed(&mut screen);
    // From 2000 to 8000 units a second, and 3000 as it comes.
    expect_that(
        (slow, usual, fast),
        slow > 300 && usual * 10 > slow * 13 && fast * 10 > usual * 22,
        "the slider makes the camera slower and faster",
    );

    let looks_at_the_risen = |screen: &mut Screen| {
        begin_again(screen);
        fell(screen);
        screen.key("ArrowUp", BARE, true);
        wait(screen, 40);
        screen.key("ArrowUp", BARE, false);
        screen.act(Action::Cheat(Cheat::Respawn));
        wait(screen, 30);
        distance(looked_at(screen), hero(screen).pos) < 200
    };
    expect_toggle(&mut screen, CAMERA[4], looks_at_the_risen, [true, false]);
}

/// The first ability needs a target or a place, and so do both items: one cast at an ally or
/// oneself, one at a place.
fn demo_of_casts() -> Screen {
    let mut screen = demo_of("npc_dota_hero_furion");
    screen.act(Action::Setup(Cheat::Wtf { on: false }));
    for key in ["item_force_staff", "item_blink"] {
        screen.act(Action::Setup(Cheat::Item { item: item(key) }));
    }
    screen
}

fn item(key: &str) -> dotaoss_proto::ItemId {
    let place = dotaoss_core::ITEMS.iter().position(|item| item.key == key);
    let place = place.unwrap_or_else(|| panic!("no {key}"));
    dotaoss_core::ITEMS[place].id
}

/// Whether something of the hero waits for its next use, which it does once it was cast.
fn has_cast(screen: &Screen) -> bool {
    let hero = hero(screen);
    let items = hero.items.iter().flatten();
    let mut waits = items.map(|item| item.cooldown_left());
    let abilities = hero.abilities.iter().map(|ability| ability.cooldown_left());
    waits.any(|left| !left.is_zero()) || abilities.into_iter().any(|left| !left.is_zero())
}

/// The key of the slot that holds the item.
fn key_of_item(screen: &Screen, key: &str) -> &'static str {
    let items = hero(screen).items;
    let wanted = item(key);
    let slot = items
        .iter()
        .position(|held| held.as_ref().is_some_and(|held| held.id == wanted));
    ["KeyZ", "KeyX", "KeyC", "KeyV", "KeyB", "KeyN"][slot.expect("the item is held")]
}

/// Whether `press`, with the pointer over the ground beside the hero, casts by itself.
fn casts(screen: &mut Screen, press: impl Fn(&mut Screen)) -> bool {
    begin_again(screen);
    let ground = pixel(screen, beside(hero(screen).pos, [350, 0]), 0);
    screen.hand(Gesture::Move, ground);
    wait(screen, 3);
    press(screen);
    wait(screen, 40);
    has_cast(screen)
}

/// Two presses of a key, so many frames from one down to the next.
fn press_twice(screen: &mut Screen, code: &str, frames: usize) {
    for _ in 0..2 {
        screen.key(code, BARE, true);
        screen.settle();
        screen.key(code, BARE, false);
        wait(screen, frames - 1);
    }
}

#[test]
fn the_settings_of_casting_change_what_a_press_of_a_key_casts() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_casts();
    let staff = key_of_item(&screen, "item_force_staff");
    let blink = key_of_item(&screen, "item_blink");

    let ability = |screen: &mut Screen| casts(screen, |screen| tap(screen, "KeyQ", BARE));
    expect_toggle(&mut screen, CASTS[0], ability, [false, true]);
    let item = |screen: &mut Screen| casts(screen, |screen| tap(screen, blink, BARE));
    expect_toggle(&mut screen, CASTS[1], item, [false, true]);

    change(&mut screen, &[(CASTS[0], To::Toggled)]);
    let on_the_way_down = |screen: &mut Screen| {
        let is_cast = casts(screen, |screen| screen.key("KeyQ", BARE, true));
        screen.key("KeyQ", BARE, false);
        wait(screen, 40);
        (is_cast, has_cast(screen))
    };
    expect_toggle(
        &mut screen,
        CASTS[2],
        on_the_way_down,
        [(true, true), (false, true)],
    );
    change(&mut screen, &[(CASTS[0], To::Toggled)]);

    let twice = |screen: &mut Screen| casts(screen, |screen| press_twice(screen, "KeyQ", 10));
    expect_toggle(&mut screen, CASTS[3], twice, [true, false]);
    let item_twice = |screen: &mut Screen| casts(screen, |screen| press_twice(screen, staff, 10));
    expect_toggle(&mut screen, CASTS[4], item_twice, [true, false]);
    let with_alt = |screen: &mut Screen| {
        casts(screen, |screen| {
            screen.key("AltLeft", ALT, true);
            tap(screen, "KeyQ", ALT);
            screen.key("AltLeft", BARE, false);
        })
    };
    expect_toggle(&mut screen, CASTS[5], with_alt, [true, false]);

    // Half a second between the two presses: within 0.6 seconds, and not within 0.1 of them.
    let slowly = |screen: &mut Screen| casts(screen, |screen| press_twice(screen, "KeyQ", 30));
    let there_and_back = [To::Slid(5), To::Slid(30)];
    expect_change(&mut screen, CASTS[6], there_and_back, slowly, [true, false]);
}

/// Where nothing stands in the way of a hero that walks from where it begins.
const FREE_WAY: [i32; 2] = [0, -350];

/// Whether the hero has gone somewhere a second after `ask`, with the pointer over the ground beside
/// it. It is back where it was at the end.
fn walks(screen: &mut Screen, ask: impl Fn(&mut Screen)) -> bool {
    begin_again(screen);
    let from = hero(screen).pos;
    let ground = pixel(screen, beside(from, FREE_WAY), 0);
    screen.hand(Gesture::Move, ground);
    wait(screen, 3);
    ask(screen);
    wait(screen, 50);
    let has_gone = distance(hero(screen).pos, from) > 100;
    screen.order(Action::Move(from));
    wait(screen, 120);
    has_gone
}

fn right_click(screen: &mut Screen, pixel: [u32; 2]) {
    screen.hand(Gesture::Move, pixel);
    wait(screen, 2);
    screen.hand(Gesture::Context(AllyClick::Follow), pixel);
    screen.settle();
}

/// Whether the right button on a worn creep of one's own side has it attacked, and one on a healthy
/// creep as soon as it is worn. Until then the hero goes along with it whatever is chosen.
fn on_an_ally(screen: &mut Screen) -> [bool; 2] {
    screen.act(Action::Setup(Cheat::KillCreeps {
        which: CreepSide::Radiant,
    }));
    begin_again(screen);
    let from = hero(screen).pos;
    let there = Cheat::CreateCreeps {
        enemy: false,
        at: beside(from, [-700, 0]),
    };
    screen.act(Action::Setup(there));
    let creep = |screen: &Screen, id: Option<EntityId>| {
        let is_wanted = |unit: &UnitView| match id {
            Some(id) => unit.id == id,
            None => unit.kind == UnitKind::CreepMelee && distance(unit.pos, from) < 900,
        };
        let seen = screen.presenter.match_snapshot(at(screen.now));
        let frame = seen.frame.as_ref().expect("a match is on");
        let mut units = frame.units().map(|unit| unit.observation().clone());
        units.find(is_wanted)
    };
    // Less than half of its health, so that it may be denied.
    let wear = |screen: &mut Screen, id: EntityId| {
        let (target, amount, kind) = (
            Target::Unit(id),
            dotaoss_proto::CheatDamage::of::<400>(),
            DamageKind::Pure,
        );
        screen.act(Action::Setup(Cheat::Damage {
            target,
            amount,
            kind,
        }));
        creep(screen, Some(id)).expect("it lives").hp
    };
    let click = |screen: &mut Screen, id: EntityId| {
        let unit = pixel(screen, creep(screen, Some(id)).expect("it lives").pos, 60);
        right_click(screen, unit);
    };
    let is_attacked = |screen: &mut Screen, id: EntityId, before: i32| {
        wait(screen, 90);
        creep(screen, Some(id)).is_none_or(|unit| unit.hp < before)
    };
    let worn = creep(screen, None).expect("a creep").id;
    let left = wear(screen, worn);
    click(screen, worn);
    screen.save("right_click_worn");
    let is_denied = is_attacked(screen, worn, left);

    screen.act(Action::Stop);
    screen.act(Action::Setup(Cheat::KillCreeps {
        which: CreepSide::Radiant,
    }));
    screen.act(Action::Setup(there));
    let healthy = creep(screen, None).expect("a creep").id;
    let from = hero(screen).pos;
    click(screen, healthy);
    screen.save("right_click_healthy");
    wait(screen, 60);
    let way = distance(hero(screen).pos, from);
    expect_that(way, way > 100, "the hero goes along with a healthy one");
    let left = wear(screen, healthy);
    [is_denied, is_attacked(screen, healthy, left)]
}

/// Whether the hero still channels after it was told to walk away.
fn stays(screen: &mut Screen, begin: impl Fn(&mut Screen, Vec2)) -> bool {
    begin_again(screen);
    let from = hero(screen).pos;
    begin(screen, from);
    wait(screen, 20);
    let channels =
        |screen: &Screen| hero(screen).statuses.bits & dotaoss_proto::StatusFlags::CHANNELLING != 0;
    expect_that(hero(screen).action, channels(screen), "the hero channels");
    let ground = pixel(screen, beside(from, FREE_WAY), 0);
    right_click(screen, ground);
    wait(screen, 20);
    channels(screen)
}

#[test]
fn the_settings_of_orders_change_what_the_hero_is_told() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_casts();
    let moves = |screen: &mut Screen| walks(screen, |screen| tap(screen, "KeyM", BARE));
    expect_toggle(&mut screen, ORDERS[0], moves, [false, true]);
    let attacks = |screen: &mut Screen| walks(screen, |screen| tap(screen, "KeyA", BARE));
    expect_toggle(&mut screen, ORDERS[1], attacks, [false, true]);

    // Told to walk in a direction, the hero does not stop where the pointer was. There are no trees
    // to the south.
    let walks_on = |screen: &mut Screen| {
        begin_again(screen);
        let to = beside(hero(screen).pos, [0, -200]);
        let ground = pixel(screen, to, 0);
        screen.key("AltLeft", ALT, true);
        right_click(screen, ground);
        screen.key("AltLeft", BARE, false);
        wait(screen, 150);
        let goes_past = distance(hero(screen).pos, to) > 200;
        screen.order(Action::Move(beside(to, [0, 200])));
        wait(screen, 180);
        goes_past
    };
    expect_toggle(&mut screen, ORDERS[2], walks_on, [false, true]);

    // The right button that calls off an aim.
    let moves_as_well = |screen: &mut Screen| {
        walks(screen, |screen| {
            tap(screen, "KeyQ", BARE);
            let ground = pixel(screen, beside(hero(screen).pos, FREE_WAY), 0);
            right_click(screen, ground);
        })
    };
    expect_toggle(&mut screen, ORDERS[6], moves_as_well, [true, false]);

    let teleports = |screen: &mut Screen| {
        stays(screen, |screen, from| {
            let away = Target::Pos(beside(from, [1500, 1500]));
            // Each use takes a scroll.
            let scroll = item("item_tpscroll");
            screen.act(Action::Setup(Cheat::Item { item: scroll }));
            screen.order(Action::Use(dotaoss_proto::ItemSlot::TOWN_PORTAL, away));
        })
    };
    expect_toggle(&mut screen, ORDERS[4], teleports, [true, false]);

    screen.act(Action::Setup(Cheat::Item {
        item: item("item_meteor_hammer"),
    }));
    let slot = hero(&screen).items.iter().position(|held| {
        held.as_ref()
            .is_some_and(|held| held.id == item("item_meteor_hammer"))
    });
    let slot =
        dotaoss_proto::ItemSlot::new(slot.expect("the hammer is held") as u8).expect("valid slot");
    let channels = |screen: &mut Screen| {
        stays(screen, |screen, from| {
            let there = Target::Pos(beside(from, [300, 0]));
            screen.order(Action::Use(slot, there));
        })
    };
    expect_toggle(&mut screen, ORDERS[5], channels, [false, true]);
}

/// A teleport is told from another channel by the very unit that it takes away, and not by its player:
/// a second body has scrolls of its own.
#[test]
fn a_right_click_leaves_the_teleport_of_a_second_body_and_breaks_off_the_channel_of_the_first() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_arc_warden");
    let hammer = item("item_meteor_hammer");
    screen.act(Action::Setup(Cheat::Item { item: hammer }));
    let own = own_hero(&screen);
    let unit = |screen: &Screen, id| {
        let mut units = units(screen).into_iter();
        units.find(|unit| unit.id == id).expect("it is there")
    };
    let channels = |screen: &Screen, bodies: [EntityId; 2]| {
        let channelling = dotaoss_proto::StatusFlags::CHANNELLING;
        bodies.map(|id| unit(screen, id).statuses.bits & channelling != 0)
    };
    let take = |screen: &mut Screen, id| {
        let seen = screen.presenter.match_snapshot(at(screen.now));
        let stamp = seen.frame.as_ref().expect("a match is on").presented();
        give(screen, Input::Select(stamp, id));
    };
    let told = |screen: &mut Screen| {
        begin_again(screen);
        // A double has a copy of all that the hero carries then, with one scroll to use.
        let scroll = item("item_tpscroll");
        screen.act(Action::Setup(Cheat::Item { item: scroll }));
        let before = named(screen, "arc_warden");
        call_double(screen);
        let mut bodies = named(screen, "arc_warden").into_iter();
        let double = bodies
            .find(|id| !before.contains(id))
            .expect("a new double");
        take(screen, double);
        screen.order(Action::Stop);
        wait(screen, 20);
        let from = unit(screen, double).pos;
        let away = Target::Pos(beside(from, [1500, 1500]));
        screen.order(Action::Use(dotaoss_proto::ItemSlot::TOWN_PORTAL, away));
        take(screen, own);
        let items = unit(screen, own).items;
        let mut held = items.iter().map(|held| held.as_ref().map(|held| held.id));
        let slot = held.position(|held| held == Some(hammer));
        let slot =
            dotaoss_proto::ItemSlot::new(slot.expect("it is held") as u8).expect("valid slot");
        let there = Target::Pos(beside(unit(screen, own).pos, [300, 0]));
        screen.order(Action::Use(slot, there));
        wait(screen, 20);
        let both = channels(screen, [own, double]);
        for id in [own, double] {
            take(screen, id);
            let ground = pixel(screen, beside(unit(screen, own).pos, FREE_WAY), 0);
            right_click(screen, ground);
            wait(screen, 15);
        }
        [both, channels(screen, [own, double])]
    };
    expect_toggle(
        &mut screen,
        ORDERS[4],
        told,
        [
            [[true, true], [false, true]],
            [[true, true], [false, false]],
        ],
    );
}

#[test]
fn the_right_button_follows_attacks_or_denies_an_ally_as_chosen() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    let mut seen = vec![on_an_ally(&mut screen)];
    for choice in ["1", "2", "0"] {
        change(&mut screen, &[(ORDERS[3], To::Choice(choice))]);
        seen.push(on_an_ally(&mut screen));
    }
    let [follow, attack, deny] = [[false; 2], [true; 2], [true, false]];
    expect(
        seen,
        Expected::contract(
            "whether an ally is attacked that is worn, and one that is worn later",
            vec![follow, attack, deny, follow],
        ),
    );
}

#[test]
fn the_settings_of_several_units_change_who_is_in_hand_and_who_obeys() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    call_treants(&mut screen);
    let all_obey = |screen: &mut Screen| {
        // Whoever still walks from the last time arrives.
        wait(screen, 150);
        begin_again(screen);
        let treant = named(screen, "treant")[0];
        let place = |screen: &Screen| {
            let unit = units(screen).into_iter().find(|unit| unit.id == treant);
            unit.expect("the treant lives").pos
        };
        let before = place(screen);
        let ground = pixel(screen, beside(hero(screen).pos, [-300, 300]), 0);
        screen.key("ControlLeft", CTRL, true);
        right_click(screen, ground);
        screen.key("ControlLeft", BARE, false);
        wait(screen, 60);
        distance(place(screen), before) > 60
    };
    expect_toggle(&mut screen, HANDS[0], all_obey, [false, true]);

    let steps_to_all = |screen: &mut Screen| {
        begin_again(screen);
        tap(screen, "Tab", BARE);
        let (units, _) = hand(screen);
        units.len() > 1
    };
    expect_toggle(&mut screen, HANDS[1], steps_to_all, [true, false]);

    let joins = |screen: &mut Screen| {
        begin_again(screen);
        call_treants(screen);
        let (units, _) = hand(screen);
        units.len() > 1
    };
    expect_toggle(&mut screen, HANDS[2], joins, [false, true]);
}

/// The part of the minimap that lies on the screen, in whole pixels.
fn minimap(screen: &Screen) -> [usize; 4] {
    let ui = screen.ui();
    let id = ui.resolve(ui.root(), "minimap").expect("a minimap");
    let bounds = ui.panel(id).unwrap().geometry.bounds();
    let px = |unit: gemdota_ui::LayoutUnit| (unit.raw() + 32).div_euclid(64);
    let [across, down] = screen.size.map(|side| side as i32);
    let x0 = px(bounds.origin[0]).clamp(0, across);
    let y0 = px(bounds.origin[1]).clamp(0, down);
    let x1 = px(bounds.origin[0] + bounds.size[0]).clamp(x0, across);
    let y1 = px(bounds.origin[1] + bounds.size[1]).clamp(y0, down);
    [x0, y0, x1 - x0, y1 - y0].map(|n| n as usize)
}

/// The pictures on the minimap with their widths, back to front, of what stands where the hero does.
fn marks_of_hero(screen: &Screen) -> Vec<(String, i32)> {
    let ui = screen.ui();
    let id = ui.resolve(ui.root(), "minimap").expect("a minimap");
    let map = ui.panel(id).unwrap().map.clone().expect("a map");
    let own = map
        .markers
        .last()
        .expect("the own hero is the last mark")
        .center;
    let marks = map.markers.iter().filter(|mark| mark.center == own);
    let marks = marks.map(|mark| {
        let picture = format!(
            "{:?} {:?} {:?}",
            mark.image.source(),
            mark.image.uv_q16(),
            mark.tint
        );
        (picture, mark.width.map_or(0, |width| width.raw()))
    });
    marks.collect()
}

#[test]
fn the_settings_of_the_minimap_change_its_place_size_and_marks() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    let there_and_back = [To::Choice("1"), To::Choice("0")];
    let layout = |screen: &mut Screen| {
        let ui = screen.ui();
        let on_right = |panel: PanelId| {
            let row = ui.panel(panel).expect("panel exists");
            expect_that(&row.name, row.geometry.visible, "the panel is shown");
            let bounds = row.geometry.bounds();
            let center_q6 = bounds.origin[0].raw() + bounds.size[0].raw() / 2;
            center_q6 > 960 * 64
        };
        let minimap_panel = ui.resolve(ui.root(), "minimap").expect("a minimap");
        let demo_root = ui
            .resolve(ui.root(), "HudHeroDemoRoot")
            .expect("the demo panel");
        let demo_panel = ui
            .resolve(demo_root, "SpawnUnitsCategory")
            .expect("the spawn section of the demo panel");
        let shop_panel = ui.resolve(ui.root(), "quickbuy").expect("the shop dock");
        let flipped = ui
            .panel(ui.root())
            .expect("hud root")
            .classes
            .iter()
            .any(|class| class == "HUDFlipped");
        (
            flipped,
            on_right(minimap_panel),
            on_right(demo_panel),
            on_right(shop_panel),
        )
    };
    expect_change(
        &mut screen,
        MINIMAP[0],
        there_and_back,
        layout,
        [(false, false, false, true), (true, true, true, false)],
    );
    let width = |screen: &mut Screen| minimap(screen)[2];
    let usual = width(&mut screen);
    // Filmed: 244 pixels of it are on the screen, and 280 of the large one.
    expect_toggle(&mut screen, MINIMAP[1], width, [usual, usual + 36]);

    let sizes = |screen: &mut Screen| marks_of_hero(screen).last().unwrap().1;
    let usual = sizes(&mut screen);
    change(&mut screen, &[(MINIMAP[2], To::Slid(99))]);
    let large = sizes(&mut screen);
    change(&mut screen, &[(MINIMAP[2], To::Slid(1))]);
    let small = sizes(&mut screen);
    expect_that(
        (small, usual, large),
        small * 10 < usual * 7 && usual * 14 < large * 10,
        "the slider makes the mark of a hero smaller and larger",
    );

    // An order to move as soon as the pointer is over the minimap is not meant for it. The camera and a
    // ping follow at once, however long that time is.
    let at_once = |screen: &mut Screen| {
        let mut come_and = |gesture, modifiers: Modifiers| {
            begin_again(screen);
            screen.hand(Gesture::Move, MIDDLE);
            wait(screen, 20);
            let before = looked_at(screen);
            screen.presenter.client_mut().take_ordered();
            let [x, y, width, height] = minimap(screen);
            let corner = [(x + width / 2) as u32, (y + height * 3 / 4) as u32];
            screen.key("AltLeft", modifiers, modifiers.alt);
            for gesture in [Gesture::Move, gesture, Gesture::Up] {
                screen.hand(gesture, corner);
                screen.settle();
            }
            screen.key("AltLeft", BARE, false);
            wait(screen, 20);
            let taken = screen.presenter.client_mut().take_ordered();
            let has = |name: &str| taken.iter().any(|input| input.contains(name));
            let looks = distance(looked_at(screen), before) > 150;
            [has("Move("), looks, has("Ping(")]
        };
        [
            come_and(Gesture::Context(AllyClick::Follow), BARE),
            come_and(Gesture::Down, BARE),
            come_and(Gesture::Down, ALT),
        ]
    };
    let [camera, ping] = [[false, true, false], [false, false, true]];
    expect_change(
        &mut screen,
        MINIMAP[3],
        [To::Slid(0), To::Slid(99)],
        at_once,
        [
            [[false; 3], camera, ping],
            [[true, false, false], camera, ping],
        ],
    );
    change(&mut screen, &[(MINIMAP[3], To::Slid(40))]);

    for (name, is_alt_held, usual) in [(MINIMAP[4], false, "1"), (MINIMAP[5], true, "0")] {
        let mut seen = BTreeSet::new();
        let mut look = |screen: &mut Screen| {
            begin_again(screen);
            screen.key("AltLeft", if is_alt_held { ALT } else { BARE }, is_alt_held);
            wait(screen, 3);
            let pictures: Vec<_> = marks_of_hero(screen)
                .into_iter()
                .map(|mark| mark.0)
                .collect();
            screen.key("AltLeft", BARE, false);
            seen.insert(pictures.clone());
            pictures
        };
        let first = look(&mut screen);
        for choice in ["0", "1", "2", "3"] {
            change(&mut screen, &[(name, To::Choice(choice))]);
            look(&mut screen);
        }
        change(&mut screen, &[(name, To::Choice(usual))]);
        let is_back = look(&mut screen) == first;
        expect(
            (name, seen.len(), is_back),
            Expected::contract("each choice has marks of its own", (name, 4, true)),
        );
    }
}

/// The median colour of a part of the screen, each channel for itself.
fn median(screen: &Screen, part: [usize; 4]) -> [u8; 3] {
    let colours = screen.colours(part);
    [0, 1, 2].map(|n| {
        let mut values: Vec<_> = colours.iter().map(|colour| colour[n]).collect();
        values.sort_unstable();
        values[values.len() / 2]
    })
}

/// Green and red are told apart by nothing but their colour. Filmed in the same place of the same match
/// with the mode off and on: the bar of health, the friends on the minimap and the bars over them.
#[test]
fn colorblind_mode_has_blue_for_the_green_of_friends_as_filmed() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    screen.hand(Gesture::Move, [1000, 300]);
    begin_again(&mut screen);
    let near = |seen: [u8; 3], filmed: [u8; 3], within: u8, what: &'static str| {
        let far = (0..3).map(|n| seen[n].abs_diff(filmed[n])).max().unwrap();
        expect_that(
            (what, seen, filmed),
            far <= within,
            "the colour of the film",
        );
    };
    // Rows of the bar at the bottom of the screen, near its end, where nothing flickers over it.
    let rows = [
        (1019, [72, 111, 42], [120, 160, 232]),
        (1022, [86, 152, 53], [156, 194, 249]),
        (1025, [84, 153, 52], [134, 174, 238]),
        (1028, [76, 143, 49], [94, 139, 214]),
    ];
    // Between two figures of what it gains a second, which begin at the last of these rows.
    let bar = |screen: &Screen, y| median(screen, [1105, y, 5, 1]);
    // The marks of towers and barracks, all of one side: how many pixels have the very colour.
    let marks = |screen: &Screen, colour: [u8; 3]| {
        let [x, y, width, height] = minimap(screen);
        let [across, down] = SQUAD_SIZE.map(|side| side as usize);
        screen
            .colours([x, y, width.min(across - x), height.min(down - y)])
            .iter()
            .filter(|&&c| c == colour)
            .count()
    };
    let own = |screen: &Screen| {
        let bars = screen.presenter.client().world_overlay().bars();
        let bars = bars.expect("the bars over units");
        let own = bars
            .shown_plates()
            .find(|plate| plate.kind == PlateKind::OwnHero);
        let own = own.expect("the bar of the hero").hp_bar.id;
        let [x, y, width, height] = place_of(bars.ui(), own);
        median(screen, [x + 4, y + height / 2, width - 8, 1])
    };
    let [green, blue, red] = [[0, 255, 0], [33, 161, 255], [255, 0, 0]];
    let there = |screen: &Screen| [green, blue, red].map(|colour| marks(screen, colour) >= 8);
    screen.save("colorblind_off");
    for (y, usual, _) in rows {
        near(bar(&screen, y), usual, 6, "the bar of health");
    }
    expect(
        there(&screen),
        Expected::contract("friends are green", [true, false, true]),
    );
    let over_hero = own(&screen);
    change(&mut screen, &[(HUD[0], To::Toggled)]);
    begin_again(&mut screen);
    screen.save("colorblind_on");
    for (y, _, filmed) in rows {
        near(bar(&screen, y), filmed, 6, "the bar of health in the mode");
    }
    expect(
        there(&screen),
        Expected::contract("friends are blue, and foes stay red", [false, true, true]),
    );
    near(
        own(&screen),
        [91, 177, 220],
        12,
        "the bar over the hero in the mode",
    );
    change(&mut screen, &[(HUD[0], To::Toggled)]);
    begin_again(&mut screen);
    expect(
        (there(&screen), own(&screen)),
        Expected::contract("all is as before", ([true, false, true], over_hero)),
    );
}

/// The files of the effects that there are now.
fn effects(screen: &Screen) -> BTreeSet<&str> {
    let live = screen.presenter.client().live_effects();
    live.map(|effect| &*effect.tree.definition.path).collect()
}

#[test]
fn the_settings_of_the_hud_change_what_it_shows() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    screen.act(Action::Setup(Cheat::Item {
        item: item("item_power_treads"),
    }));
    // Their second mode has a green that not everyone tells from the red of the first.
    let slot = hero(&screen)
        .items
        .iter()
        .position(Option::is_some)
        .expect("the treads");
    let slot = dotaoss_proto::ItemSlot::new(slot as u8).expect("valid slot");
    for _ in 0..2 {
        let mode = hero(&screen).items[usize::from(slot.index())]
            .as_ref()
            .unwrap()
            .mode;
        if mode != Some(dotaoss_proto::Attribute::Agility) {
            screen.act(Action::Use(slot, Target::None));
        }
    }
    let picture = |screen: &mut Screen| {
        let ui = screen.ui();
        let slot = ui
            .resolve(ui.root(), &format!("inventory_slot_{}", slot.index()))
            .unwrap();
        let [x, y, width, height] = place_of(ui, slot);
        let colours = screen.colours([x, y, width, height]);
        let sum = |n: usize| colours.iter().map(|c| u32::from(c[n])).sum::<u32>();
        let count = colours.len() as u32;
        [sum(0) / count, sum(1) / count, sum(2) / count]
    };
    let usual = picture(&mut screen);
    change(&mut screen, &[(HUD[0], To::Toggled)]);
    let other = picture(&mut screen);
    change(&mut screen, &[(HUD[0], To::Toggled)]);
    let back = picture(&mut screen);
    let far = (0..3).map(|n| usual[n].abs_diff(other[n])).max().unwrap();
    expect_that(
        (usual, other, back),
        far > 8 && usual == back,
        "the boots have other colours",
    );

    let foe = HeroId(
        dotaoss_core::HEROES
            .iter()
            .find(|hero| hero.key == "npc_dota_hero_meepo")
            .unwrap()
            .id
            .0,
    );
    let place = beside(hero(&screen).pos, [200, 0]);
    let has_numbers = |screen: &mut Screen| {
        begin_again(screen);
        // A new one each time: the last may not have survived.
        let created = Cheat::CreateHero {
            hero: foe,
            enemy: true,
            at: place,
        };
        screen.act(Action::Setup(created));
        let foe = {
            let seen = screen.presenter.match_snapshot(at(screen.now));
            let frame = seen.frame.as_ref().unwrap();
            let team = hero(screen).team;
            let foes = frame.units().map(|unit| unit.observation());
            let foes =
                foes.filter(|unit| unit.team != team && unit.hero == Some(foe) && unit.hp > 0);
            foes.last().expect("the foe").id
        };
        screen.order(Action::Attack(Target::Unit(foe)));
        let mut seen = false;
        for _ in 0..120 {
            screen.settle();
            let shown = screen.presenter.client().floaters().shown();
            seen |= shown
                .iter()
                .any(|floater| floater.kind == FloaterKind::Physical);
        }
        seen
    };
    expect_toggle(&mut screen, HUD[1], has_numbers, [true, false]);

    // No setting has the reach of what is aimed go away.
    let shows_reach = |screen: &mut Screen| {
        begin_again(screen);
        let ground = pixel(screen, beside(hero(screen).pos, [300, 0]), 0);
        screen.hand(Gesture::Move, ground);
        wait(screen, 3);
        let before: BTreeSet<_> = effects(screen).into_iter().map(str::to_owned).collect();
        tap(screen, "KeyQ", BARE);
        wait(screen, 10);
        let ring = effects(screen)
            .into_iter()
            .any(|name| !before.contains(name) && name.contains("range_display"));
        screen.save("reach");
        tap(screen, "Escape", BARE);
        ring
    };
    expect_that(
        "range_display",
        shows_reach(&mut screen),
        "the reach is shown as the game comes",
    );

    let takes_letters = |screen: &mut Screen| {
        begin_again(screen);
        tap(screen, "F4", BARE);
        wait(screen, 20);
        let is_open = screen.presenter.shop_open();
        let hud = screen.presenter.client().match_hud().unwrap();
        let takes = hud.shop_search_focused();
        tap(screen, "Escape", BARE);
        if screen.presenter.shop_open() {
            tap(screen, "F4", BARE);
        }
        (is_open, takes)
    };
    expect_toggle(
        &mut screen,
        HUD[2],
        takes_letters,
        [(true, false), (true, true)],
    );
}

/// A match on the main map, beside a tower.
fn practice() -> Screen {
    let practice = LocalConfig {
        has_cheats: true,
        ..LocalConfig::practice(HeroId::LINA, "Tester")
    };
    let session = Match::local(practice, at(0)).expect("start a match");
    let pack = playable_showcase_pack_dir(native_harness());
    let mut screen = Screen::of(session, pack, SQUAD_SIZE);
    for _ in 0..900 {
        screen.settle();
        if screen.presenter.phase() == gemdota_engine::api::Phase::Playing {
            break;
        }
    }
    wait(&mut screen, 60);
    screen
}

#[test]
fn the_settings_of_the_main_map_change_what_lies_on_it() {
    let _gpu = super::gpu_permit();
    let mut screen = practice();
    // The ground of the minimap: none, the plain one, and the one like the ground itself.
    let ground = |screen: &Screen| {
        let [x, y, width, height] = minimap(screen);
        let colours = screen.colours([x, y, width.min(1920 - x), height.min(1080 - y)]);
        let sum: u32 = colours
            .iter()
            .flatten()
            .map(|&value| u32::from(value))
            .sum();
        let light = sum / (3 * colours.len() as u32);
        (colours, light)
    };
    let mut seen = Vec::new();
    for choice in ["1", "0", "2", "1"] {
        change(&mut screen, &[(MAIN_MAP[0], To::Choice(choice))]);
        wait(&mut screen, 30);
        screen.save(&format!("minimap_background_{choice}"));
        seen.push(ground(&screen));
    }
    let share_of_difference = |a: usize, b: usize| {
        let pairs = seen[a].0.iter().zip(&seen[b].0);
        let far = pairs.filter(|(a, b)| (0..3).any(|n| a[n].abs_diff(b[n]) > 12));
        far.count() * 100 / seen[a].0.len()
    };
    let shares = [[0, 1], [0, 2], [1, 2], [0, 3]].map(|[a, b]| share_of_difference(a, b));
    expect_that(
        (
            shares,
            seen.iter().map(|(_, light)| light).collect::<Vec<_>>(),
        ),
        shares[0] > 25 && shares[1] > 25 && shares[2] > 25 && shares[3] < 5,
        "each choice has another ground, and the first comes back",
    );

    for (name, effect) in [(MAIN_MAP[1], "tower_range"), (MAIN_MAP[2], "bounding_area")] {
        let shows = |screen: &mut Screen| {
            screen.key("AltLeft", ALT, true);
            wait(screen, 10);
            let is_shown = effects(screen).iter().any(|shown| shown.contains(effect));
            screen.save(&format!("alt_{effect}"));
            screen.key("AltLeft", BARE, false);
            wait(screen, 10);
            is_shown
        };
        let now = at(screen.now);
        screen
            .presenter
            .focus_point(now, Vec2::from_ints(5500, 3700));
        wait(&mut screen, 10);
        expect_toggle(&mut screen, name, shows, [true, false]);
    }

    // Told to walk away while it lights a lamp of the map.
    screen.act(Action::Setup(Cheat::StartGame));
    wait(&mut screen, 120);
    let unlit = |screen: &Screen| {
        let seen = screen.presenter.match_snapshot(at(screen.now));
        let frame = seen.frame.as_ref().expect("a match is on");
        let lamps = frame.units().map(|unit| unit.observation());
        let mut lamps =
            lamps.filter(|unit| unit.kind == UnitKind::Watcher && unit.lit_for.is_none());
        lamps.next().expect("a lamp that is not lit").pos
    };
    let lights = |screen: &mut Screen| {
        let lamp = unlit(screen);
        screen.act(Action::Setup(Cheat::Teleport {
            at: beside(lamp, [0, -200]),
        }));
        wait(screen, 30);
        stays(screen, |screen, _| {
            let lamp = pixel(screen, lamp, 120);
            right_click(screen, lamp);
            screen.save("lamp");
            wait(screen, 20);
        })
    };
    expect_toggle(&mut screen, ORDERS[7], lights, [false, true]);
}

/// In Simple minimap mode (`dota_minimap_background_option = "1"`, the default), minimap FoW must
/// only darken pixels covered by the map texture and leave all four sides of the stone frame
/// completely untouched (normal and Extra-Large sizes alike), matching live Dota 7029.
#[test]
fn simple_minimap_fog_leaves_stone_frame_untouched_on_all_four_sides() {
    let _gpu = super::gpu_permit();
    let mut screen = practice();
    // Park camera near Dire base so the frustum stays clear of the frame edges.
    let moment = at(screen.now);
    screen
        .presenter
        .focus_point(moment, Vec2::from_ints(14_000, 14_000));
    wait(&mut screen, 20);

    let block_rect = |screen: &Screen| {
        let ui = screen.ui();
        let id = ui
            .resolve(ui.root(), "minimap_block")
            .expect("minimap_block");
        let bounds = ui.panel(id).unwrap().geometry.bounds();
        let px = |unit: gemdota_ui::LayoutUnit| (unit.raw() + 32).div_euclid(64);
        let [across, down] = screen.size.map(|side| side as i32);
        let x0 = px(bounds.origin[0]).clamp(0, across);
        let y0 = px(bounds.origin[1]).clamp(0, down);
        let x1 = px(bounds.origin[0] + bounds.size[0]).clamp(x0, across);
        let y1 = px(bounds.origin[1] + bounds.size[1]).clamp(y0, down);
        [x0, y0, x1 - x0, y1 - y0].map(|n| n as usize)
    };
    let check_frame = |fow: &[[u8; 3]], allv: &[[u8; 3]], w: usize, h: usize| {
        let side_max = |xs: std::ops::Range<usize>, ys: std::ops::Range<usize>| {
            let mut max_diff = 0u8;
            let mut sum = [0u64; 3];
            let mut n = 0u64;
            for y in ys {
                for x in xs.clone() {
                    let a = fow[y * w + x];
                    let b = allv[y * w + x];
                    for ch in 0..3 {
                        max_diff = max_diff.max(a[ch].abs_diff(b[ch]));
                        sum[ch] += u64::from(a[ch]);
                    }
                    n += 1;
                }
            }
            let mean = sum.map(|s| s as f32 / n.max(1) as f32);
            (max_diff, mean)
        };
        let (top_d, top_m) = side_max(24..w - 24, 0..6);
        let (bot_d, bot_m) = side_max(24..w - 24, h - 6..h);
        let (left_d, left_m) = side_max(0..6, 24..h - 24);
        let (right_d, right_m) = side_max(w - 6..w, 24..h - 24);
        let mut interior_darkened = 0usize;
        for y in 16..h - 16 {
            for x in 16..w - 16 {
                let a = fow[y * w + x];
                let b = allv[y * w + x];
                if (0..3).any(|ch| b[ch].saturating_sub(a[ch]) > 15) {
                    interior_darkened += 1;
                }
            }
        }
        (
            [top_d, bot_d, left_d, right_d],
            [top_m, bot_m, left_m, right_m],
            interior_darkened,
        )
    };

    // 1. Default Simple mode (`bg1`), normal size (244x244).
    let [x, y, w, h] = block_rect(&screen);
    let fow_normal = screen.colours([x, y, w, h]);
    screen.save("minimap_bg1_frame_fow");
    screen.act(Action::Setup(Cheat::AllVision { on: true }));
    wait(&mut screen, 30);
    let allv_normal = screen.colours([x, y, w, h]);
    screen.save("minimap_bg1_frame_all_vision");

    let (diffs_n, means_n, dark_n) = check_frame(&fow_normal, &allv_normal, w, h);
    println!(
        "bg1_frame normal ({w}x{h}): diffs={diffs_n:?} top={:.1?} right={:.1?} dark_interior={dark_n}",
        means_n[0], means_n[3]
    );
    let right_matches_dota = (34.0..=44.0).contains(&means_n[3][0])
        && (37.0..=47.0).contains(&means_n[3][1])
        && (39.0..=49.0).contains(&means_n[3][2]);

    // 2. Extra-Large Simple mode (`bg1`, 280x280).
    screen.act(Action::Setup(Cheat::AllVision { on: false }));
    change(&mut screen, &[(MINIMAP[1], To::Toggled)]);
    wait(&mut screen, 30);
    let [xx, xy, xw, xh] = block_rect(&screen);
    let fow_xl = screen.colours([xx, xy, xw, xh]);
    screen.save("minimap_bg1_xl_fow");
    screen.act(Action::Setup(Cheat::AllVision { on: true }));
    wait(&mut screen, 30);
    let allv_xl = screen.colours([xx, xy, xw, xh]);
    let (diffs_xl, _, dark_xl) = check_frame(&fow_xl, &allv_xl, xw, xh);
    println!("bg1_frame xl ({xw}x{xh}): diffs={diffs_xl:?} dark_interior={dark_xl}");

    expect(
        (
            diffs_n,
            right_matches_dota,
            dark_n > 3000,
            xw > w,
            diffs_xl,
            dark_xl > 4000,
        ),
        Expected::contract(
            "Simple-mode minimap FoW leaves all four stone frame sides untouched in normal and XL sizes",
            ([0, 0, 0, 0], true, true, true, [0, 0, 0, 0], true),
        ),
    );
}

/// In No-Background mode (`dota_minimap_background_option = "0"`), lit ground is Dota 7029's flat
/// `(32, 32, 36)` slate and fogged ground preserves the dark panel sheen (`~18.4, 18.9, 21.0` in
/// the lower right), rather than over-darkening a textured panel.
#[test]
fn no_background_minimap_renders_flat_lit_ground_over_dark_panel() {
    let _gpu = super::gpu_permit();
    let mut screen = practice();
    let moment = at(screen.now);
    screen
        .presenter
        .focus_point(moment, Vec2::from_ints(14_000, 14_000));
    change(&mut screen, &[(MAIN_MAP[0], To::Choice("0"))]);
    wait(&mut screen, 30);

    let ui = screen.ui();
    let block_id = ui
        .resolve(ui.root(), "minimap_block")
        .expect("minimap_block");
    let map_id = ui.resolve(ui.root(), "minimap").expect("minimap");
    let block_bounds = ui.panel(block_id).unwrap().geometry.bounds();
    let map_box = ui.panel(map_id).unwrap().geometry.content_box;
    let fog = ui
        .panel(map_id)
        .unwrap()
        .map
        .as_ref()
        .expect("minimap")
        .fog
        .clone()
        .expect("minimap fog");
    let px = |unit: gemdota_ui::LayoutUnit| (unit.raw() + 32).div_euclid(64);
    let [across, down] = screen.size.map(|side| side as i32);
    let x0 = px(block_bounds.origin[0]).clamp(0, across) as usize;
    let y0 = px(block_bounds.origin[1]).clamp(0, down) as usize;
    let w = (px(block_bounds.origin[0] + block_bounds.size[0]).clamp(0, across) as usize) - x0;
    let h = (px(block_bounds.origin[1] + block_bounds.size[1]).clamp(0, down) as usize) - y0;
    let map_x0 = px(map_box.origin[0]) as f32;
    let map_y0 = px(map_box.origin[1]) as f32;
    let map_w = px(map_box.size[0]).max(1) as f32;
    let map_h = px(map_box.size[1]).max(1) as f32;
    let cols = usize::from(fog.size()[0]);
    let rows = usize::from(fog.size()[1]);
    let darkest = fog.alpha().iter().copied().max().unwrap_or(0);
    let cell_alpha = |gx: usize, gy: usize| -> u8 {
        let u = ((gx as f32 + 0.5 - map_x0) / map_w).clamp(0.0, 0.9999);
        let v = ((gy as f32 + 0.5 - map_y0) / map_h).clamp(0.0, 0.9999);
        let cx = (u * cols as f32) as usize;
        let cy = (v * rows as f32) as usize;
        fog.alpha()[cy * cols + cx]
    };

    let fow_px = screen.colours([x0, y0, w, h]);
    screen.save("minimap_bg0_fow");

    // Collect marker-free strictly lit ground pixels and strictly fogged lower-right pixels.
    // Skip any pixel whose 3x3 neighborhood touches a coloured/bright icon or its black outline.
    let is_clean_ground = |px_buf: &[[u8; 3]], lx: usize, ly: usize| -> bool {
        for dy in -1isize..=1 {
            for dx in -1isize..=1 {
                let rgb = px_buf[(ly as isize + dy) as usize * w + (lx as isize + dx) as usize];
                let max_c = rgb[0].max(rgb[1]).max(rgb[2]);
                let min_c = rgb[0].min(rgb[1]).min(rgb[2]);
                if min_c < 8 || max_c > 48 || max_c - min_c > 6 {
                    return false;
                }
            }
        }
        true
    };
    let mut lit_samples = Vec::new();
    let mut fog_lr_samples = Vec::new();
    for ly in 14..h - 14 {
        for lx in 14..w - 14 {
            if !is_clean_ground(&fow_px, lx, ly) {
                continue;
            }
            let rgb = fow_px[ly * w + lx];
            let a = cell_alpha(x0 + lx, y0 + ly);
            if a == 0 {
                lit_samples.push(rgb);
            } else if a == darkest && (165..225).contains(&lx) && (180..228).contains(&ly) {
                fog_lr_samples.push(rgb);
            }
        }
    }
    let stats = |samples: &[[u8; 3]]| -> ([f32; 3], [f32; 3]) {
        let n = samples.len().max(1) as f32;
        let mut mean = [0.0f32; 3];
        for rgb in samples {
            for ch in 0..3 {
                mean[ch] += f32::from(rgb[ch]);
            }
        }
        for m in &mut mean {
            *m /= n;
        }
        let mut var = [0.0f32; 3];
        for rgb in samples {
            for ch in 0..3 {
                let d = f32::from(rgb[ch]) - mean[ch];
                var[ch] += d * d;
            }
        }
        let std = var.map(|v| (v / n).sqrt());
        (mean, std)
    };
    let (lit_mean, lit_std) = stats(&lit_samples);
    let (fog_mean, fog_std) = stats(&fog_lr_samples);

    // Under All-Vision in bg0, the previously fogged lower-right patch becomes flat (32, 32, 36).
    screen.act(Action::Setup(Cheat::AllVision { on: true }));
    wait(&mut screen, 30);
    let allv_px = screen.colours([x0, y0, w, h]);
    screen.save("minimap_bg0_all_vision");
    let mut allv_lr_samples = Vec::new();
    for ly in 180..228.min(h - 14) {
        for lx in 165..225.min(w - 14) {
            if is_clean_ground(&allv_px, lx, ly) {
                allv_lr_samples.push(allv_px[ly * w + lx]);
            }
        }
    }
    let (allv_mean, allv_std) = stats(&allv_lr_samples);

    println!(
        "bg0: lit(n={}) mean={lit_mean:.2?} std={lit_std:.2?} | fog_lr(n={}) mean={fog_mean:.2?} std={fog_std:.2?} | allv_lr(n={}) mean={allv_mean:.2?} std={allv_std:.2?}",
        lit_samples.len(),
        fog_lr_samples.len(),
        allv_lr_samples.len(),
    );
    let near_flat_lit = |mean: [f32; 3], std: [f32; 3]| {
        (mean[0] - 32.0).abs() <= 1.5
            && (mean[1] - 32.0).abs() <= 1.5
            && (mean[2] - 36.0).abs() <= 1.5
            && std.iter().all(|&s| s <= 1.2)
    };
    let fog_lr_matches_dota = (15.5..=21.5).contains(&fog_mean[0])
        && (16.0..=22.0).contains(&fog_mean[1])
        && (17.5..=23.5).contains(&fog_mean[2]);
    expect(
        (
            lit_samples.len() > 200,
            near_flat_lit(lit_mean, lit_std),
            fog_lr_samples.len() > 200,
            fog_lr_matches_dota,
            near_flat_lit(allv_mean, allv_std),
        ),
        Expected::contract(
            "bg0 lit ground is flat (32, 32, 36) and fogged ground preserves Dota 7029 dark panel level",
            (true, true, true, true, true),
        ),
    );
}

/// In Default mode (`dota_minimap_background_option = "2"`), fog scales the map's cover as well as
/// its colour, so the dark top border lets ~16% of `#minimap_block`'s stone panel show through
/// (`~[26.0, 28.9, 30.7]` in build 7029) instead of crushing to near-black `[2, 3, 4]`.
#[test]
fn default_minimap_fog_preserves_panel_sheen_on_dark_border() {
    let _gpu = super::gpu_permit();
    let mut screen = practice();
    let moment = at(screen.now);
    screen
        .presenter
        .focus_point(moment, Vec2::from_ints(14_000, 14_000));
    change(&mut screen, &[(MAIN_MAP[0], To::Choice("2"))]);
    wait(&mut screen, 30);

    let block_rect = |screen: &Screen| {
        let ui = screen.ui();
        let block_id = ui
            .resolve(ui.root(), "minimap_block")
            .expect("minimap_block");
        let bounds = ui.panel(block_id).unwrap().geometry.bounds();
        let px = |unit: gemdota_ui::LayoutUnit| (unit.raw() + 32).div_euclid(64);
        let [across, down] = screen.size.map(|side| side as i32);
        let x0 = px(bounds.origin[0]).clamp(0, across) as usize;
        let y0 = px(bounds.origin[1]).clamp(0, down) as usize;
        let w = (px(bounds.origin[0] + bounds.size[0]).clamp(0, across) as usize) - x0;
        let h = (px(bounds.origin[1] + bounds.size[1]).clamp(0, down) as usize) - y0;
        [x0, y0, w, h]
    };
    let top_border_mean = |px_buf: &[[u8; 3]], w: usize, h: usize| -> (usize, [f32; 3]) {
        let mut sum = [0u64; 3];
        let mut n = 0usize;
        for y in 0..6.min(h) {
            for x in 24..w.saturating_sub(24) {
                let rgb = px_buf[y * w + x];
                if rgb.iter().any(|&c| c > 45) {
                    continue;
                }
                for ch in 0..3 {
                    sum[ch] += u64::from(rgb[ch]);
                }
                n += 1;
            }
        }
        (n, sum.map(|s| s as f32 / n.max(1) as f32))
    };

    let [x0, y0, w, h] = block_rect(&screen);
    let fow_px = screen.colours([x0, y0, w, h]);
    screen.save("minimap_bg2_fow");
    let (n, mean) = top_border_mean(&fow_px, w, h);

    // Extra-Large Default mode (`bg2`, 280x280).
    change(&mut screen, &[(MINIMAP[1], To::Toggled)]);
    wait(&mut screen, 30);
    let [xx, xy, xw, xh] = block_rect(&screen);
    let fow_xl = screen.colours([xx, xy, xw, xh]);
    screen.save("minimap_bg2_xl_fow");
    let (n_xl, mean_xl) = top_border_mean(&fow_xl, xw, xh);

    println!(
        "bg2_top_border: normal({w}x{h}, n={n}) mean={mean:.2?} | xl({xw}x{xh}, n={n_xl}) mean={mean_xl:.2?}"
    );
    let matches_dota = |m: [f32; 3]| {
        (22.0..=30.0).contains(&m[0])
            && (25.0..=33.0).contains(&m[1])
            && (27.0..=35.0).contains(&m[2])
    };
    expect(
        (
            n > 800,
            matches_dota(mean),
            xw > w,
            n_xl > 1000,
            matches_dota(mean_xl),
        ),
        Expected::contract(
            "Default-mode fogged top border preserves panel sheen near build 7029's [26.0, 28.9, 30.7] in normal and XL sizes",
            (true, true, true, true, true),
        ),
    );
}

#[test]
fn the_courier_brings_what_lies_in_the_stash_if_chosen() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    let courier = |screen: &Screen| {
        let mut units = units(screen).into_iter();
        let courier = units.find(|unit| unit.kind == UnitKind::Courier);
        courier.expect("a courier").pos
    };
    let slot = |screen: &Screen| {
        let items = hero(screen).items;
        let mut held = items.iter().map(|held| held.as_ref().map(|held| held.id));
        held.position(|held| held == Some(item("item_branches")))
    };
    let [home, place] = [courier(&screen), hero(&screen).pos];
    let branches = item("item_branches");
    screen.act(Action::Setup(Cheat::Item { item: branches }));
    let brings = |screen: &mut Screen| {
        // The hero goes home, leaves there what it still has, and comes back.
        screen.act(Action::Setup(Cheat::Teleport { at: home }));
        if let Some(slot) = slot(screen) {
            let [slot, stash] =
                [slot as u8, 9].map(|idx| dotaoss_proto::ItemSlot::new(idx).expect("item slot"));
            screen.order(Action::MoveItem(slot, stash));
        }
        screen.act(Action::Setup(Cheat::Teleport { at: place }));
        let is_left = slot(screen).is_none();
        expect_that(is_left, is_left, "the hero has it no more");
        // The courier is on its way soon, or stays.
        for frame in 0..3600 {
            let stays = frame > 300 && distance(courier(screen), home) < 100;
            if slot(screen).is_some() || stays {
                break;
            }
            screen.settle();
        }
        slot(screen).is_some()
    };
    expect_toggle(&mut screen, MAIN_MAP[3], brings, [true, false]);
}

#[test]
fn the_settings_of_the_devices_reach_the_window_and_the_cursor() {
    let _gpu = super::gpu_permit();
    let pack = playable_showcase_pack_dir(native_harness());
    let mut screen = Screen::with_menu(pack, SQUAD_SIZE);
    // A display with two pixels for each of a usual one has a cursor twice as large.
    let side = |screen: &mut Screen| screen.presenter.cursor_side(2.0);
    let large = side(&mut screen);
    expect_toggle(&mut screen, DEVICES[0], side, [large, large / 2]);
    change(
        &mut screen,
        &[(DEVICES[0], To::Toggled), (DEVICES[1], To::Slid(99))],
    );
    let own = side(&mut screen);
    expect_that(
        (large, own),
        own > large / 2,
        "the slider makes the cursor larger",
    );

    let mut told = |changes: &[Change]| {
        screen.presenter.drain_host_commands();
        change(&mut screen, changes);
        let mut told = screen.presenter.drain_host_commands();
        told.retain(|command| !matches!(command, HostCommand::SetCursor(_)));
        told
    };
    let seen = [
        told(&[(DEVICES[2], To::Option("window"))]),
        told(&[(DEVICES[2], To::Option("coop_fullscreen"))]),
    ];
    let wanted = [false, true].map(|is_full| vec![HostCommand::SetFullscreen(is_full)]);
    expect(
        seen,
        Expected::contract("the window leaves the full screen and fills it", wanted),
    );
    let seen = [(); 2].map(|()| told(&[(DEVICES[3], To::Toggled)]));
    let modes = seen.iter().flatten().filter_map(|command| match command {
        HostCommand::SetPresentMode(mode) => Some(*mode),
        _ => None,
    });
    let modes: Vec<_> = modes.collect();
    expect_that(
        &modes,
        modes.len() == 2 && modes[0] != modes[1],
        "the picture waits or not",
    );
}

/// What is done again and again to hear a part of the sound.
type Ask<'a> = &'a dyn Fn(&mut Screen);

/// The loudest sample of the next two seconds.
fn loudness(screen: &mut Screen, ask: impl Fn(&mut Screen)) -> f32 {
    use gemdota_audio::SAMPLE_RATE;
    wait(screen, 90);
    let supervisor = screen.presenter.supervisor_mut();
    let mut reader = supervisor.attach(SAMPLE_RATE, 2).expect("attach a reader");
    let mut block = vec![0.0_f32; SAMPLE_RATE as usize / 60 * 2];
    for _ in 0..8 {
        reader.fill(&mut block);
        screen.settle();
    }
    let mut peak = 0.0_f32;
    for frame in 0..180 {
        if frame % 40 == 0 {
            ask(screen);
        }
        screen.settle();
        reader.fill(&mut block);
        peak = block
            .iter()
            .fold(peak, |peak, sample| peak.max(sample.abs()));
    }
    peak
}

#[test]
fn each_volume_silences_its_own_part_of_the_sound() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    let [all, game, music, voice, ..] = SOUND;
    let silent = To::Slid(0);
    let full = To::Slid(100);
    let speaks = |screen: &mut Screen| {
        let to = beside(hero(screen).pos, [0, 150]);
        screen.order(Action::Move(to));
    };
    let casts = |screen: &mut Screen| {
        let there = Target::Pos(beside(hero(screen).pos, [300, 0]));
        screen.order(Action::Cast(dotaoss_proto::AbilitySlot::of::<0>(), there));
    };
    let nothing = |_: &mut Screen| {};
    // Each part alone, then without its own volume, and all of it without that of all.
    let parts: [(&str, [&'static str; 2], Ask); 3] = [
        (game, [music, voice], &casts),
        (voice, [game, music], &speaks),
        (music, [game, voice], &nothing),
    ];
    for (own, others, ask) in parts {
        let own = SOUND.into_iter().find(|name| *name == own).unwrap();
        change(&mut screen, &others.map(|other| (other, silent)));
        let alone = loudness(&mut screen, ask);
        change(&mut screen, &[(own, silent)]);
        let without = loudness(&mut screen, ask);
        change(&mut screen, &[(own, full), (all, silent)]);
        let without_all = loudness(&mut screen, ask);
        change(
            &mut screen,
            &[(all, full), (others[0], full), (others[1], full)],
        );
        expect_that(
            (own, alone, without, without_all),
            alone > 1e-3 && without < 1e-5 && without_all < 1e-5,
            "it is heard alone, and not without its own volume or that of all",
        );
    }
}

/// Whether the hero answers an order, and whether it says a word of its fall.
fn speaks(screen: &mut Screen) -> [bool; 2] {
    let is_heard = |screen: &mut Screen| {
        let sounded = screen.presenter.client_mut().take_sounded();
        sounded.iter().any(|sound| sound.event.contains("furi_"))
    };
    begin_again(screen);
    wait(screen, 180);
    is_heard(screen);
    screen.order(Action::Move(beside(hero(screen).pos, FREE_WAY)));
    wait(screen, 60);
    let answers = is_heard(screen);
    wait(screen, 180);
    fell(screen);
    wait(screen, 60);
    let falls = is_heard(screen);
    screen.act(Action::Cheat(Cheat::Respawn));
    wait(screen, 60);
    [answers, falls]
}

#[test]
fn a_hero_says_as_much_as_is_chosen() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    let mut seen = vec![speaks(&mut screen)];
    for choice in ["1", "0", "2"] {
        change(&mut screen, &[(SOUND[4], To::Choice(choice))]);
        seen.push(speaks(&mut screen));
    }
    let wanted = [[true; 2], [false, true], [false; 2], [true; 2]];
    let what =
        "whether it answers, and whether it says a word as it falls: all, of events, nothing";
    expect(seen, Expected::contract(what, wanted.to_vec()));
}

/// A recording in which another player writes something every five seconds.
fn talk() -> Vec<u8> {
    let scratch = Scratch::new("settings_of_chat");
    let path = scratch.join("match.drp");
    let server = Server::demo_recording(path.clone());
    let [mut left, mut right] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    for _ in 0..3 {
        for _ in 0..150 {
            Client::step(&mut left, &mut right);
        }
        let (audience, text) = (Audience::All, "glhf".into());
        left.act(Input::Chat { audience, text });
    }
    for _ in 0..60 {
        Client::step(&mut left, &mut right);
    }
    left.act(Input::Leave);
    right.act(Input::EndTurn);
    left.until("the match ends", |app| {
        matches!(app.phase(), Phase::Ended(_))
    });
    // It has written the whole of it once it has ended itself.
    drop(server);
    std::fs::read(&path).expect("the server wrote it")
}

#[test]
fn a_line_of_another_player_is_heard_only_if_chosen() {
    let _gpu = super::gpu_permit();
    let session = Match::recording(talk(), at(0), Perspective::Spectator);
    let pack = playable_showcase_pack_dir(native_harness());
    let mut screen = Screen::of(session.expect("open the recording"), pack, SQUAD_SIZE);
    let lines = |screen: &Screen| screen.presenter.match_snapshot(at(screen.now)).chat.len();
    let is_heard = |screen: &mut Screen| {
        let before = lines(screen);
        screen.presenter.client_mut().take_sounded();
        for _ in 0..900 {
            if lines(screen) > before {
                break;
            }
            screen.settle();
        }
        expect_that(before, lines(screen) > before, "another line comes");
        wait(screen, 10);
        let sounded = screen.presenter.client_mut().take_sounded();
        sounded.iter().any(|sound| sound.event.starts_with("Chat."))
    };
    expect_toggle(&mut screen, SOUND[5], is_heard, [false, true]);
}

/// What the window shows of each setting as it comes.
pub(super) fn values(screen: &Screen) -> Vec<(String, String)> {
    let ui = screen.ui();
    let is_on = |id: PanelId| ui.panel(id).unwrap().state.selected;
    let text = |id: PanelId, name: &str| {
        let shown = ui.resolve(id, name).ok().map(|id| ui.panel(id).unwrap());
        shown.and_then(|row| row.text.clone()).unwrap_or_default()
    };
    let value = |field: Field| {
        let shown = match &field.kind {
            FieldKind::Check => is_on(field.panel).to_string(),
            FieldKind::Choice(choices) => {
                let mut chosen = choices.iter().filter(|(id, _)| is_on(*id));
                chosen
                    .next()
                    .map_or_else(String::new, |(_, value)| value.clone())
            }
            FieldKind::Slider { .. } => text(field.panel, "Value"),
            FieldKind::Key => {
                let value = ui
                    .resolve(field.panel, "value")
                    .ok()
                    .map(|id| ui.panel(id).unwrap());
                // The keys of the ability bar have a label without a name.
                let is_key = |row: &&gemdota_ui::Panel| {
                    row.classes.iter().any(|class| class.ends_with("Hotkey"))
                };
                let inside = ui.descendants(field.panel).unwrap();
                let shown = value.or_else(|| inside.iter().find(is_key));
                shown.and_then(|row| row.text.clone()).unwrap_or_default()
            }
            FieldKind::DropDown => {
                let options = ui.dropdown_options(field.panel).unwrap().iter();
                let mut chosen = options.filter(|&&id| is_on(id));
                let chosen = chosen
                    .next()
                    .and_then(|&id| ui.panel(id).unwrap().name.clone());
                chosen.unwrap_or_default()
            }
        };
        (field.name, shown)
    };
    screen
        .presenter
        .client()
        .shown_settings()
        .into_iter()
        .map(value)
        .collect()
}

/// The settings in the order of the window, with what a client of build 7029 that was never set up
/// has in force: read from its console, and from its window what no variable of the console has: the
/// keys, the way it fills the screen, and that it does not wait for the display. Only that it fills the
/// screen that way could come from how it was started for the film, without a frame.
#[rustfmt::skip]
const FRESH: [(&str, &str); 117] = [
    ("AbilityPrimary1", "Q"),
    ("AbilityPrimary2", "W"),
    ("AbilityPrimary3", "E"),
    ("AbilitySecondary1", "D"),
    ("AbilitySecondary2", "F"),
    ("AbilityUltimate", "R"),
    ("DefaultAbilityQuickcastCheckBox", "false"),
    ("Inventory1", "Z"),
    ("Inventory2", "X"),
    ("Inventory3", "C"),
    ("Inventory4", "V"),
    ("Inventory5", "B"),
    ("Inventory6", "N"),
    ("DefaultItemQuickcastCheckBox", "false"),
    ("InventoryNeutral", ""),
    ("InventoryTP", "T"),
    ("HeroSelect", "F1"),
    ("SelectAll", ""),
    ("HeroAttack", "A"),
    ("HeroHold", "H"),
    ("LearnAbilities", "O"),
    ("LearnStats", "U"),
    ("TalentUpgradeStatLeft", "1"),
    ("TalentUpgradeStatRight", "2"),
    ("TalentUpgradeAttribute", "3"),
    ("HeroMove", "M"),
    ("HeroMoveDirection", ""),
    ("HeroPatrol", ""),
    ("HeroStop", "S"),
    ("SelectAllOthers", ""),
    ("ActivateGlyph", "J"),
    ("ActivateRadar", "P"),
    ("ScoreboardToggle", "`"),
    ("Pause", "F9"),
    ("CourierSelect", "F2"),
    ("CourierDeliver", "F3"),
    ("CourierBurst", ""),
    ("CourierShield", ""),
    ("PurchaseQuickbuy", "F5"),
    ("PurchaseSticky", "F8"),
    ("ShopToggle", "F4"),
    ("ControlGroupCycle", "TAB"),
    ("ControlGroup1", "1"),
    ("ControlGroup3", "3"),
    ("ControlGroup5", "5"),
    ("ControlGroup7", "7"),
    ("ControlGroup9", "9"),
    ("ControlGroupCyclePrev", ""),
    ("ControlGroup2", "2"),
    ("ControlGroup4", "4"),
    ("ControlGroup6", "6"),
    ("ControlGroup8", "8"),
    ("ControlGroup10", "0"),
    ("SelectAlly1", ""),
    ("SelectAlly3", ""),
    ("SelectAlly5", ""),
    ("SelectAlly2", ""),
    ("SelectAlly4", ""),
    ("CameraUp", "UP"),
    ("CameraDown", "DOWN"),
    ("CameraLeft", "LEFT"),
    ("CameraRight", "RIGHT"),
    ("CameraZoomIn", "MWHEELUP"),
    ("CameraZoomOut", "MWHEELDOWN"),
    ("ChatTeam", "RETURN"),
    ("ChatGlobal", "SHIFT-RETURN"),
    ("dota_quickcast_onkeydown", "true"),
    ("dota_player_add_summoned_to_selection", "false"),
    ("dota_player_multipler_orders", "false"),
    ("dota_selection_groups", "true"),
    ("dota_player_teleport_requires_halt", "true"),
    ("dota_player_channels_require_stop", "false"),
    ("dota_player_interaction_channels_require_stop", "false"),
    ("dota_ability_quick_cast", "true"),
    ("dota_item_double_tap_self_cast", "true"),
    ("dota_smart_doubletap", "true"),
    ("dota_settings_quick_target_attack", "false"),
    ("dota_settings_quick_move", "false"),
    ("dota_continue_click_movement_after_cast_cancel", "true"),
    ("cl_dota_alt_unit_movetodirection", "false"),
    ("dota_force_right_click_attack", "0"),
    ("dota_ability_self_cast_timeout", "0.60"),
    ("dota_minimap_primary_option", "1"),
    ("dota_minimap_secondary_option", "0"),
    ("dota_minimap_background_option", "1"),
    // Standard Dota 2 defaults to the minimap and Hero Demo panel on the left ("0") and the shop
    // on the right, unlike the raw offline console default of "1".
    ("dota_minimap_position_option", "0"),
    ("dota_hud_extra_large_minimap", "false"),
    ("dota_minimap_hero_size", "100%"),
    ("dota_minimap_misclick_time", "0.20"),
    ("dota_camera_edgemove", "true"),
    ("dota_reset_camera_on_spawn", "true"),
    ("dota_camera_disable_zoom", "false"),
    ("dota_camera_hold_select_to_follow", "false"),
    ("dota_camera_speed", "3000"),
    ("dota_shop_search_autofocus", "false"),
    ("dota_courier_autodeliver", "true"),
    ("dota_hud_disable_damage_numbers", "false"),
    ("dota_hud_colorblind", "false"),
    ("dota_alt_shows_neutral_spawn_boxes", "true"),
    ("dota_alt_shows_tower_attack_range", "true"),
    ("AutoCursorScaleButton", "true"),
    ("cl_cursor_scale", "100%"),
    ("DisplayModeDropDown", "coop_fullscreen"),
    ("VSyncToggle", "false"),
    ("volume", "100%"),
    ("snd_gamevolume", "100%"),
    ("snd_musicvolume", "100%"),
    ("snd_gamevoicevolume", "100%"),
    ("chat_sound", "false"),
    ("dota_speech_level", "2"),
    // The one that is not as filmed: the game has no key for it, and here SPACE stops a recording.
    ("SpectatorPause", "SPACE"),
    ("SpectatorScoreboard", "`"),
    ("SpectatorFOWBoth", "F1"),
    ("SpectatorFOWRadient", "F2"),
    ("SpectatorFOWDire", "F3"),
    ("SpectatorIncreaseReplaySpeed", "="),
    ("SpectatorDecreaseReplaySpeed", "-"),
];

#[test]
fn the_settings_come_with_the_values_of_a_fresh_client() {
    let _gpu = super::gpu_permit();
    let pack = playable_showcase_pack_dir(native_harness());
    let mut screen = Screen::with_menu(pack, SQUAD_SIZE);
    screen.presenter.open_settings(true);
    wait(&mut screen, 20);
    for page in 0..9 {
        screen.save(&format!("settings_page_{page}"));
        screen.wheel(-8);
        wait(&mut screen, 20);
    }
    let ui = screen.ui();
    let ultimate = ui
        .resolve(ui.root(), "AbilityUltimate")
        .expect("the slot of the ultimate");
    let inside = ui.descendants(ultimate).unwrap().iter();
    let words = inside.filter_map(|row| row.text.as_deref());
    // After them come those that show only while a key is chosen.
    expect(
        words.take(2).collect::<Vec<_>>(),
        Expected::contract("its word and its key, as filmed", vec!["ULT", "R"]),
    );
    let fresh = FRESH.map(|(name, value)| (name.to_owned(), value.to_owned()));
    expect(
        values(&screen),
        Expected::contract("what the game comes with", fresh.to_vec()),
    );
}

/// Its letters get darker from top to bottom, all of them together.
#[test]
fn the_heading_of_a_page_has_the_gradient_of_the_game() {
    let _gpu = super::gpu_permit();
    let pack = playable_showcase_pack_dir(native_harness());
    let mut screen = Screen::with_menu(pack, SQUAD_SIZE);
    screen.presenter.open_settings(true);
    wait(&mut screen, 20);
    // HOTKEYS stands there, in build 7029 as well. Only what is well inside a letter counts.
    let row = |y: usize| {
        let colours = screen.colours([695, y, 131, 1]);
        let lit: Vec<_> = colours.iter().filter(|colour| colour[2] > 150).collect();
        [0, 1, 2].map(|n| {
            let sum: usize = lit.iter().map(|colour| usize::from(colour[n])).sum();
            (sum / lit.len().max(1)) as i32
        })
    };
    let filmed = [
        (56, [92, 154, 240]),
        (60, [87, 148, 234]),
        (64, [82, 143, 228]),
        (68, [78, 138, 222]),
        (71, [75, 137, 224]),
    ];
    for (y, filmed) in filmed {
        let seen = row(y);
        let far = (0..3).map(|n| (seen[n] - filmed[n]).abs()).max().unwrap();
        expect_that(
            (y, seen, filmed),
            far <= 12,
            "a row of the heading is as in the film",
        );
    }
}

/// Rows that are left out take neither the name of their page nor the width of the others along.
#[test]
fn the_page_of_hotkeys_is_laid_out_as_in_the_game_without_what_it_leaves_out() {
    let _gpu = super::gpu_permit();
    let pack = playable_showcase_pack_dir(native_harness());
    let mut screen = Screen::with_menu(pack, SQUAD_SIZE);
    screen.presenter.open_settings(true);
    wait(&mut screen, 90);
    screen.save("hotkeys_page");
    let ui = screen.ui();
    let bar = ui.resolve(ui.root(), "AbilitiesHotkeysSection").unwrap();
    let shown = ui.descendants(bar).unwrap().iter();
    let shown = shown.filter(|row| row.geometry.visible);
    let heading = shown
        .clone()
        .find(|row| row.text.as_deref() == Some("ABILITIES & ITEMS"));
    let tabs = shown.filter(|row| row.classes.iter().any(|class| class == "SettingsTabButton"));
    expect(
        (place_of(ui, bar), heading.is_some(), tabs.count()),
        Expected::contract(
            "the bar of the abilities has its heading, and not the pages of units that there are not",
            ([648, 97, 942, 214], true, 0),
        ),
    );
    // Filmed: the dark mark of the game with a fire behind it, seen through its three holes.
    let colour = |x: usize, y: usize| median(&screen, [x - 2, y - 2, 5, 5]);
    for (x, y) in [(744, 244), (716, 262), (762, 220)] {
        let seen = colour(x, y);
        expect_that(
            (x, y, seen),
            seen[0] > 100 && seen[2] < 60,
            "fire in a hole of the mark",
        );
    }
    for (x, y) in [(720, 212), (772, 258), (750, 205)] {
        let seen = colour(x, y);
        expect_that(
            (x, y, seen),
            seen.iter().all(|&c| c < 40),
            "the mark is dark",
        );
    }
    for name in ["ScoreboardToggle", "Pause", "HeroSelect", "HeroMove"] {
        let field = field(&screen, name);
        let ui = screen.ui();
        let button = ui.resolve(field.panel, "LabelFXContainer").unwrap();
        let [left, _, width, _] = place_of(ui, field.panel);
        let [at, _, key, _] = place_of(ui, button);
        let seen = [width, at - left, key];
        let filmed = [439, 307, 132];
        let is_near = seen.iter().zip(filmed).all(|(a, b)| a.abs_diff(b) <= 1);
        expect_that(
            (name, seen),
            is_near,
            "a name of 307 pixels and a key of 132",
        );
    }
}

/// Filmed. The layout has other words for these, which the game leaves for those of the key.
#[test]
fn a_row_has_the_name_that_the_game_has_for_its_key() {
    let _gpu = super::gpu_permit();
    let pack = playable_showcase_pack_dir(native_harness());
    let mut screen = Screen::with_menu(pack, SQUAD_SIZE);
    screen.presenter.open_settings(true);
    wait(&mut screen, 30);
    let filmed = [
        ("CourierDeliver", "Deliver Items"),
        ("ControlGroupCyclePrev", "Previous Unit"),
        ("SpectatorPause", "Pause"),
        ("SpectatorScoreboard", "Scoreboard"),
        ("SpectatorFOWBoth", "FOW Both Teams"),
        ("SpectatorFOWRadient", "FOW Radiant"),
        ("SpectatorFOWDire", "FOW Dire"),
    ];
    let ui = screen.ui();
    let seen = filmed.map(|(key, _)| {
        let mut inside = ui.descendants(field(&screen, key).panel).unwrap().iter();
        let name = inside.find(|row| {
            let mut classes = row.classes.iter();
            classes.any(|class| class == "BindingRowLabel")
        });
        (
            key,
            name.and_then(|row| row.text.clone()).unwrap_or_default(),
        )
    });
    let filmed = filmed.map(|(key, name)| (key, name.to_owned()));
    expect(seen, Expected::contract("the names on the film", filmed));
}

#[test]
fn nothing_is_offered_that_no_test_here_changes() {
    let _gpu = super::gpu_permit();
    let pack = playable_showcase_pack_dir(native_harness());
    let screen = Screen::with_menu(pack, SQUAD_SIZE);
    let shown = screen.presenter.client().shown_settings().into_iter();
    let shown = shown.filter(|field| field.kind != FieldKind::Key);
    let shown: BTreeSet<_> = shown.map(|field| field.name).collect();
    let tested = MATCH_SETTINGS.iter().copied().flatten();
    let tested: BTreeSet<_> = tested.map(|name| (*name).to_owned()).collect();
    expect(
        shown,
        Expected::contract("the settings of the tests above", tested),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::super::{hud_heroes::demo_pack_dir, screen::look_at_page};
    use super::*;
    use gemdota_testkit::capture::PlayedPage;

    const SCREEN: [u32; 2] = [1920, 1080];
    const ASIDE: [u32; 2] = [960, 700];

    fn mean_diff(a: &[[u8; 3]], b: &[[u8; 3]]) -> f32 {
        let total: usize = a
            .iter()
            .zip(b)
            .flat_map(|(x, y)| (0..3).map(move |n| usize::from(x[n].abs_diff(y[n]))))
            .sum();
        total as f32 / (3 * a.len().max(1)) as f32
    }

    fn hud_layout(screen: &Screen) -> (bool, bool, bool, bool, [[usize; 4]; 3]) {
        let ui = screen.ui();
        let on_right = |panel: PanelId| {
            let row = ui.panel(panel).expect("panel exists");
            expect_that(&row.name, row.geometry.visible, "the panel is shown");
            let bounds = row.geometry.bounds();
            let center_q6 = bounds.origin[0].raw() + bounds.size[0].raw() / 2;
            center_q6 > 960 * 64
        };
        let minimap_panel = ui.resolve(ui.root(), "minimap").expect("a minimap");
        let demo_root = ui
            .resolve(ui.root(), "HudHeroDemoRoot")
            .expect("the demo panel");
        let demo_panel = ui
            .resolve(demo_root, "SpawnUnitsCategory")
            .expect("the spawn section of the demo panel");
        let quickbuy = ui.resolve(ui.root(), "quickbuy").expect("the shop dock");
        let shop_button = ui.resolve(quickbuy, "ShopButton").expect("the shop button");
        let flipped = ui
            .panel(ui.root())
            .expect("hud root")
            .classes
            .iter()
            .any(|class| class == "HUDFlipped");
        let regions = [
            minimap(screen),
            place_of(ui, demo_panel),
            place_of(ui, shop_button),
        ];
        (
            flipped,
            on_right(minimap_panel),
            on_right(demo_panel),
            on_right(quickbuy),
            regions,
        )
    }

    /// Clicks the HUD settings gear, navigates to `dota_minimap_position_option` via the settings
    /// sidebar, chooses `choice`, and closes Settings with Escape on both native twin and browser.
    fn choose_minimap_side(twin: &mut Screen, page: &mut PlayedPage, choice: &str) {
        let gear = twin.middle_of(&["MenuButtons", "SettingsButton"]);
        press_at(twin, gear);
        wait(twin, 30);
        page.click(gear).expect("open settings in browser");
        page.frames(30).expect("let settings open");

        let (sec_btn, sub_btn) = {
            let ui = twin.ui();
            let body = ui.resolve(ui.root(), "SettingsBody").expect("SettingsBody");
            let target = field(twin, MINIMAP[0]).panel;
            let chain: Vec<PanelId> =
                std::iter::successors(Some(target), |&id| ui.panel(id).unwrap().parent).collect();
            let sec_pos = chain
                .iter()
                .position(|&id| ui.panel(id).unwrap().parent == Some(body))
                .expect("setting inside a section");
            let section = chain[sec_pos];
            let sections: Vec<PanelId> = ui
                .descendants(body)
                .unwrap()
                .iter()
                .filter(|p| p.parent == Some(body) && p.attr("section").is_some())
                .map(|p| p.id)
                .collect();
            let n = sections
                .iter()
                .position(|&id| id == section)
                .expect("section index");
            let subs: Vec<PanelId> = ui
                .descendants(section)
                .unwrap()
                .iter()
                .filter(|p| {
                    p.parent == Some(section)
                        && p.attr("subsection").is_some()
                        && p.attr("exclude_navigation") != Some("true")
                })
                .map(|p| p.id)
                .collect();
            let m = chain
                .iter()
                .find_map(|id| subs.iter().position(|sub| sub == id));
            (
                format!("Section{n}"),
                m.map(|m| format!("SubSection{n}_{m}")),
            )
        };

        let sec_px = twin.middle_of(&[&sec_btn, "SectionButton"]);
        press_at(twin, sec_px);
        wait(twin, 15);
        page.click(sec_px).expect("select settings section");
        page.frames(15).expect("let section open");

        if let Some(sub_btn) = sub_btn {
            let sub_px = twin.middle_of(&[&sub_btn, "SubSectionButton"]);
            press_at(twin, sub_px);
            wait(twin, 15);
            page.click(sub_px).expect("select minimap subsection");
            page.frames(15).expect("let subsection scroll");
        }

        let radio = {
            let setting = field(twin, MINIMAP[0]);
            let FieldKind::Choice(choices) = setting.kind else {
                panic!("dota_minimap_position_option must be a choice");
            };
            let id = choices
                .iter()
                .find(|(_, value)| value == choice)
                .unwrap_or_else(|| panic!("missing minimap choice {choice}"))
                .0;
            let [x, y, _, height] = place_of(twin.ui(), id);
            [(x + 12) as u32, (y + height / 2) as u32]
        };
        press_at(twin, radio);
        wait(twin, 15);
        page.click(radio).expect("choose minimap side in browser");
        page.frames(15).expect("let minimap choice apply");

        tap(twin, "Escape", BARE);
        wait(twin, 30);
        page.key("Escape", "Escape")
            .expect("close settings in browser");
        page.frames(30).expect("let settings close");
        twin.hand(Gesture::Move, ASIDE);
        wait(twin, 20);
        page.point(ASIDE).expect("park pointer away");
        page.frames(20).expect("let HUD settle");
    }

    /// A fresh browser opens Hero Demo with the minimap and demo panel on the left and the shop
    /// on the right, flips all three cleanly when `dota_minimap_position_option` is set to `"1"`,
    /// and restores them cleanly on `"0"`.
    #[test]
    fn the_minimap_and_demo_panel_start_on_the_left_and_flip_in_a_browser() {
        let _gpu = super::super::gpu_permit();
        let pack = demo_pack_dir();
        let mut twin = Screen::with_menu(pack, SCREEN);
        twin.play_demo(HeroId::AXE);
        twin.hand(Gesture::Move, ASIDE);
        wait(&mut twin, 30);

        let mut page = PlayedPage::open(pack, "&mode=demo&hero=axe", SCREEN)
            .expect("open fresh Hero Demo in a browser");
        page.point(ASIDE).expect("park pointer away");
        page.frames(30).expect("let fresh Hero Demo settle");

        let (fl0, mm0, dm0, sh0, left_regions) = hud_layout(&twin);
        expect(
            (fl0, mm0, dm0, sh0),
            Expected::contract(
                "fresh client: HUDFlipped off, minimap left, demo panel left, shop right",
                (false, false, false, true),
            ),
        );
        let page_left = look_at_page(&mut page, "minimap_default_left", SCREEN);
        let left_diffs = left_regions.map(|part| mean_diff(&page_left(part), &twin.colours(part)));
        expect_that(
            left_diffs,
            left_diffs.iter().all(|&d| d < 12.0),
            "browser fresh left layout matches native minimap, demo panel, and shop",
        );

        choose_minimap_side(&mut twin, &mut page, "1");
        let (fl1, mm1, dm1, sh1, right_regions) = hud_layout(&twin);
        expect(
            (fl1, mm1, dm1, sh1),
            Expected::contract(
                "choice 1: HUDFlipped on, minimap right, demo panel right, shop left",
                (true, true, true, false),
            ),
        );
        let page_right = look_at_page(&mut page, "minimap_flipped_right", SCREEN);
        let right_diffs =
            right_regions.map(|part| mean_diff(&page_right(part), &twin.colours(part)));
        expect_that(
            right_diffs,
            right_diffs.iter().all(|&d| d < 12.0),
            "browser flipped right layout matches native minimap, demo panel, and shop",
        );

        // Verify the browser canvas itself visibly swapped both sides (minimap, demo panel, shop).
        let swap_deltas = [
            mean_diff(&page_left(left_regions[0]), &page_right(left_regions[0])),
            mean_diff(&page_left(left_regions[1]), &page_right(left_regions[1])),
            mean_diff(&page_left(right_regions[1]), &page_right(right_regions[1])),
            mean_diff(&page_left(left_regions[2]), &page_right(left_regions[2])),
        ];
        expect_that(
            swap_deltas,
            swap_deltas.iter().all(|&d| d > 20.0),
            "flipping to right visibly moves minimap, demo panel, and shop on the browser canvas",
        );

        choose_minimap_side(&mut twin, &mut page, "0");
        let (fl2, mm2, dm2, sh2, restored_regions) = hud_layout(&twin);
        expect(
            (fl2, mm2, dm2, sh2, restored_regions),
            Expected::contract(
                "choice 0 restores left layout cleanly",
                (false, false, false, true, left_regions),
            ),
        );
        let page_restored = look_at_page(&mut page, "minimap_restored_left", SCREEN);
        let restored_diffs =
            restored_regions.map(|part| mean_diff(&page_restored(part), &twin.colours(part)));
        expect_that(
            restored_diffs,
            restored_diffs.iter().all(|&d| d < 12.0),
            "browser restored left layout matches native minimap, demo panel, and shop",
        );
        expect(
            page.errors().expect("read browser console"),
            Expected::contract("zero browser console or page errors", Vec::<String>::new()),
        );
    }
}
