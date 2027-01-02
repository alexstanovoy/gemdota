//! Several units in one hand: the bodies of a hero down the left edge, the strip in place of the
//! portrait, and the keys that step, select and group. All of it as build 7029 was filmed.
use super::{
    deterministic_capture::native_harness,
    hud_demo::{item, press, wait},
    hud_heroes::{expect_that, place_of},
    screen::{Screen, at},
};
use dotaoss_proto::{AbilitySlot, Cheat, EntityId, ItemSlot, Target, UnitView, Vec2};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::{Action, Gesture, Input};
use gemdota_present::Modifiers;
use gemdota_testkit::{Expected, expect};
use gemdota_ui::PanelId;
use std::{path::PathBuf, sync::OnceLock};

pub(super) const CTRL: Modifiers = Modifiers {
    ctrl: true,
    alt: false,
    shift: false,
};
pub(super) const SHIFT: Modifiers = Modifiers {
    ctrl: false,
    alt: false,
    shift: true,
};
pub(super) const BARE: Modifiers = Modifiers {
    ctrl: false,
    alt: false,
    shift: false,
};

/// A pack of the demo with heroes that have more bodies than one, and with one that calls treants.
pub(super) fn pack_dir() -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = [
            "meepo",
            "arc_warden",
            "lone_druid",
            "furion",
            "invoker",
            "juggernaut",
        ];
        let heroes = heroes.map(|hero| format!("npc_dota_hero_{hero}")).to_vec();
        let mut options = CookOptions::for_map(
            gemdota_testkit::resolve_dota_dir(),
            MapChoice::Demo,
            HeroSelection::List(heroes),
        );
        options.tier = native_harness().asset_tier();
        options.include_all_units = false;
        // Those that they call have to be there to be seen and pressed.
        let called = ["npc_dota_furion_treant", "npc_dota_furion_treant_large"];
        let called = called.into_iter().map(str::to_owned);
        options.extra_templates.extend(called);
        super::pack_cache::ensure_dual_pack(&options)
    })
}

/// A demo of a hero with all it can learn, which casts what it likes.
pub(super) fn demo_of(key: &str) -> Screen {
    let hero = dotaoss_core::HEROES.iter().find(|hero| hero.key == key);
    let mut screen = Screen::with_menu(pack_dir(), [1920, 1080]);
    screen.play_demo(hero.expect("a known hero").id);
    screen.act(Action::Setup(Cheat::Levels { count: 29 }));
    screen.act(Action::Setup(Cheat::MaxAbilities));
    screen.act(Action::Setup(Cheat::Wtf { on: true }));
    wait(&mut screen, 30);
    screen
}

/// The control-groups films in build 7029 had the minimap and Hero Demo panel on the right (`"1"`),
/// leaving the `HeroDisplay` rows down the left edge unobstructed and matching the filmed 1px
/// double-mirror offset of the multi-unit strip.
fn filmed_demo(key: &str) -> Screen {
    let mut screen = demo_of(key);
    screen
        .presenter
        .client_mut()
        .choose_setting("dota_minimap_position_option", "1");
    wait(&mut screen, 4);
    screen
}

pub(super) fn units(screen: &Screen) -> Vec<UnitView> {
    let seen = screen
        .presenter
        .match_snapshot(super::screen::at(screen.now));
    let frame = seen.frame.as_ref().expect("a match is on");
    let seat = seen.authority.seat.expect("a seat");
    let own = frame
        .units()
        .filter(|unit| unit.observation().owner == Some(seat));
    own.map(|unit| unit.observation().clone()).collect()
}

pub(super) fn named(screen: &Screen, part: &str) -> Vec<EntityId> {
    let has_name = |unit: &UnitView| {
        let hero = unit
            .hero
            .and_then(dotaoss_core::hero_def)
            .map(|hero| hero.key);
        let name = hero.or_else(|| unit.template.and_then(|template| template.key()));
        name.is_some_and(|name| name.contains(part))
    };
    let units = units(screen).into_iter().filter(has_name);
    let mut ids: Vec<_> = units
        .filter(|unit| unit.hp > 0)
        .map(|unit| unit.id)
        .collect();
    ids.sort();
    ids
}

pub(super) fn own_hero(screen: &Screen) -> EntityId {
    let seen = screen
        .presenter
        .match_snapshot(super::screen::at(screen.now));
    let seat = seen.authority.seat.expect("a seat");
    let frame = seen.frame.as_ref().expect("a match is on");
    frame.own_hero_entity(seat).expect("a hero")
}

/// The units in hand, sorted, and the active one.
pub(super) fn hand(screen: &Screen) -> (Vec<EntityId>, Option<EntityId>) {
    let seen = screen
        .presenter
        .match_snapshot(super::screen::at(screen.now));
    let mut units = seen.selected_units.to_vec();
    units.sort();
    (units, seen.selected_unit)
}

pub(super) fn tap(screen: &mut Screen, code: &str, modifiers: Modifiers) {
    screen.key(code, modifiers, true);
    screen.settle();
    screen.key(code, modifiers, false);
    wait(screen, 3);
}

pub(super) fn give(screen: &mut Screen, input: Input) {
    let given = screen.presenter.input(super::screen::at(screen.now), input);
    given.expect("take units in hand");
    wait(screen, 3);
}

pub(super) fn take_all(screen: &mut Screen) {
    give(screen, Input::SelectAll { with_hero: true });
}

/// Casts the ability of this name of the player's own hero.
fn cast(screen: &mut Screen, key: &str, target: impl Fn(&UnitView) -> Target) {
    tap(screen, "F1", BARE);
    let own = own_hero(screen);
    let hero = units(screen).into_iter().find(|unit| unit.id == own);
    let hero = hero.expect("the hero is there");
    let id = dotaoss_proto::AbilityId::from_key(key);
    let slot = hero
        .abilities
        .iter()
        .position(|ability| Some(ability.id) == id);
    let slot = slot.unwrap_or_else(|| panic!("no {key} on the hero"));
    screen.act(Action::Cast(
        AbilitySlot::new(slot as u8).expect("valid slot"),
        target(&hero),
    ));
    wait(screen, 90);
}

/// Plants a ring of trees beside the hero and makes treants of them.
pub(super) fn call_treants(screen: &mut Screen) {
    let beside = |hero: &UnitView| {
        let [x, y] = [hero.pos.x.to_int() + 350, hero.pos.y.to_int()];
        Target::Pos(Vec2::from_ints(x, y))
    };
    cast(screen, "furion_sprout", beside);
    cast(screen, "furion_force_of_nature", beside);
}

pub(super) fn call_double(screen: &mut Screen) {
    let beside = |hero: &UnitView| {
        let [x, y] = [hero.pos.x.to_int() + 200, hero.pos.y.to_int()];
        Target::Pos(Vec2::from_ints(x, y))
    };
    cast(screen, "arc_warden_tempest_double", beside);
}

pub(super) fn row(screen: &Screen, at: usize) -> PanelId {
    let hud = screen.presenter.client().match_hud().unwrap();
    hud.hud().body_row(at).expect("a row")
}

fn cell(screen: &Screen, at: usize) -> PanelId {
    let hud = screen.presenter.client().match_hud().unwrap();
    hud.hud().strip_cell(at).expect("a cell")
}

/// How many rows or cells are shown.
pub(super) fn count(screen: &Screen, of: fn(&Screen, usize) -> PanelId, most: usize) -> usize {
    let is_shown = |&at: &usize| {
        let row = screen.ui().panel(of(screen, at)).unwrap();
        row.geometry.visible && !row.classes.iter().any(|class| class == "Hidden")
    };
    (0..most).filter(is_shown).count()
}

