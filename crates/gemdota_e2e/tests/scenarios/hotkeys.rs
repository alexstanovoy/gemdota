//! Every key that the window of settings offers, bound to another there with the mouse: the old key does
//! nothing from then on, and the new one does the very thing that this key is for.
use super::{
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    hud_demo::{cell, item, open_shop, take, wait},
    hud_heroes::place_of,
    screen::{Screen, at},
    settings::{
        HANDS, MIDDLE, SQUAD_SIZE, To, begin_again, beside, bring, change, field, hero, pixel,
        press_at,
    },
    squads::{
        BARE, call_treants, demo_of, distance, give, hand, looked_at, named, own_hero, tap, units,
    },
};
use dotaoss_proto::{Cheat, EntityId, HeroId, Team, UnitKind, Vec2};
use gemdota_engine::api::{Action, Control, Gesture, GroupAct, Input, Perspective, Speed};
use gemdota_feed::Match;
use gemdota_present::Modifiers;
use gemdota_testkit::{Expected, expect};
use gemdota_ui::menu::FieldKind;
use std::collections::BTreeSet;

/// A key that nothing is bound to as the game comes.
const FREE: &str = "F7";
/// What there is to notice of a press.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Seen {
    /// What the match was asked for and took, without what only changes the hand.
    orders: Vec<String>,
    hand: Vec<EntityId>,
    active: Option<EntityId>,
    /// The panels that are open while the key is down.
    open: Vec<&'static str>,
    /// Which way the camera goes: to the right, up the map, and away from the ground.
    camera: [i32; 3],
    /// What a watcher sees, how fast, and whether it stands still.
    watched: Option<(Perspective, Speed, bool)>,
    /// Whether the player was told that it cannot be done.
    is_refused: bool,
}

/// What a key is for, as the change that it makes to what is seen without any.
type Does = fn(&mut Seen, &Facts);

struct Row {
    name: &'static str,
    /// What the hand presses after the key.
    then: Then,
    ready: fn(&mut Screen, &Facts),
    does: Does,
}

#[derive(Clone, Copy)]
enum Then {
    Ground,
    FirstKey,
}

/// Two places of open ground, off the spot where the hero comes into the match. The hero stands on one of
/// them at most.
const PLACES: [[i32; 2]; 2] = [[-450, 150], [-50, 450]];

const fn row(name: &'static str, does: Does) -> Row {
    Row {
        name,
        then: Then::Ground,
        ready: |_, _| {},
        does,
    }
}

const fn row_after(name: &'static str, ready: fn(&mut Screen, &Facts), does: Does) -> Row {
    Row {
        name,
        then: Then::Ground,
        ready,
        does,
    }
}

/// Who and what is there, known without any key.
#[derive(Default)]
struct Facts {
    /// Where the hero came into the match.
    home: Vec2,
    hero: Option<EntityId>,
    courier: Option<EntityId>,
    /// The units that the hero called, in the order that TAB takes them.
    called: Vec<EntityId>,
    /// The heroes of the side by their places in the top bar.
    side: Vec<EntityId>,
    /// The units of each control group.
    groups: Vec<Vec<EntityId>>,
    /// The orders of the left button of the lowest talents, and of the right one of the next.
    talents: [String; 2],
}

impl Facts {
    fn of(screen: &Screen) -> Self {
        Self {
            home: hero(screen).pos,
            hero: Some(own_hero(screen)),
            ..Self::default()
        }
    }
}

/// What an order says of the place that the pointer is at.
const THERE: &str = "there";

fn order(seen: &mut Seen, order: &str) {
    seen.orders = vec![order.to_owned()];
}

fn take_in_hand(seen: &mut Seen, units: &[EntityId], active: Option<EntityId>) {
    seen.hand = units.to_vec();
    seen.hand.sort();
    seen.active = active;
}

/// An input as it is written, without the frame that it was given on.
fn without_stamp(input: &str) -> String {
    let Some((before, rest)) = input.split_once("Presented {") else {
        return input.to_owned();
    };
    let mut depth = 1;
    let end = rest.find(|c| {
        depth += i32::from(c == '{') - i32::from(c == '}');
        depth == 0
    });
    let after = &rest[end.expect("a whole stamp") + 1..];
    let after = after.trim_start_matches(", ");
    let whole = format!("{}{after}", before.trim_end_matches("shown: "));
    let bare = whole
        .strip_prefix("Play(")
        .and_then(|all| all.strip_suffix(')'));
    bare.map_or(whole.clone(), str::to_owned)
}