/// The mean colours of a part of the screen, in two rows of four.
fn grid(screen: &Screen, [x, y, width, height]: [usize; 4]) -> Vec<[i32; 3]> {
    let cell = |at: usize| {
        let (column, line) = (at % 4, at / 4);
        let [left, right] = [column, column + 1].map(|at| width * at / 4);
        let [top, bottom] = [line, line + 1].map(|at| height * at / 2);
        let colours = screen.colours([x + left, y + top, right - left, bottom - top]);
        [0, 1, 2].map(|n| {
            let sum: i32 = colours.iter().map(|colour| i32::from(colour[n])).sum();
            sum / colours.len() as i32
        })
    };
    (0..8).map(cell).collect()
}

fn expect_near(seen: &[[i32; 3]], filmed: &[[i32; 3]], within: i32, what: &'static str) {
    let pairs = seen.iter().zip(filmed);
    let far = pairs.map(|(a, b)| (0..3).map(|n| (a[n] - b[n]).abs()).max().unwrap());
    let far = far.max().unwrap();
    expect_that((far, seen, filmed), far <= within, what);
}

/// A row of the list with the picture of Meepo: selected, and not.
const FILMED_BRIGHT: [[i32; 3]; 8] = [
    [61, 64, 66],
    [130, 120, 132],
    [160, 140, 145],
    [100, 116, 119],
    [45, 41, 34],
    [70, 75, 83],
    [190, 154, 142],
    [141, 142, 125],
];
/// The same in hand without the line of the active one, which takes a pixel off each side of it.
const FILMED_IN_HAND: [[i32; 3]; 8] = [
    [64, 66, 68],
    [129, 120, 133],
    [157, 135, 140],
    [108, 121, 123],
    [48, 43, 34],
    [70, 75, 84],
    [192, 154, 141],
    [143, 142, 125],
];
const FILMED_DIM: [[i32; 3]; 8] = [
    [27, 27, 28],
    [60, 55, 62],
    [77, 63, 68],
    [52, 56, 57],
    [19, 16, 12],
    [29, 31, 36],
    [97, 72, 65],
    [67, 66, 57],
];

#[test]
fn the_bodies_of_a_hero_stand_down_the_left_edge_as_the_game_has_them() {
    let _gpu = super::gpu_permit();
    let mut screen = filmed_demo("npc_dota_hero_meepo");
    tap(&mut screen, "F1", BARE);
    screen.save("meepo_list");
    let bodies = named(&screen, "meepo");
    expect(
        (bodies.len(), count(&screen, row, 6)),
        Expected::contract("the hero and its four clones have a row each", (5, 5)),
    );
    let places: Vec<_> = (0..5)
        .map(|at| place_of(screen.ui(), row(&screen, at)))
        .collect();
    let filmed: Vec<_> = (0..5).map(|at| [22, 134 + 76 * at, 89, 72]).collect();
    expect(
        places,
        Expected::contract(
            "rows of 89 by 72 pixels, one each 76, with the pictures in their middles",
            filmed,
        ),
    );
    // The active one has a white line around it, and the bars under it are full.
    let white = [
        [22, 145, 89, 1],
        [22, 194, 89, 1],
        [22, 146, 1, 48],
        [110, 146, 1, 48],
    ];
    let is_white = white.map(|part| screen.colours(part).iter().all(|&c| c == [255; 3]));
    expect(
        is_white,
        Expected::contract(
            "the line of the active body is white on each side",
            [true; 4],
        ),
    );
    let bars = screen.colours([23, 197, 87, 1]);
    let mana = screen.colours([23, 203, 87, 1]);
    let near = |colour: [u8; 3], filmed: [i32; 3]| {
        (0..3).all(|n| (i32::from(colour[n]) - filmed[n]).abs() <= 3)
    };
    expect_that(
        (bars[0], bars[86], mana[0]),
        near(bars[0], [154, 216, 90]) && near(bars[86], [154, 216, 90]),
        "a full bar of health is as green as in the film from end to end",
    );
    expect_that(
        mana[0],
        near(mana[0], [99, 152, 255]),
        "the bar of mana is as blue as in the film",
    );
    let picture = |at: usize| grid(&screen, [23, 147 + 76 * at, 85, 46]);
    expect_near(
        &picture(0),
        &FILMED_BRIGHT,
        6,
        "the active body is as bright as in the film",
    );
    expect_near(
        &picture(2),
        &FILMED_DIM,
        6,
        "a body that is not in hand is as dim as in the film",
    );

    // In hand without being the active one: as bright, and without the line.
    take_all(&mut screen);
    screen.save("meepo_list_all");
    expect_near(
        &grid(&screen, [23, 147 + 76 * 4, 85, 46]),
        &FILMED_IN_HAND,
        6,
        "a body in hand is as bright as the active one",
    );
    let edge = screen.colours([22, 145 + 76 * 4 + 10, 1, 20]);
    expect_that(
        &edge,
        edge.iter().all(|&c| c == [0; 3]),
        "and has a black edge",
    );
}

#[test]
fn a_press_on_a_row_takes_the_body_and_the_second_looks_at_it() {
    let _gpu = super::gpu_permit();
    let mut screen = filmed_demo("npc_dota_hero_meepo");
    let clone = *named(&screen, "meepo").last().expect("a clone");
    let away = Vec2::from_ints(1500, 1500);
    give_order(&mut screen, clone, away);
    wait(&mut screen, 400);
    tap(&mut screen, "F1", BARE);
    let shown = (0..5).find(|&at| {
        let row = row(&screen, at);
        press(&mut screen, row);
        hand(&screen).1 == Some(clone)
    });
    let shown = shown.expect("a row of the clone");
    expect(
        hand(&screen),
        Expected::contract(
            "one press takes the clone alone",
            (vec![clone], Some(clone)),
        ),
    );
    let before = looked_at(&screen);
    let pixel = middle(&screen, row(&screen, shown));
    for _ in 0..2 {
        screen.hand(Gesture::Down, pixel);
        screen.hand(Gesture::Up, pixel);
        screen.settle();
    }
    wait(&mut screen, 40);
    let place = units(&screen).into_iter().find(|unit| unit.id == clone);
    let place = place.expect("the clone lives").pos;
    expect_that(
        (before, looked_at(&screen), place),
        distance(looked_at(&screen), place) < 400 && distance(before, place) > 600,
        "the second press puts the camera over the clone",
    );
}

pub(super) fn give_order(screen: &mut Screen, unit: EntityId, to: Vec2) {
    let now = super::screen::at(screen.now);
    let stamp = {
        let seen = screen.presenter.match_snapshot(now);
        seen.frame.as_ref().unwrap().presented()
    };
    give(screen, Input::Select(stamp, unit));
    screen.act(Action::Move(to));
}

fn middle(screen: &Screen, id: PanelId) -> [u32; 2] {
    let [x, y, width, height] = place_of(screen.ui(), id);
    [(x + width / 2) as u32, (y + height / 2) as u32]
}

pub(super) fn looked_at(screen: &Screen) -> Vec2 {
    let camera = screen.presenter.client().camera();
    camera.focus_at(super::screen::at(screen.now))
}

pub(super) fn distance(a: Vec2, b: Vec2) -> i64 {
    let [x, y] = [a.x.to_int() - b.x.to_int(), a.y.to_int() - b.y.to_int()].map(i64::from);
    (x * x + y * y).isqrt()
}

#[test]
fn units_in_hand_take_the_place_of_the_portrait_as_the_game_has_them() {
    let _gpu = super::gpu_permit();
    let mut screen = filmed_demo("npc_dota_hero_meepo");
    take_all(&mut screen);
    wait(&mut screen, 20);
    screen.save("meepo_strip");
    expect(
        count(&screen, cell, 12),
        Expected::contract("each of the five has a cell", 5),
    );
    let places: Vec<_> = (0..5)
        .map(|at| place_of(screen.ui(), cell(&screen, at)))
        .collect();
    let filmed: Vec<_> = (0..5)
        .map(|at| [545 + 50 * (at % 3), 943 + 59 * (at / 3), 50, 59])
        .collect();
    expect(
        places,
        Expected::contract(
            "cells of 50 by 59 pixels at 545, 943, three in a line",
            filmed,
        ),
    );
    let is_framed = |screen: &Screen, at: usize| {
        let [x, y, width, height] = place_of(screen.ui(), cell(screen, at));
        let lines = [
            [x, y, width, 1],
            [x, y + height - 1, width, 1],
            [x, y, 1, height],
            [x + width - 1, y, 1, height],
        ];
        lines.map(|line| screen.colours(line).iter().all(|&c| c == [255; 3])) == [true; 4]
    };
    let framed = |screen: &Screen| [0, 1, 2, 3, 4].map(|at| is_framed(screen, at));
    expect(
        framed(&screen),
        Expected::contract(
            "the active unit alone has a white line",
            [true, false, false, false, false],
        ),
    );
    let health = screen.colours([548, 991, 44, 1]);
    let filmed = |colour: [u8; 3]| {
        let filmed = [112, 158, 64];
        (0..3).all(|n| (i32::from(colour[n]) - filmed[n]).abs() <= 3)
    };
    expect_that(
        health[0],
        health.iter().all(|&c| filmed(c)),
        "its bar of health is green as filmed",
    );
    // Each cell has the face of a unit, not the same flat colour all over.
    let face = grid(&screen, [548, 946, 44, 42]);
    let spread = |n: usize| {
        let values = face.iter().map(|colour| colour[n]);
        values.clone().max().unwrap() - values.min().unwrap()
    };
    expect_that(&face, spread(0) > 25, "there is a face in the cell");
    tap(&mut screen, "Tab", BARE);
    expect(
        framed(&screen),
        Expected::contract(
            "Tab gives the line to the next",
            [false, true, false, false, false],
        ),
    );
    screen.save("meepo_strip_tab");
}

#[test]
fn tab_steps_through_those_in_hand_and_with_ctrl_goes_back() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_meepo");
    take_all(&mut screen);
    let own = own_hero(&screen);
    let (all, first) = hand(&screen);
    let mut order = vec![own];
    order.extend(all.iter().copied().filter(|&id| id != own));
    expect(
        first,
        Expected::contract("the hero is the first", Some(own)),
    );
    let mut stepped = Vec::new();
    for _ in 0..5 {
        tap(&mut screen, "Tab", BARE);
        stepped.push(hand(&screen).1.unwrap());
    }
    let mut wanted = order[1..].to_vec();
    wanted.push(own);
    expect(
        stepped,
        Expected::contract("Tab goes by the order of the strip and around", wanted),
    );
    tap(&mut screen, "Tab", CTRL);
    expect(
        hand(&screen),
        Expected::contract(
            "Ctrl+Tab goes back, and all stay in hand",
            (all, order.last().copied()),
        ),
    );
}

#[test]
fn presses_on_the_strip_take_one_drop_one_and_keep_one_kind() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    call_treants(&mut screen);
    let treants = named(&screen, "treant");
    expect_that(&treants, treants.len() >= 4, "the treants have come");
    let own = own_hero(&screen);
    take_all(&mut screen);
    let (all, _) = hand(&screen);
    let mut everyone = treants.clone();
    everyone.push(own);
    everyone.sort();
    expect(
        &all,
        Expected::contract(
            "all are the hero and the treants, and no courier",
            &everyone,
        ),
    );

    let third = middle(&screen, cell(&screen, 2));
    screen.click_with_shift(third);
    wait(&mut screen, 3);
    let left: Vec<_> = all
        .iter()
        .copied()
        .filter(|id| hand(&screen).0.contains(id))
        .collect();
    expect(
        (hand(&screen).0.len(), left.len(), hand(&screen).1),
        Expected::contract(
            "SHIFT drops the third",
            (all.len() - 1, all.len() - 1, Some(own)),
        ),
    );

    take_all(&mut screen);
    screen.key("ControlLeft", CTRL, true);
    let third = cell(&screen, 2);
    press(&mut screen, third);
    screen.key("ControlLeft", BARE, false);
    expect(
        hand(&screen).0,
        Expected::contract("CTRL keeps all of the kind of the third", treants.clone()),
    );

    take_all(&mut screen);
    wait(&mut screen, 40);
    let third = cell(&screen, 2);
    press(&mut screen, third);
    let (units, active) = hand(&screen);
    expect_that(
        (&units, active),
        units.len() == 1 && treants.contains(&units[0]) && active == Some(units[0]),
        "a press alone takes the third alone",
    );
}

/// Filmed with the same hero and the same item in build 7029: a box around the three gives the strip, the
/// hero first and then each illusion in blue, whichever way they are taken in hand.
#[test]
fn a_hero_and_the_illusions_of_a_manta_style_take_the_place_of_the_portrait_together() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_juggernaut");
    let manta = dotaoss_core::item_by_key("item_manta").expect("the item");
    screen.act(Action::Setup(Cheat::Item { item: manta }));
    let own = own_hero(&screen);
    let hero = units(&screen)
        .into_iter()
        .find(|unit| unit.id == own)
        .unwrap();
    let is_manta =
        |held: &Option<dotaoss_proto::ItemView>| held.as_ref().is_some_and(|held| held.id == manta);
    let slot = hero.items.iter().position(is_manta).expect("it is held");
    screen.act(Action::Use(
        dotaoss_proto::ItemSlot::new(slot as u8).expect("valid slot"),
        Target::None,
    ));
    wait(&mut screen, 60);
    let illusions = units(&screen).into_iter().filter(|unit| unit.is_illusion);
    let mut illusions: Vec<_> = illusions.map(|unit| unit.id).collect();
    illusions.sort();
    let three: Vec<_> = [own].into_iter().chain(illusions.iter().copied()).collect();
    expect(
        three.len(),
        Expected::contract("a hero and two illusions", 3),
    );

    // Whether the strip stands there and the portrait does not, how many cells it has, who is in hand,
    // who is the active one, and which cells have the blue of an illusion.
    let look = |screen: &Screen| {
        let ui = screen.ui();
        let is_shown = |name: &str| {
            let id = ui.resolve(ui.root(), name).unwrap();
            ui.panel(id).unwrap().geometry.visible
        };
        // The figure is blue, and what is behind it is as warm as ever.
        let is_blue = |at: usize| {
            let [x, y, width, height] = place_of(ui, cell(screen, at));
            blue_of(screen, [x + 3, y + 3, width - 6, height - 18]) > 20
        };
        let cells = count(screen, cell, 12);
        let (mut units, active) = hand(screen);
        units.sort();
        let mut wanted = three.clone();
        wanted.sort();
        let active = three.iter().position(|&id| Some(id) == active);
        (
            [is_shown("multiunit"), is_shown("PortraitGroup")],
            cells,
            units == wanted,
            active,
            (0..cells).map(is_blue).collect::<Vec<_>>(),
        )
    };
    let together = |active| {
        let blue = vec![false, true, true];
        ([true, false], 3, true, Some(active), blue)
    };
    let boxed = |screen: &mut Screen| {
        let corners = [[420, 180], [1500, 860]];
        for (gesture, corner) in [
            (Gesture::Move, 0),
            (Gesture::Down, 0),
            (Gesture::Move, 1),
            (Gesture::Up, 1),
        ] {
            screen.hand(gesture, corners[corner]);
            screen.settle();
        }
        screen.hand(Gesture::Move, [960, 250]);
        wait(screen, 20);
    };
    tap(&mut screen, "F1", BARE);
    boxed(&mut screen);
    screen.save("manta_boxed");
    expect(
        look(&screen),
        Expected::contract("the box takes the three", together(0)),
    );
    for active in [1, 2, 0] {
        tap(&mut screen, "Tab", BARE);
        wait(&mut screen, 10);
        expect(
            look(&screen),
            Expected::contract("Tab steps from one to the next", together(active)),
        );
        if active == 1 {
            screen.save("manta_tab");
        }
    }
    let second = middle(&screen, cell(&screen, 1));
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, second);
        screen.settle();
    }
    wait(&mut screen, 20);
    screen.save("manta_clicked");
    let ui = screen.ui();
    let portrait = ui.resolve(ui.root(), "PortraitGroup").unwrap();
    expect(
        (
            hand(&screen),
            count(&screen, cell, 12),
            ui.panel(portrait).unwrap().geometry.visible,
        ),
        Expected::contract(
            "a press on a cell takes that illusion alone, with its portrait",
            ((vec![illusions[0]], Some(illusions[0])), 0, true),
        ),
    );
    tap(&mut screen, "F1", BARE);
    take_all(&mut screen);
    wait(&mut screen, 20);
    expect(
        look(&screen),
        Expected::contract("Select All takes the three as well", together(0)),
    );
}