/// The place on the ground to point at: the one that the hero is farther away from.
fn aim(screen: &Screen, facts: &Facts) -> Vec2 {
    let from = hero(screen).pos;
    let places = PLACES.map(|off| beside(facts.home, off));
    let farther = places
        .into_iter()
        .max_by_key(|&place| distance(place, from));
    farther.expect("two places")
}

/// An order with [`THERE`] for a place that is where the pointer was, as well as pixels tell.
fn with_there(order: &str, aimed: Vec2) -> String {
    let Some((before, rest)) = order.split_once("Vec2 { x: ") else {
        return order.to_owned();
    };
    let (place, after) = rest.split_once(" }").expect("a whole place");
    let mut sides = place.split(", y: ").map(|side| side.parse::<f64>());
    let mut side = || sides.next().expect("two sides").expect("a number") as i32;
    let place = Vec2::from_ints(side(), side());
    if distance(place, aimed) > 12 {
        return order.to_owned();
    }
    format!("{before}{THERE}{after}")
}

/// What was ordered since the last call. What changes the hand alone is seen by the hand.
fn orders(screen: &mut Screen) -> Vec<String> {
    let of_the_hand = [
        "Select",
        "ToggleSelect",
        "SelectGroup",
        "SelectAll",
        "Group",
        "CycleSelected",
    ];
    let taken = screen.presenter.client_mut().take_ordered().into_iter();
    let taken = taken.filter(|input| {
        let name = input.split(['(', ' ', '{']).next().unwrap();
        !of_the_hand.contains(&name.trim_end_matches("Prev")) && name != "Rules"
    });
    taken.map(|input| without_stamp(&input)).collect()
}

/// Presses the key that the window calls `label`, or lets go of it.
fn press_label(screen: &mut Screen, label: &str, is_down: bool) {
    let (modifiers, name) = match label.split_once('-') {
        Some(("SHIFT", name)) => (
            Modifiers {
                shift: true,
                ..BARE
            },
            name,
        ),
        _ => (BARE, label),
    };
    let code = match name {
        "MWHEELUP" | "MWHEELDOWN" => {
            if is_down {
                screen.wheel(if name == "MWHEELUP" { 1 } else { -1 });
            }
            return;
        }
        "UP" => "ArrowUp".to_owned(),
        "DOWN" => "ArrowDown".to_owned(),
        "LEFT" => "ArrowLeft".to_owned(),
        "RIGHT" => "ArrowRight".to_owned(),
        "RETURN" => "Enter".to_owned(),
        "SPACE" => "Space".to_owned(),
        "TAB" => "Tab".to_owned(),
        "`" => "Backquote".to_owned(),
        "=" => "Equal".to_owned(),
        "-" => "Minus".to_owned(),
        name if name.len() == 1 && name.as_bytes()[0].is_ascii_digit() => format!("Digit{name}"),
        name if name.len() == 1 => format!("Key{name}"),
        name => name.to_owned(),
    };
    screen.key(&code, modifiers, is_down);
}

fn open_panels(screen: &Screen) -> Vec<&'static str> {
    let client = screen.presenter.client();
    let hud = client.match_hud().expect("a match is on");
    let panels = [
        ("scoreboard", client.scores_open()),
        ("shop", client.shop_open()),
        ("talents", hud.talents_open()),
        ("chat", hud.chat_active()),
        ("settings", client.settings_open()),
    ];
    let open = panels.into_iter().filter(|(_, is_open)| *is_open);
    open.map(|(name, _)| name).collect()
}

fn camera(screen: &Screen) -> [i32; 3] {
    let place = looked_at(screen);
    let height = screen.presenter.camera().distance();
    [place.x.to_int(), place.y.to_int(), height.to_int()]
}

/// Everything closed, the hero in hand and in the middle, and nothing it does.
fn make_ready(screen: &mut Screen) {
    for _ in 0..3 {
        if !open_panels(screen).is_empty() {
            screen.key("Escape", BARE, true);
            screen.key("Escape", BARE, false);
            wait(screen, 2);
        }
    }
    let now = at(screen.now);
    if screen.presenter.settings_open() {
        screen.presenter.open_settings(false);
        wait(screen, 25);
    }
    let seat = screen.presenter.match_snapshot(now).authority.seat;
    if seat.is_some() {
        let own = own_hero(screen);
        select(screen, &[own]);
        screen.order(Action::Stop);
        screen.order(Action::Setup(Cheat::Refresh));
        // What was refused is told for two seconds.
        for _ in 0..200 {
            if !is_refused(screen) {
                break;
            }
            screen.settle();
        }
        screen.presenter.center_on_hero(at(screen.now));
        wait(screen, 10);
    }
}