/// The share of a part of the screen that is of the blue of an illusion, in percent.
fn blue_of(screen: &Screen, part: [usize; 4]) -> usize {
    let colours = screen.colours(part);
    let blue = colours.iter().filter(|c| c[2] > 100 && c[2] / 3 > c[0] / 2);
    blue.count() * 100 / colours.len()
}

/// Filmed: the portrait of Juggernaut's image is blue, and that of Axe keeps its colours when he is a
/// ghost, is gilded by a Black King Bar or is in ice.
#[test]
fn an_illusion_is_blue_in_its_portrait_and_a_ghost_is_as_ever() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_juggernaut");
    for key in ["item_manta", "item_ghost"] {
        screen.act(Action::Setup(Cheat::Item { item: item(key) }));
    }
    let own = own_hero(&screen);
    tap(&mut screen, "F1", BARE);
    let portrait = |screen: &mut Screen, name: &str| {
        wait(screen, 40);
        screen.save(name);
        let ui = screen.ui();
        let id = ui.resolve(ui.root(), "PortraitGroup").unwrap();
        let [x, y, _, height] = place_of(ui, id);
        // Its left part, where no number stands.
        let part = [x + 4, y + 4, 90, height - 40];
        let colours = screen.colours(part);
        let sum = |n: usize| colours.iter().map(|c| usize::from(c[n])).sum::<usize>();
        let mean: [usize; 3] = core::array::from_fn(|n| sum(n) / colours.len());
        (blue_of(screen, part), mean)
    };
    let (blue, plain) = portrait(&mut screen, "portrait_plain");
    screen.act(Action::Use(ItemSlot::of::<1>(), Target::None));
    let (_, ghost) = portrait(&mut screen, "portrait_ghost");
    let is_same = plain.iter().zip(ghost).all(|(a, b)| a.abs_diff(b) <= 12);
    expect_that((plain, ghost), is_same, "a ghost has its colours there");
    wait(&mut screen, 300);
    screen.act(Action::Use(ItemSlot::of::<0>(), Target::None));
    wait(&mut screen, 60);
    let images = named(&screen, "juggernaut").into_iter();
    let image = images.into_iter().find(|&id| id != own).expect("an image");
    let seen = screen.presenter.match_snapshot(at(screen.now));
    let stamp = seen.frame.as_ref().expect("a match is on").presented();
    give(&mut screen, Input::Select(stamp, image));
    let (image, _) = portrait(&mut screen, "portrait_illusion");
    expect_that((blue, image), blue < 3 && image > 20, "an image is blue");
}

#[test]
fn a_summon_group_is_stepped_to_as_one_and_its_key_finds_those_that_come_later() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    call_treants(&mut screen);
    let own = own_hero(&screen);
    tap(&mut screen, "F1", BARE);
    tap(&mut screen, "Tab", BARE);
    let first = named(&screen, "treant");
    expect(
        hand(&screen).0,
        Expected::contract("Tab goes from the hero to all treants", first.clone()),
    );
    tap(&mut screen, "Digit1", CTRL);
    tap(&mut screen, "Tab", BARE);
    expect(
        hand(&screen),
        Expected::contract(
            "and back to the hero, past the courier",
            (vec![own], Some(own)),
        ),
    );
    call_treants(&mut screen);
    let now = named(&screen, "treant");
    expect_that(
        (&first, &now),
        now.len() > first.len(),
        "more treants have come",
    );
    tap(&mut screen, "Digit1", BARE);
    expect(
        hand(&screen).0,
        Expected::contract("key 1 takes the new ones too", now.clone()),
    );
    // All act as one: the strip has a line around each of them and none around the hero.
    take_all(&mut screen);
    tap(&mut screen, "Tab", BARE);
    let has_line = |at: usize| {
        let row = screen.ui().panel(cell(&screen, at)).unwrap();
        row.classes.iter().any(|class| class == "ActiveGroup")
    };
    let lines: Vec<_> = (0..now.len() + 1).map(has_line).collect();
    let mut wanted = vec![true; now.len() + 1];
    wanted[0] = false;
    expect(
        lines,
        Expected::contract("each treant has a line, the hero none", wanted),
    );
}

#[test]
fn a_key_of_a_group_assigns_adds_and_selects() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_meepo");
    let own = own_hero(&screen);
    let clones = named(&screen, "meepo");
    let clones: Vec<_> = clones.into_iter().filter(|&id| id != own).collect();
    let take = |screen: &mut Screen, id: EntityId| {
        let stamp = {
            let seen = screen
                .presenter
                .match_snapshot(super::screen::at(screen.now));
            seen.frame.as_ref().unwrap().presented()
        };
        give(screen, Input::Select(stamp, id));
    };
    take(&mut screen, clones[0]);
    tap(&mut screen, "Digit2", CTRL);
    take(&mut screen, clones[1]);
    let both = Modifiers {
        ctrl: true,
        ..SHIFT
    };
    tap(&mut screen, "Digit2", both);
    expect(
        hand(&screen).0,
        Expected::contract("adding leaves what is in hand", vec![clones[1]]),
    );
    take(&mut screen, clones[2]);
    tap(&mut screen, "Digit2", SHIFT);
    tap(&mut screen, "F1", BARE);
    tap(&mut screen, "Digit2", BARE);
    expect(
        hand(&screen),
        Expected::contract(
            "the key takes the one that was assigned and those added with either chord",
            (clones[..3].to_vec(), Some(clones[0])),
        ),
    );
    tap(&mut screen, "F1", BARE);
    tap(&mut screen, "Digit7", BARE);
    expect(
        hand(&screen).0,
        Expected::contract("the key of an empty group changes nothing", vec![own]),
    );
    // The tenth is the key 0.
    tap(&mut screen, "Digit0", CTRL);
    take(&mut screen, clones[3]);
    tap(&mut screen, "Digit0", BARE);
    expect(
        hand(&screen).0,
        Expected::contract("the tenth group is on the key 0", vec![own]),
    );
}

#[test]
fn the_second_press_of_a_key_of_a_group_looks_at_it() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_meepo");
    let own = own_hero(&screen);
    let clone = named(&screen, "meepo").into_iter().find(|&id| id != own);
    let clone = clone.expect("a clone");
    give_order(&mut screen, clone, Vec2::from_ints(1500, 1500));
    tap(&mut screen, "Digit3", CTRL);
    wait(&mut screen, 400);
    for _ in 0..2 {
        tap(&mut screen, "F1", BARE);
    }
    wait(&mut screen, 40);
    tap(&mut screen, "Digit3", BARE);
    wait(&mut screen, 40);
    let place = |screen: &Screen| {
        let mut units = units(screen).into_iter();
        units.rfind(|unit| unit.id == clone).unwrap().pos
    };
    let once = distance(looked_at(&screen), place(&screen));
    for _ in 0..2 {
        tap(&mut screen, "Digit3", BARE);
    }
    wait(&mut screen, 40);
    let twice = distance(looked_at(&screen), place(&screen));
    expect_that(
        (once, twice),
        once > 600 && twice < 400,
        "one press leaves the camera, the second puts it over the group",
    );
    for _ in 0..2 {
        tap(&mut screen, "F1", BARE);
    }
    tap(&mut screen, "Digit3", BARE);
    wait(&mut screen, 40);
    // Filmed too: a group without anyone takes nobody, and its key looks at whoever is in hand.
    let before = (looked_at(&screen), hand(&screen));
    tap(&mut screen, "Digit8", BARE);
    let once = (looked_at(&screen), hand(&screen));
    expect_that(
        (before.0, once.0, distance(before.0, place(&screen))),
        once == before && distance(before.0, place(&screen)) > 600,
        "one press of the key of an empty group moves neither the camera nor the hand",
    );
    tap(&mut screen, "Digit8", BARE);
    wait(&mut screen, 40);
    let (view, in_hand) = (looked_at(&screen), hand(&screen));
    expect_that(
        (view, place(&screen), &in_hand),
        in_hand == before.1 && distance(view, place(&screen)) < 400,
        "the second puts the camera over the clone, which stays in hand",
    );
}

/// Filmed for the key: 0.45 s from press to press look at the group, and 0.58 s do not.
#[test]
fn a_second_press_counts_for_as_long_as_in_the_game() {
    let _gpu = super::gpu_permit();
    let mut screen = filmed_demo("npc_dota_hero_meepo");
    let own = own_hero(&screen);
    let clone = named(&screen, "meepo").into_iter().find(|&id| id != own);
    let clone = clone.expect("a clone");
    give_order(&mut screen, clone, Vec2::from_ints(1500, 1500));
    tap(&mut screen, "Digit3", CTRL);
    wait(&mut screen, 400);
    let key = |screen: &mut Screen| {
        screen.key("Digit3", BARE, true);
        screen.key("Digit3", BARE, false);
    };
    let row = (0..5).find(|&at| {
        let row = row(&screen, at);
        press(&mut screen, row);
        hand(&screen).1 == Some(clone)
    });
    let pixel = middle(
        &screen,
        self::row(&screen, row.expect("a row of the clone")),
    );
    let row = |screen: &mut Screen| {
        screen.hand(Gesture::Down, pixel);
        screen.hand(Gesture::Up, pixel);
    };
    let presses: [&dyn Fn(&mut Screen); 2] = [&key, &row];
    for (what, press) in ["the key", "the row"].into_iter().zip(presses) {
        for (frames, looks) in [(27, true), (35, false)] {
            for _ in 0..2 {
                tap(&mut screen, "F1", BARE);
            }
            wait(&mut screen, 60);
            press(&mut screen);
            wait(&mut screen, frames);
            press(&mut screen);
            wait(&mut screen, 40);
            let place = units(&screen).into_iter().find(|unit| unit.id == clone);
            let away = distance(looked_at(&screen), place.expect("the clone lives").pos);
            expect_that(
                (what, frames, away, hand(&screen).1),
                hand(&screen).1 == Some(clone) && (away < 400) == looks,
                "0.45 s look at the clone and 0.58 s only take it",
            );
        }
    }
}

#[test]
fn a_group_finds_the_second_body_of_a_hero_when_it_comes_back() {
    let _gpu = super::gpu_permit();
    let mut screen = filmed_demo("npc_dota_hero_arc_warden");
    call_double(&mut screen);
    let own = own_hero(&screen);
    expect(
        (named(&screen, "arc_warden").len(), count(&screen, row, 6)),
        Expected::contract("the double has a row beside its hero", (2, 2)),
    );
    take_all(&mut screen);
    tap(&mut screen, "Digit1", CTRL);
    tap(&mut screen, "F1", BARE);
    screen.save("double");
    // It lasts for some seconds.
    for _ in 0..1800 {
        screen.settle();
        if named(&screen, "arc_warden").len() == 1 {
            break;
        }
    }
    wait(&mut screen, 5);
    screen.save("double_gone");
    expect(
        (named(&screen, "arc_warden"), count(&screen, row, 6)),
        Expected::contract("its row stays when it is gone", (vec![own], 2)),
    );
    // Filmed: no health is left in it, and its mana stays full.
    let [health, mana] = [273, 279].map(|y| screen.colours([26, y, 80, 1]));
    let is_near = |seen: &[[u8; 3]], filmed: [u8; 3]| {
        let far = |c: &[u8; 3]| (0..3).map(|n| c[n].abs_diff(filmed[n])).max().unwrap();
        seen.iter().all(|c| far(c) <= 6)
    };
    expect_that(
        health[0],
        is_near(&health, [46, 61, 28]),
        "with an empty bar of health",
    );
    expect_that(
        mana[0],
        is_near(&mana, [99, 152, 255]),
        "and a full one of mana",
    );
    tap(&mut screen, "Digit1", BARE);
    expect(
        hand(&screen).0,
        Expected::contract("the group has the hero alone meanwhile", vec![own]),
    );
    call_double(&mut screen);
    tap(&mut screen, "F1", BARE);
    tap(&mut screen, "Digit1", BARE);
    let both = named(&screen, "arc_warden");
    expect(
        (both.len(), count(&screen, row, 6), hand(&screen).0),
        Expected::contract(
            "the new double is in the group and in the old row",
            (2, 2, both.clone()),
        ),
    );
}

#[test]
fn the_bear_of_lone_druid_has_a_row_and_its_picture() {
    let _gpu = super::gpu_permit();
    let mut screen = filmed_demo("npc_dota_hero_lone_druid");
    if named(&screen, "bear").is_empty() {
        cast(&mut screen, "lone_druid_spirit_bear", |_| Target::None);
    }
    tap(&mut screen, "F1", BARE);
    screen.save("bear");
    expect(
        (named(&screen, "bear").len(), count(&screen, row, 6)),
        Expected::contract("the bear has a row beside its hero", (1, 2)),
    );
    let picture = grid(&screen, [23, 223, 85, 46]);
    let mean: i32 = picture.iter().map(|c| c[0]).sum::<i32>() / 8;
    expect_that(&picture, mean > 15, "with a picture in it");
    tap(&mut screen, "Tab", BARE);
    expect(
        hand(&screen).0,
        Expected::contract(
            "Tab goes from the druid to the bear",
            named(&screen, "bear"),
        ),
    );
}