/// Whether the line that tells why an order was refused is on the screen.
pub(super) fn is_refused(screen: &Screen) -> bool {
    let ui = screen.ui();
    let notice = ui.resolve(ui.root(), "ErrorMessages").expect("its place");
    let mut classes = ui.panel(notice).unwrap().classes.iter();
    classes.any(|class| class == "ShowErrorMsg")
}

pub(super) fn select(screen: &mut Screen, units: &[EntityId]) {
    let seen = screen.presenter.match_snapshot(at(screen.now));
    let stamp = seen.frame.as_ref().expect("a match is on").presented();
    give(screen, Input::SelectGroup(stamp, units.to_vec()));
}

/// Presses the key, if there is any, and what is to be pressed after it, and looks at all that came of
/// it.
fn act(screen: &mut Screen, facts: &Facts, key: Option<&str>, then: Then) -> Seen {
    screen.hand(Gesture::Move, MIDDLE);
    wait(screen, 2);
    orders(screen);
    let before = camera(screen);
    if let Some(key) = key {
        press_label(screen, key, true);
    }
    wait(screen, 6);
    let open = open_panels(screen);
    let after = camera(screen);
    let turned = std::array::from_fn(|n| {
        // One step of the wheel is eight units.
        let least = if n == 2 { 4 } else { 20 };
        let way = after[n] - before[n];
        if way.abs() < least { 0 } else { way.signum() }
    });
    if let Some(key) = key {
        press_label(screen, key, false);
    }
    wait(screen, 2);
    // Who a line of the chat is for is seen by what is sent.
    if open.contains(&"chat") {
        for code in ["KeyG", "Enter"] {
            screen.key(code, BARE, true);
            screen.key(code, BARE, false);
            wait(screen, 2);
        }
    }
    let is_seated = {
        let seen = screen.presenter.match_snapshot(at(screen.now));
        seen.authority.seat.is_some()
    };
    let aimed = is_seated.then(|| aim(screen, facts));
    let ground = aimed.map_or(MIDDLE, |place| pixel(screen, place, 0));
    if key.is_none_or(|_| !open.contains(&"shop")) {
        match then {
            Then::Ground => press_at(screen, ground),
            Then::FirstKey => tap(screen, "KeyQ", BARE),
        }
    }
    wait(screen, 15);
    let seen = screen.presenter.match_snapshot(at(screen.now));
    let playback = seen.playback.as_ref();
    let watched = playback.map(|playback| (playback.speed, playback.paused));
    let status = screen.presenter.transport_status(at(screen.now));
    let (hand, active) = if is_seated {
        hand(screen)
    } else {
        (Vec::new(), None)
    };
    let is_refused = is_refused(screen);
    let orders = orders(screen).into_iter();
    let orders = orders.map(|order| aimed.map_or(order.clone(), |at| with_there(&order, at)));
    Seen {
        orders: orders.collect(),
        hand,
        active,
        open,
        camera: turned,
        watched: watched
            .zip(status)
            .map(|((speed, paused), status)| (status.perspective, speed, paused)),
        is_refused,
    }
}

/// Binds what is offered under `name` to [`FREE`] with the mouse, and tells what the window called its
/// key before.
fn rebind(screen: &mut Screen, name: &str) -> Option<String> {
    let field = field(screen, name);
    screen.presenter.open_settings(true);
    wait(screen, 2);
    bring(screen, field.panel);
    let ui = screen.ui();
    let label = |id| {
        ui.panel(id)
            .unwrap()
            .text
            .clone()
            .filter(|text| !text.is_empty())
    };
    let button = ui.resolve(field.panel, "value").unwrap_or(field.panel);
    let mut inside = ui.descendants(field.panel).unwrap().iter();
    let hotkey = inside.find(|row| row.classes.iter().any(|class| class.ends_with("Hotkey")));
    let old = label(button).or_else(|| label(hotkey?.id));
    let [x, y, width, height] = place_of(ui, button);
    press_at(screen, [(x + width / 2) as u32, (y + height / 2) as u32]);
    screen.key(FREE, BARE, true);
    screen.key(FREE, BARE, false);
    screen.presenter.open_settings(false);
    wait(screen, 25);
    old
}