#[test]
fn more_units_than_a_page_holds_have_a_button_for_each_page() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_furion");
    for _ in 0..3 {
        call_treants(&mut screen);
    }
    take_all(&mut screen);
    let (all, _) = hand(&screen);
    expect_that(
        all.len(),
        all.len() > 12,
        "there are more than twelve in hand",
    );
    wait(&mut screen, 10);
    screen.save("strip_pages");
    let buttons = |screen: &Screen| {
        let ui = screen.ui();
        let strip = ui.resolve(ui.root(), "multiunit").unwrap();
        let shown = |at: &usize| {
            let button = ui.resolve(strip, &format!("PageButton{at}")).unwrap();
            ui.panel(button).unwrap().geometry.visible
        };
        (0..5).filter(shown).count()
    };
    let pages = all.len().div_ceil(12);
    expect(
        (count(&screen, cell, 12), buttons(&screen)),
        Expected::contract("a full page and a button for each", (12, pages)),
    );
    let strip = screen
        .ui()
        .resolve(screen.ui().root(), "multiunit")
        .unwrap();
    let second = screen.ui().resolve(strip, "PageButton1").unwrap();
    press(&mut screen, second);
    screen.save("strip_second_page");
    let rest = (all.len() - 12).min(12);
    expect(
        (count(&screen, cell, 12), hand(&screen).0),
        Expected::contract("its button shows the rest and leaves the hand", (rest, all)),
    );
}

/// Spawned Hero Demo ally heroes, enemy heroes, and target dummies are controllable on direct
/// click/explicit control group, but must never pollute the top-left multi-unit bodies list,
/// Select All / Select All Others, Tab cycling, Auto-select summoned units, unified Ctrl+orders,
/// or owned summon control groups.
#[test]
fn hero_demo_spawned_heroes_and_dummy_stay_out_of_bodies_and_own_squad() {
    let _gpu = super::gpu_permit();
    let mut screen = filmed_demo("npc_dota_hero_furion");
    let own = own_hero(&screen);
    let hero_pos = |screen: &Screen, id: EntityId| -> Vec2 {
        let seen = screen.presenter.match_snapshot(at(screen.now));
        seen.frame
            .as_ref()
            .unwrap()
            .unit(id)
            .expect("unit lives")
            .observation()
            .pos
    };
    let origin = hero_pos(&screen, own);
    let beside = |dx: i32, dy: i32| Vec2::from_ints(origin.x.to_int() + dx, origin.y.to_int() + dy);

    // Enable auto-select summoned units BEFORE spawning Demo ally, enemy, and dummy.
    screen
        .presenter
        .client_mut()
        .set_setting("dota_player_add_summoned_to_selection", true);
    wait(&mut screen, 4);
    tap(&mut screen, "F1", BARE);

    let invoker = dotaoss_core::HEROES
        .iter()
        .find(|h| h.key == "npc_dota_hero_invoker")
        .unwrap()
        .id;
    let jugg = dotaoss_core::HEROES
        .iter()
        .find(|h| h.key == "npc_dota_hero_juggernaut")
        .unwrap()
        .id;
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: invoker,
        enemy: false,
        at: beside(220, 0),
    }));
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: jugg,
        enemy: true,
        at: beside(420, 0),
    }));
    screen.act(Action::Setup(Cheat::DemoDummy));
    wait(&mut screen, 20);
    screen.save("demo_spawned_heroes_no_bodies");

    let (ally_id, enemy_id) = {
        let seen = screen.presenter.match_snapshot(at(screen.now));
        let frame = seen.frame.as_ref().unwrap();
        let ally = frame
            .units()
            .map(|u| u.observation())
            .find(|u| u.hero == Some(invoker))
            .expect("spawned ally hero")
            .id;
        let enemy = frame
            .units()
            .map(|u| u.observation())
            .find(|u| u.hero == Some(jugg))
            .expect("spawned enemy hero")
            .id;
        (ally, enemy)
    };

    // 1. Top-left multi-unit bodies list stays hidden; squad.bodies() holds ONLY own hero.
    let bodies_count = count(&screen, row, 6);
    let squad_bodies: Vec<EntityId> = screen
        .presenter
        .match_snapshot(at(screen.now))
        .squad
        .bodies()
        .collect();
    // 2. Auto-select summoned units did NOT add spawned ally, enemy, or dummy to hand.
    let hand_after_spawn = hand(&screen);

    // 3. SelectAll and SelectAllOthers ignore spawned Demo ally, enemy, and dummy.
    take_all(&mut screen);
    let hand_select_all = hand(&screen);
    give(&mut screen, Input::SelectAll { with_hero: false });
    let hand_select_others = hand(&screen);

    // 4. Tab cycling from own hero does NOT jump to spawned Demo heroes or dummy.
    tap(&mut screen, "F1", BARE);
    tap(&mut screen, "Tab", BARE);
    let hand_after_tab = hand(&screen);

    expect(
        (
            bodies_count,
            squad_bodies,
            hand_after_spawn,
            hand_select_all,
            hand_select_others,
            hand_after_tab,
        ),
        Expected::contract(
            "spawned Demo ally/enemy/dummy never enter bodies, auto-select, SelectAll, SelectAllOthers, or Tab",
            (
                0,
                vec![own],
                (vec![own], Some(own)),
                (vec![own], Some(own)),
                (vec![own], Some(own)),
                (vec![own], Some(own)),
            ),
        ),
    );

    // 5. Direct selection & ordering of the spawned enemy Demo hero still works cleanly.
    //    Make the spawned enemy invulnerable so our level-30 hero's auto-attacks cannot kill it.
    let stamp = screen
        .presenter
        .match_snapshot(at(screen.now))
        .frame
        .unwrap()
        .presented();
    give(&mut screen, Input::Select(stamp, enemy_id));
    screen.act(Action::UnitCheat {
        cheat: Cheat::Invulnerable { on: true },
        skip_own_hero: false,
    });
    let enemy_before = hero_pos(&screen, enemy_id);
    give_order(&mut screen, enemy_id, beside(420, -220));
    wait(&mut screen, 40);
    let enemy_moved = distance(hero_pos(&screen, enemy_id), enemy_before) > 80;

    // 6. Explicit Ctrl+2 on the spawned enemy recalls it (matching live Dota 7029), while Ctrl+1
    //    on own hero recalls ONLY own hero.
    tap(&mut screen, "Digit2", CTRL);
    tap(&mut screen, "F1", BARE);
    tap(&mut screen, "Digit1", CTRL);
    tap(&mut screen, "Digit2", BARE);
    let recalled_enemy = hand(&screen);
    tap(&mut screen, "Digit1", BARE);
    let recalled_own = hand(&screen);

    expect(
        (enemy_moved, recalled_enemy, recalled_own),
        Expected::contract(
            "spawned enemy can still be commanded and explicitly bound without polluting own group",
            (
                true,
                (vec![enemy_id], Some(enemy_id)),
                (vec![own], Some(own)),
            ),
        ),
    );

    // 6b. LMB marquee box over own hero + spawned enemy matches live Dota 7029: selects both
    //     controllable Demo heroes into the strip while keeping top-left bodies hidden, and F1
    //     or SelectAll immediately returns to own hero only.
    let box_corners = [[300, 180], [1650, 900]];
    for (gesture, corner) in [
        (Gesture::Move, 0),
        (Gesture::Down, 0),
        (Gesture::Move, 1),
        (Gesture::Up, 1),
    ] {
        screen.hand(gesture, box_corners[corner]);
        screen.settle();
    }
    wait(&mut screen, 6);
    let boxed_hand = hand(&screen).0;
    let bodies_after_box = count(&screen, row, 6);
    expect(
        (
            boxed_hand.contains(&own),
            boxed_hand.contains(&enemy_id),
            bodies_after_box,
        ),
        Expected::contract(
            "marquee box over controllable Demo heroes selects them into hand without creating bodies rows",
            (true, true, 0),
        ),
    );

    // 7. Real own summons (Treants) still auto-join selection, appear in SelectAll / SelectAllOthers,
    //    and respond to unified Ctrl+orders (PlayByAll) matching live Dota 7029 across all 3 cases:
    //    (a) own hero selected -> own + Treants move; ally & enemy stay still,
    //    (b) only spawned enemy selected -> own + Treants + selected enemy move; ally stays still,
    //    (c) mixed box (own + spawned enemy) -> own + Treants + boxed enemy move; ally stays still.
    tap(&mut screen, "F1", BARE);
    call_treants(&mut screen);
    let treants = named(&screen, "treant");
    let mut own_all = treants.clone();
    own_all.push(own);
    own_all.sort();
    let hand_with_auto_treants = hand(&screen).0;

    take_all(&mut screen);
    let all_with_treants = hand(&screen).0;
    give(&mut screen, Input::SelectAll { with_hero: false });
    let others_with_treants = hand(&screen).0;

    let stamp_of = |screen: &Screen| {
        screen
            .presenter
            .match_snapshot(at(screen.now))
            .frame
            .unwrap()
            .presented()
    };

    // Case 3: Only own hero selected -> PlayByAll moves own hero & Treants only.
    tap(&mut screen, "F1", BARE);
    let own_before_c3 = hero_pos(&screen, own);
    let ally_before_c3 = hero_pos(&screen, ally_id);
    let enemy_before_c3 = hero_pos(&screen, enemy_id);
    let treant_before_c3 = hero_pos(&screen, treants[0]);
    let stamp = stamp_of(&screen);
    give(
        &mut screen,
        Input::PlayByAll(stamp, Action::Move(beside(-260, -260))),
    );
    wait(&mut screen, 45);
    let c3_own_moved = distance(hero_pos(&screen, own), own_before_c3) > 60;
    let c3_treant_moved = distance(hero_pos(&screen, treants[0]), treant_before_c3) > 60;
    let c3_ally_still = distance(hero_pos(&screen, ally_id), ally_before_c3) < 10;
    let c3_enemy_still = distance(hero_pos(&screen, enemy_id), enemy_before_c3) < 10;

    // Case 1: Only spawned Demo enemy selected -> PlayByAll moves own + Treants + selected enemy.
    let stamp = stamp_of(&screen);
    give(&mut screen, Input::Select(stamp, enemy_id));
    let own_before_c1 = hero_pos(&screen, own);
    let ally_before_c1 = hero_pos(&screen, ally_id);
    let enemy_before_c1 = hero_pos(&screen, enemy_id);
    let treant_before_c1 = hero_pos(&screen, treants[0]);
    let stamp = stamp_of(&screen);
    give(
        &mut screen,
        Input::PlayByAll(stamp, Action::Move(beside(320, -320))),
    );
    wait(&mut screen, 45);
    let c1_own_moved = distance(hero_pos(&screen, own), own_before_c1) > 60;
    let c1_treant_moved = distance(hero_pos(&screen, treants[0]), treant_before_c1) > 60;
    let c1_enemy_moved = distance(hero_pos(&screen, enemy_id), enemy_before_c1) > 60;
    let c1_ally_still = distance(hero_pos(&screen, ally_id), ally_before_c1) < 10;

    // Case 2: Mixed selection (own hero + spawned Demo enemy) -> PlayByAll moves own + Treants + enemy.
    let stamp = stamp_of(&screen);
    give(&mut screen, Input::Select(stamp, own));
    let stamp = stamp_of(&screen);
    give(&mut screen, Input::ToggleSelect(stamp, enemy_id));
    let mixed_hand = hand(&screen).0;
    let own_before_c2 = hero_pos(&screen, own);
    let ally_before_c2 = hero_pos(&screen, ally_id);
    let enemy_before_c2 = hero_pos(&screen, enemy_id);
    let treant_before_c2 = hero_pos(&screen, treants[0]);
    let stamp = stamp_of(&screen);
    give(
        &mut screen,
        Input::PlayByAll(stamp, Action::Move(beside(-320, 320))),
    );
    wait(&mut screen, 45);
    let c2_own_moved = distance(hero_pos(&screen, own), own_before_c2) > 60;
    let c2_treant_moved = distance(hero_pos(&screen, treants[0]), treant_before_c2) > 60;
    let c2_enemy_moved = distance(hero_pos(&screen, enemy_id), enemy_before_c2) > 60;
    let c2_ally_still = distance(hero_pos(&screen, ally_id), ally_before_c2) < 10;
    let bodies_still_hidden = count(&screen, row, 6) == 0;

    expect(
        (
            hand_with_auto_treants == own_all,
            all_with_treants == own_all,
            others_with_treants == treants,
            (c3_own_moved, c3_treant_moved, c3_ally_still, c3_enemy_still),
            (c1_own_moved, c1_treant_moved, c1_enemy_moved, c1_ally_still),
            (
                mixed_hand.contains(&own) && mixed_hand.contains(&enemy_id),
                c2_own_moved,
                c2_treant_moved,
                c2_enemy_moved,
                c2_ally_still,
            ),
            bodies_still_hidden,
        ),
        Expected::contract(
            "own summons work normally and PlayByAll matches live Dota 7029 across own-only, enemy-only, and mixed selection",
            (
                true,
                true,
                true,
                (true, true, true, true),
                (true, true, true, true),
                (true, true, true, true, true),
                true,
            ),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::super::{hud_heroes::demo_pack_dir, screen::look_at_page};
    use super::*;
    use dotaoss_proto::HeroId;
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

    #[test]
    fn hero_demo_spawned_heroes_stay_clean_with_smooth_minimap_fow_in_a_browser() {
        let _gpu = super::super::gpu_permit();
        let pack = demo_pack_dir();
        let mut twin = Screen::with_menu(pack, SCREEN);
        twin.play_demo(HeroId::AXE);
        twin.hand(Gesture::Move, ASIDE);
        wait(&mut twin, 30);

        let mut page = PlayedPage::open(pack, "&mode=demo&hero=axe", SCREEN)
            .expect("open Hero Demo in browser");
        page.point(ASIDE).expect("park pointer");
        page.frames(30).expect("let Hero Demo settle");

        // Spawn +ALLY and +ENEMY using the live Hero Demo panel buttons on both Native and WebGPU.
        for button in ["SpawnAllyButton", "SpawnEnemyButton"] {
            let px = twin.middle_of(&["HudHeroDemoRoot", button]);
            twin.hand(Gesture::Move, px);
            twin.hand(Gesture::Down, px);
            twin.hand(Gesture::Up, px);
            wait(&mut twin, 20);
            page.click(px).expect("click demo spawn button in browser");
            page.frames(20).expect("let spawned hero settle in browser");
        }
        twin.hand(Gesture::Move, ASIDE);
        wait(&mut twin, 20);
        page.point(ASIDE).expect("park pointer after spawn");
        page.frames(20).expect("settle after spawn");

        // Native twin confirms bodies stayed empty and SelectAll keeps only own hero.
        let bodies_count = count(&twin, row, 6);
        take_all(&mut twin);
        let own = own_hero(&twin);
        expect(
            (bodies_count, hand(&twin).0),
            Expected::contract(
                "no stray bodies rows or squad pollution after clicking +ALLY and +ENEMY",
                (0, vec![own]),
            ),
        );

        // Compare smooth GPU minimap FoW and portrait/bodies regions pixel-by-pixel Native vs WebGPU.
        let ui = twin.ui();
        let clamped_rect = |panel: PanelId| {
            let bounds = ui.panel(panel).expect("panel").geometry.bounds();
            let px = |u: gemdota_ui::LayoutUnit| (u.raw() + 32).div_euclid(64);
            let [across, down] = SCREEN.map(|s| s as i32);
            let x0 = px(bounds.origin[0]).clamp(0, across);
            let y0 = px(bounds.origin[1]).clamp(0, down);
            let x1 = px(bounds.origin[0] + bounds.size[0]).clamp(x0, across);
            let y1 = px(bounds.origin[1] + bounds.size[1]).clamp(y0, down);
            [x0, y0, x1 - x0, y1 - y0].map(|n| n as usize)
        };
        let minimap_rect = clamped_rect(ui.resolve(ui.root(), "minimap").expect("minimap"));
        let stats_rect = clamped_rect(
            ui.resolve(ui.root(), "stats_tooltip_region")
                .expect("stats_tooltip_region"),
        );
        let top_left_bodies = [22, 134, 89, 152];
        let browser = look_at_page(&mut page, "demo_spawned_clean_fow", SCREEN);
        let diffs = [minimap_rect, stats_rect, top_left_bodies]
            .map(|part| mean_diff(&browser(part), &twin.colours(part)));
        expect_that(
            diffs,
            diffs[0] < 4.0 && diffs[1] < 8.0 && diffs[2] < 8.0,
            "Chromium WebGPU smooth minimap FoW, single-hero portrait stats, and clean top-left match Native Vulkan",
        );
        expect(
            page.errors().expect("read browser console"),
            Expected::contract("zero browser console errors", Vec::<String>::new()),
        );
    }
}

#[test]
fn tab_goes_through_chen_and_the_centaur_he_has_converted() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::hero,
    };
    use dotaoss_proto::{DemoUnit, NeutralId, Team};
    let mut duel = Duel::alone(hero("chen"));
    let spot = duel.read(duel.own(), |u| u.pos) + Vec2::from_ints(300, 100);
    let khan_id = NeutralId::from_key("npc_dota_neutral_centaur_khan").expect("centaur khan");
    duel.cheat(Cheat::SpawnUnit {
        unit: DemoUnit::Neutral { id: khan_id },
        team: Team::Neutral,
        at: spot,
    });
    duel.ticks(20);
    let khan = duel
        .units(|u| {
            u.template
                .and_then(|t| t.key())
                .is_some_and(|k| k.contains("neutral_centaur_khan"))
                .then_some(u.id)
        })
        .into_iter()
        .next()
        .expect("Centaur Khan");
    duel.screen.forget();
    let slot = duel
        .read(duel.own(), |u| {
            u.abilities.iter().position(|a| {
                dotaoss_core::ability_def(a.id).is_some_and(|d| d.key == "chen_holy_persuasion")
            })
        })
        .expect("Holy Persuasion slot");
    duel.screen.order(Action::Cast(
        AbilitySlot::new(slot as u8).expect("slot"),
        Target::Unit(khan),
    ));
    let mut persuasion_drawn = 0;
    for _ in 0..40 {
        duel.ticks(1);
        persuasion_drawn = persuasion_drawn.max(duel.screen.drawn("chen_holy_persuasion"));
    }
    let _ = Aim::Nobody;
    expect_that(
        persuasion_drawn,
        persuasion_drawn > 0,
        "Holy Persuasion effect is drawn on the converted centaur",
    );
    duel.expect_heard(&[("Hero_Chen.HolyPersuasionEnemy", 1)]);

    let now = at(duel.screen.now);
    duel.screen
        .presenter
        .input(now, Input::SelectAll { with_hero: true })
        .expect("select all controllable units");
    let held = duel
        .screen
        .presenter
        .match_snapshot(now)
        .selected_units
        .to_vec();
    expect_that(
        &held,
        held.contains(&khan),
        "converted Centaur Khan joins Select All",
    );
    let mut visited = Vec::new();
    for _ in 0..held.len() {
        let now = at(duel.screen.now);
        duel.screen
            .presenter
            .input(now, Input::CycleSelected)
            .expect("cycle selection");
        duel.ticks(4);
        visited.push(
            duel.screen
                .presenter
                .match_snapshot(at(duel.screen.now))
                .selected_unit,
        );
    }
    let visits_of_khan = visited.iter().filter(|&&u| u == Some(khan)).count();
    expect(
        visits_of_khan,
        Expected::contract("Tab visits the converted Centaur Khan exactly once", 1),
    );
}