/// Binds each of the keys to another, and fails for each that does something on the old one, or
/// anything but what it is for on the new.
fn check(screen: &mut Screen, facts: &Facts, rows: &[Row]) {
    let mut wrong = Vec::new();
    for row in rows {
        let old = rebind(screen, row.name);
        let mut look = |key: Option<&str>| {
            make_ready(screen);
            (row.ready)(screen, facts);
            act(screen, facts, key, row.then)
        };
        let without = look(None);
        if let Some(old) = &old {
            let seen = look(Some(old));
            if seen != without {
                wrong.push(format!(
                    "{}: the old key {old} still does something\n  seen   {seen:?}\n  before {without:?}",
                    row.name
                ));
            }
        }
        let mut wanted = without.clone();
        (row.does)(&mut wanted, facts);
        let seen = look(Some(FREE));
        if seen != wanted || wanted == without {
            wrong.push(format!(
                "{}: the new key\n  does     {seen:?}\n  is for   {wanted:?}",
                row.name
            ));
        }
    }
    let wrong = wrong.join("\n");
    expect(
        wrong.as_str(),
        Expected::contract("each key does what it is for, and its old one nothing", ""),
    );
}

fn courier(screen: &Screen) -> EntityId {
    let own = units(screen);
    own.iter()
        .find(|unit| unit.kind == UnitKind::Courier)
        .expect("a courier")
        .id
}

// ---- a hero with all that keys cast ----

const CASTS: [Row; 14] = [
    row("AbilityPrimary1", |seen, _| {
        order(seen, "Cast(AbilitySlot(0), None)")
    }),
    row("AbilityPrimary2", |seen, _| {
        order(seen, "Cast(AbilitySlot(1), None)")
    }),
    row("AbilityPrimary3", |seen, _| {
        order(seen, "Cast(AbilitySlot(2), None)")
    }),
    row("AbilitySecondary1", |seen, _| {
        order(seen, "Cast(AbilitySlot(3), Pos(there))");
    }),
    row("AbilitySecondary2", |seen, _| {
        order(seen, "Cast(AbilitySlot(4), None)")
    }),
    row("Inventory1", |seen, _| {
        order(seen, "Use(ItemSlot(0), None)")
    }),
    row("Inventory2", |seen, _| {
        order(seen, "Use(ItemSlot(1), None)")
    }),
    row("Inventory3", |seen, _| {
        order(seen, "Use(ItemSlot(2), None)")
    }),
    row("Inventory4", |seen, _| {
        order(seen, "Use(ItemSlot(3), None)")
    }),
    row("Inventory5", |seen, _| {
        order(seen, "Use(ItemSlot(4), None)")
    }),
    row("Inventory6", |seen, _| {
        order(seen, "Use(ItemSlot(5), None)")
    }),
    row("InventoryTP", |seen, _| {
        order(seen, "Use(ItemSlot(15), Pos(there))");
    }),
    row("InventoryNeutral", |seen, _| {
        order(seen, "Use(ItemSlot(16), None)")
    }),
    // The last, for it changes the fourth and the fifth.
    row("AbilityUltimate", |seen, _| {
        order(seen, "Cast(AbilitySlot(5), None)")
    }),
];

/// Invoker with a spell at the place of each key, one aimed at the ground and one not aimed, and with
/// seven items to use.
fn demo_of_casts() -> Screen {
    let mut screen = demo_of("npc_dota_hero_invoker");
    let (quas, wex, exort) = (0, 1, 2);
    for spell in [[exort, exort, quas], [wex, wex, wex]] {
        for slot in spell.into_iter().chain([5]) {
            let slot = dotaoss_proto::AbilitySlot::new(slot).expect("valid slot");
            screen.act(Action::Cast(slot, dotaoss_proto::Target::None));
        }
        wait(&mut screen, 20);
    }
    for key in [
        "item_manta",
        "item_black_king_bar",
        "item_satanic",
        "item_mask_of_madness",
        "item_shivas_guard",
        "item_blade_mail",
    ] {
        screen.act(Action::Setup(Cheat::Item { item: item(key) }));
    }
    screen
}

#[test]
fn the_keys_that_cast_do_so_on_another_key_and_no_more_on_their_own() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_casts();
    open_shop(&mut screen, "GridNeutralsTab");
    screen.click(&["shop", "ViewAllButton"], 30);
    let cup = "item_kobold_cup";
    take(
        &mut screen,
        cup,
        dotaoss_core::neutral_artifact_tier(item(cup)),
    );
    let facts = Facts::of(&screen);
    check(&mut screen, &facts, &CASTS);
}

// ---- orders, panels, the courier, the camera and the chat ----