/// Selecting Lone Druid's Spirit Bear displays its proper name "SPIRIT BEAR" in the HUD header.
#[test]
fn a_selected_spirit_bear_is_named_spirit_bear() {
    use super::hud_heroes::unit_name;
    let _gpu = super::gpu_permit();
    let mut screen = filmed_demo("npc_dota_hero_lone_druid");
    if named(&screen, "bear").is_empty() {
        cast(&mut screen, "lone_druid_spirit_bear", |_| Target::None);
    }
    let bear = *named(&screen, "bear").first().expect("Spirit Bear");
    let now = at(screen.now);
    let stamp = screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("frame")
        .presented();
    give(&mut screen, Input::Select(stamp, bear));
    wait(&mut screen, 10);
    expect(
        unit_name(screen.ui()).to_ascii_uppercase(),
        Expected::contract(
            "selected Spirit Bear HUD name reads SPIRIT BEAR",
            "SPIRIT BEAR".to_owned(),
        ),
    );
}

/// Changing the Hero Demo hero drops the former hero from the left-edge body list, while Arc
/// Warden's Tempest Double and Lone Druid's Spirit Bear each show their own body rows.
#[test]
fn changing_hero_drops_the_former_hero_from_the_body_list_and_companions_keep_their_rows() {
    use super::hud_heroes::unit_name;
    use dotaoss_proto::HeroId;
    let _gpu = super::gpu_permit();
    let mut meepo = filmed_demo("npc_dota_hero_meepo");
    tap(&mut meepo, "F1", BARE);
    let rows_before = count(&meepo, row, 6);
    meepo.act(Action::Setup(Cheat::DemoChangeHero { hero: HeroId::AXE }));
    wait(&mut meepo, 25);
    tap(&mut meepo, "F1", BARE);
    let rows_after = count(&meepo, row, 6);
    let after_name = unit_name(meepo.ui()).to_ascii_uppercase();
    drop(meepo);

    let mut arc = filmed_demo("npc_dota_hero_arc_warden");
    call_double(&mut arc);
    let arc_rows = count(&arc, row, 6);
    drop(arc);

    let mut druid = filmed_demo("npc_dota_hero_lone_druid");
    if named(&druid, "bear").is_empty() {
        cast(&mut druid, "lone_druid_spirit_bear", |_| Target::None);
    }
    let druid_rows = count(&druid, row, 6);

    expect(
        (rows_before, rows_after, after_name, arc_rows, druid_rows),
        Expected::contract(
            "Change My Hero clears Meepo's rows when switching to Axe, and Tempest Double & Spirit Bear each have their own body row",
            (5, 0, "AXE".to_owned(), 2, 2),
        ),
    );
}