fn buy(seen: &mut Seen, key: &str) {
    let def = dotaoss_core::item_def(item(key)).expect(key);
    let (number, cost) = (item(key).0, def.cost);
    let bought = format!("item: ItemId({number}), cost: {cost} }}");
    order(seen, &format!("Buy(Purchase {{ seat: SlotId(0), {bought})"));
}

const ORDERS: [Row; 26] = [
    row("HeroAttack", |seen, _| {
        order(seen, "Attack(Pos(there))");
    }),
    row("HeroMove", |seen, _| order(seen, "Move(there)")),
    row("HeroMoveDirection", |seen, _| {
        order(seen, "MoveDirection(there)");
    }),
    row("HeroPatrol", |seen, _| order(seen, "Patrol(there)")),
    row("HeroHold", |seen, _| order(seen, "Hold")),
    row("HeroStop", |seen, _| order(seen, "Stop")),
    row("ActivateGlyph", |seen, _| order(seen, "Glyph")),
    row("ActivateRadar", |seen, _| order(seen, "Scan(there)")),
    row("ScoreboardToggle", |seen, _| seen.open = vec!["scoreboard"]),
    row("ShopToggle", |seen, _| seen.open = vec!["shop"]),
    row("LearnStats", |seen, _| seen.open = vec!["talents"]),
    row_after(
        "HeroSelect",
        |screen, facts| select(screen, &[facts.courier.unwrap()]),
        |seen, facts| take_in_hand(seen, &[facts.hero.unwrap()], facts.hero),
    ),
    row("CourierSelect", |seen, facts| {
        take_in_hand(seen, &[facts.courier.unwrap()], facts.courier);
    }),
    row("CourierDeliver", |seen, _| order(seen, "Courier(Deliver)")),
    row("CourierBurst", |seen, _| order(seen, "Courier(SpeedBurst)")),
    row("CourierShield", |seen, _| order(seen, "Courier(Shield)")),
    row("PurchaseQuickbuy", |seen, _| buy(seen, "item_boots")),
    row("PurchaseSticky", |seen, _| buy(seen, "item_tpscroll")),
    row("CameraUp", |seen, _| seen.camera = [0, 1, 0]),
    row("CameraDown", |seen, _| seen.camera = [0, -1, 0]),
    row("CameraLeft", |seen, _| seen.camera = [-1, 0, 0]),
    row("CameraRight", |seen, _| seen.camera = [1, 0, 0]),
    row_after(
        "CameraZoomIn",
        |screen, _| screen.presenter.camera_mut().reset_height(),
        |seen, _| seen.camera = [0, 0, -1],
    ),
    row_after(
        "CameraZoomOut",
        |screen, _| {
            screen.presenter.camera_mut().reset_height();
            screen.presenter.camera_mut().zoom(3);
        },
        |seen, _| seen.camera = [0, 0, 1],
    ),
    row("ChatTeam", |seen, _| {
        seen.open = vec!["chat"];
        order(seen, "Chat { audience: Team, text: \"g\" }");
    }),
    row("ChatGlobal", |seen, _| {
        seen.open = vec!["chat"];
        order(seen, "Chat { audience: All, text: \"g\" }");
    }),
];

const ALLIES: [Row; 6] = [
    // The hero of the player, who has another in hand before.
    row_after(
        "SelectAlly1",
        |screen, facts| select(screen, &facts.side[1..2]),
        |seen, facts| take_in_hand(seen, &facts.side[..1], Some(facts.side[0])),
    ),
    row("SelectAlly2", |seen, facts| {
        take_in_hand(seen, &facts.side[1..2], Some(facts.side[1]))
    }),
    row("SelectAlly3", |seen, facts| {
        take_in_hand(seen, &facts.side[2..3], Some(facts.side[2]))
    }),
    row("SelectAlly4", |seen, facts| {
        take_in_hand(seen, &facts.side[3..4], Some(facts.side[3]))
    }),
    row("SelectAlly5", |seen, facts| {
        take_in_hand(seen, &facts.side[4..5], Some(facts.side[4]))
    }),
    // A match that stands still takes no more orders, so this comes last.
    row("Pause", |seen, _| order(seen, "Transport(Pause)")),
];

#[test]
fn the_keys_of_orders_and_panels_do_the_same_on_another_key_and_no_more_on_their_own() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    let facts = Facts {
        courier: Some(courier(&screen)),
        ..Facts::of(&screen)
    };
    // Something to buy with a key of its own, beside the scroll that is always there.
    open_shop(&mut screen, "GridBasicsTab");
    let boots = cell(&screen, "item_boots", None);
    let [x, y, width, height] = place_of(screen.ui(), boots);
    screen.click_with_shift([x + width / 2, y + height / 2].map(|side| side as u32));
    wait(&mut screen, 20);
    check(&mut screen, &facts, &ORDERS);
}

#[test]
fn the_keys_of_allies_take_the_very_ally_on_another_key_and_no_more_on_their_own() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    for n in 0..4 {
        let created = Cheat::CreateHero {
            hero: HeroId::LINA,
            enemy: false,
            at: beside(hero(&screen).pos, [-300, -200 + 100 * n]),
        };
        screen.act(Action::Setup(created));
    }
    let seen = screen.presenter.match_snapshot(at(screen.now));
    let frame = seen.frame.as_ref().expect("a match is on");
    let seat = seen.authority.seat.expect("a seat");
    let own = frame.players().iter().find(|player| player.slot == seat);
    let team = own.expect("the player").team;
    let side = frame.players().iter().filter(|player| player.team == team);
    let side = side.map(|player| frame.hero(player.slot).expect("a hero").observation().id);
    let facts = Facts {
        side: side.collect(),
        ..Facts::of(&screen)
    };
    expect(
        facts.side.len(),
        Expected::contract("five heroes of the side", 5),
    );
    check(&mut screen, &facts, &ALLIES);
}

// ---- several units ----

/// Takes the units with a number of their own in the binary system: every group is another set.
fn group_of(units: &[EntityId], number: usize) -> Vec<EntityId> {
    let has = |at: &usize| (number + 1) >> at & 1 == 1;
    let chosen = (0..units.len()).filter(has);
    chosen.map(|at| units[at]).collect()
}

const GROUPS: [Row; 10] = [
    row("ControlGroup1", |seen, facts| take_group(seen, facts, 0)),
    row("ControlGroup2", |seen, facts| take_group(seen, facts, 1)),
    row("ControlGroup3", |seen, facts| take_group(seen, facts, 2)),
    row("ControlGroup4", |seen, facts| take_group(seen, facts, 3)),
    row("ControlGroup5", |seen, facts| take_group(seen, facts, 4)),
    row("ControlGroup6", |seen, facts| take_group(seen, facts, 5)),
    row("ControlGroup7", |seen, facts| take_group(seen, facts, 6)),
    row("ControlGroup8", |seen, facts| take_group(seen, facts, 7)),
    row("ControlGroup9", |seen, facts| take_group(seen, facts, 8)),
    row("ControlGroup10", |seen, facts| take_group(seen, facts, 9)),
];

fn take_group(seen: &mut Seen, facts: &Facts, number: usize) {
    let group = &facts.groups[number];
    take_in_hand(seen, group, group.first().copied());
}

const HANDFULS: [Row; 4] = [
    row("SelectAll", |seen, facts| {
        let all: Vec<_> = facts
            .hero
            .into_iter()
            .chain(facts.called.iter().copied())
            .collect();
        take_in_hand(seen, &all, facts.hero);
    }),
    row("SelectAllOthers", |seen, facts| {
        take_in_hand(seen, &facts.called, facts.called.first().copied());
    }),
    row_after("ControlGroupCycle", take_called, |seen, facts| {
        seen.active = Some(facts.called[1]);
    }),
    row_after("ControlGroupCyclePrev", take_called, |seen, facts| {
        seen.active = facts.called.last().copied();
    }),
];

fn take_called(screen: &mut Screen, facts: &Facts) {
    select(screen, &facts.called);
}

/// A hero with four units of one kind that it called, each for itself.
fn demo_of_called() -> (Screen, Facts) {
    let mut screen = demo_of("npc_dota_hero_furion");
    let facts = Facts::of(&screen);
    change(&mut screen, &[(HANDS[1], To::Toggled)]);
    begin_again(&mut screen);
    call_treants(&mut screen);
    let called = named(&screen, "treant");
    (screen, Facts { called, ..facts })
}

#[test]
fn the_keys_of_groups_take_the_very_group_on_another_key_and_no_more_on_their_own() {
    let _gpu = super::gpu_permit();
    let (mut screen, facts) = demo_of_called();
    let groups: Vec<_> = (0..10)
        .map(|number| group_of(&facts.called[..4], number))
        .collect();
    for (number, group) in groups.iter().enumerate() {
        select(&mut screen, group);
        let (number, act) = (number as u8, GroupAct::Assign);
        give(&mut screen, Input::Group { number, act });
    }
    let facts = Facts { groups, ..facts };
    check(&mut screen, &facts, &GROUPS);
}

#[test]
fn the_keys_of_units_in_hand_do_the_same_on_another_key_and_no_more_on_their_own() {
    let _gpu = super::gpu_permit();
    let (mut screen, facts) = demo_of_called();
    check(&mut screen, &facts, &HANDFULS);
}

// ---- what a hero learns ----

fn open_talents(screen: &mut Screen, _: &Facts) {
    let hud = screen.presenter.client_mut().match_hud_mut();
    hud.expect("a match is on").set_talents_open(true);
    wait(screen, 20);
}

const LEARNING: [Row; 4] = [
    Row {
        name: "LearnAbilities",
        then: Then::FirstKey,
        ready: |_, _| {},
        does: |seen, _| {
            order(seen, "Learn(AbilitySlot(0))");
            seen.is_refused = false;
        },
    },
    row_after("TalentUpgradeStatLeft", open_talents, |seen, facts| {
        order(seen, &facts.talents[0]);
    }),
    row_after("TalentUpgradeStatRight", open_talents, |seen, facts| {
        order(seen, &facts.talents[1]);
    }),
    row_after("TalentUpgradeAttribute", open_talents, |seen, _| {
        order(seen, "LearnAttributeBonus");
    }),
];

fn demo_of_learner() -> Screen {
    let mut screen = Screen::with_menu(playable_showcase_pack_dir(native_harness()), SQUAD_SIZE);
    screen.play_demo(HeroId::SHADOW_FIEND);
    screen.act(Action::Setup(Cheat::Levels { count: 14 }));
    screen
}

/// What the buttons of the tree order: the left one of the lowest talents, then the right one of the next.
fn talents_by_button() -> [String; 2] {
    let mut screen = demo_of_learner();
    open_talents(&mut screen, &Facts::default());
    [
        ["UpgradeOption1", "Upgrade2"],
        ["UpgradeOption2", "Upgrade3"],
    ]
    .map(|[row, button]| {
        orders(&mut screen);
        screen.click(&["statbranchdialog", row, button], 20);
        let mut ordered = orders(&mut screen);
        ordered.pop().expect("a talent is learned")
    })
}

#[test]
fn the_keys_that_learn_do_the_same_on_another_key_and_no_more_on_their_own() {
    let _gpu = super::gpu_permit();
    let talents = talents_by_button();
    let mut screen = demo_of_learner();
    let facts = Facts {
        talents,
        ..Facts::of(&screen)
    };
    check(&mut screen, &facts, &LEARNING);
}

// ---- a recording ----

fn watch(screen: &mut Screen, perspective: Perspective) {
    let now = at(screen.now);
    for input in [
        Input::Perspective(perspective),
        Input::Transport(Control::Resume),
        Input::Transport(Control::Rate(Speed::Normal)),
    ] {
        screen.presenter.input(now, input).expect("a recording");
    }
    wait(screen, 5);
}

fn watch_both(screen: &mut Screen, _: &Facts) {
    watch(screen, Perspective::Spectator);
}

const WATCHING: [Row; 7] = [
    row_after("SpectatorPause", watch_both, |seen, _| {
        order(seen, "Transport(Pause)");
        seen.watched = Some((Perspective::Spectator, Speed::Normal, true));
    }),
    row_after("SpectatorScoreboard", watch_both, |seen, _| {
        seen.open = vec!["scoreboard"]
    }),
    row_after(
        "SpectatorFOWBoth",
        |screen, _| watch(screen, Perspective::Team(Team::Dire)),
        |seen, _| {
            order(seen, "Perspective(Spectator)");
            seen.watched = Some((Perspective::Spectator, Speed::Normal, false));
        },
    ),
    row_after("SpectatorFOWRadient", watch_both, |seen, _| {
        order(seen, "Perspective(Team(Radiant))");
        seen.watched = Some((Perspective::Team(Team::Radiant), Speed::Normal, false));
    }),
    row_after("SpectatorFOWDire", watch_both, |seen, _| {
        order(seen, "Perspective(Team(Dire))");
        seen.watched = Some((Perspective::Team(Team::Dire), Speed::Normal, false));
    }),
    row_after("SpectatorIncreaseReplaySpeed", watch_both, |seen, _| {
        order(seen, "Transport(Rate(Double))");
        seen.watched = Some((Perspective::Spectator, Speed::Double, false));
    }),
    row_after("SpectatorDecreaseReplaySpeed", watch_both, |seen, _| {
        order(seen, "Transport(Rate(Half))");
        seen.watched = Some((Perspective::Spectator, Speed::Half, false));
    }),
];

#[test]
fn the_keys_of_a_watcher_do_the_same_on_another_key_and_no_more_on_their_own() {
    let _gpu = super::gpu_permit();
    let recording = gemdota_testkit::capture::cases::playable_combat_replay()
        .bytes
        .clone();
    let session = Match::recording(recording, at(0), Perspective::Spectator);
    let pack = playable_showcase_pack_dir(native_harness());
    let mut screen = Screen::of(session.expect("open the recording"), pack, SQUAD_SIZE);
    wait(&mut screen, 90);
    // A client that was started with a recording has no window of settings yet.
    screen.presenter.open_settings(true);
    wait(&mut screen, 30);
    screen.presenter.open_settings(false);
    wait(&mut screen, 25);
    check(&mut screen, &Facts::default(), &WATCHING);
}

#[test]
fn every_key_that_is_offered_is_pressed_in_a_test_here() {
    let _gpu = super::gpu_permit();
    let pack = playable_showcase_pack_dir(native_harness());
    let screen = Screen::with_menu(pack, SQUAD_SIZE);
    let shown = screen.presenter.client().shown_settings().into_iter();
    let shown = shown.filter(|field| field.kind == FieldKind::Key);
    let shown: Vec<_> = shown.map(|field| field.name).collect();
    let rows = [
        &CASTS[..],
        &ORDERS,
        &ALLIES,
        &GROUPS,
        &HANDFULS,
        &LEARNING,
        &WATCHING,
    ];
    let tested = rows.into_iter().flatten().map(|row| row.name.to_owned());
    expect(
        (shown.len(), shown.into_iter().collect::<BTreeSet<_>>()),
        Expected::contract("each of the keys once", (71, tested.collect())),
    );
}

#[test]
#[ignore = "red: GD-G05-019: Bedlam and Terrorize have the same key on them"]
fn each_of_her_abilities_has_a_key_of_its_own() {
    use super::{duel::Duel, hud_heroes::expect_that};
    use dotaoss_proto::Target;
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [400, 0]);
    let foe = duel.foe.expect("enemy Axe");
    duel.screen.forget();
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    duel.ticks(40);
    expect_that(
        (
            duel.screen.heard("Hero_DarkWillow.Attack"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_DarkWillow.Attack") > 0 && duel.screen.peak() > 0.05,
        "Dark Willow attacks",
    );
    let ui = duel.screen.ui();
    let keys: Vec<String> = (0..8)
        .filter_map(|slot| {
            let button = ui.resolve(ui.root(), &format!("Ability{slot}")).ok()?;
            let text = ui.resolve(button, "HotkeyText").ok()?;
            (ui.is_panel_shown(button) && ui.is_panel_shown(text))
                .then(|| ui.panel(text).ok()?.text.clone())
                .flatten()
        })
        .collect();
    expect(
        keys,
        Expected::contract(
            "Dark Willow's five abilities bind to Q, W, E, D, R",
            ["Q", "W", "E", "D", "R"].map(str::to_owned).to_vec(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-020: the key of Terrorize starts Bedlam, and no key starts Terrorize"]
fn the_key_of_terrorize_does_not_start_bedlam() {
    use super::duel::Duel;
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [900, 0]);
    duel.screen.forget();
    let press_once = |screen: &mut Screen, code: &str| {
        for down in [true, false] {
            screen.key(code, BARE, down);
            screen.settle();
        }
    };
    duel.screen.presenter.client_mut().drain_host_commands();
    press_once(&mut duel.screen, "KeyR");
    duel.ticks(15);
    let by_r = duel.screen.heard("Hero_DarkWillow.WispStrike.Cast");
    let r_aimed_spell = duel
        .screen
        .presenter
        .client_mut()
        .drain_host_commands()
        .into_iter()
        .filter_map(|cmd| match cmd {
            gemdota_present::HostCommand::SetCursor(kind) => Some(kind),
            _ => None,
        })
        .next_back()
        .is_some_and(|c| {
            matches!(
                c,
                gemdota_assets::CursorKind::Spell
                    | gemdota_assets::CursorKind::SpellEnemy
                    | gemdota_assets::CursorKind::SpellWalk
            )
        });
    press_once(&mut duel.screen, "Escape");
    duel.ticks(5);
    press_once(&mut duel.screen, "KeyD");
    duel.ticks(15);
    let after_d = duel.screen.heard("Hero_DarkWillow.WispStrike.Cast");
    expect(
        (
            by_r,
            r_aimed_spell,
            after_d - by_r,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "R aims Terrorize without triggering Bedlam, while D casts Bedlam once",
            (0, true, 1, true),
        ),
    );
}
