//! What an order leaves on the ground where it points, on the screen of the player who gives it.
use super::{
    aims::{demo_of, pixel, press},
    gpu_permit,
    screen::{Screen, at},
};
use dotaoss_proto::{
    AbilitySlot, Cheat, EntityId, Fixed, ItemSlot, SlotId, Target, UnitKind, UnitView, Vec2,
};
use gemdota_engine::api::{Action, AllyClick, Control, Gesture, Input, Presented};
use gemdota_present::{HostEvent, Modifiers, capture::EffectSnapshot};
use gemdota_testkit::{Expected, capture::looks::aim_places, expect};
use gemdota_ui::Pointer;

const MOVE: &str = "clicked_occlusion_basemove.vpcf";
const ATTACK: &str = "clicked_occlusion_basemove_attack.vpcf";
const DIRECTION: &str = "clicked_moveto.vpcf";
const FLAG: &str = "waypoint_flag.vpcf";
const GREEN: [f32; 3] = [0.0, 255.0, 0.0];
const RED: [f32; 3] = [255.0, 0.0, 0.0];
/// Where orders point, from the middle of the screen, on open ground. Who comes to the third has to
/// turn round for the last.
const SPOTS: [[i32; 2]; 4] = [[260, 40], [120, -260], [420, -200], [-80, 120]];
/// How far around a mark the screen is looked at, in pixels.
const REACH: u32 = 70;
/// Two and a half seconds, after which the game has any mark gone.
const LONG: usize = 150;

/// A player whose camera stays where it is.
struct Player {
    screen: Screen,
    before: Vec<u8>,
}

/// How much greener and redder than before a mark makes the ground, by its number of pixels.
#[derive(Clone, Copy, Debug, Default)]
struct Tints {
    green: usize,
    red: usize,
}

impl Player {
    fn new() -> Self {
        let mut screen = demo_of("npc_dota_hero_axe");
        for _ in 0..40 {
            screen.settle();
        }
        let before = screen.picture();
        Self { screen, before }
    }

    fn spot(index: usize) -> Vec2 {
        let [middle, _] = aim_places();
        let [x, y] = SPOTS[index];
        middle + Vec2::from_ints(x, y)
    }

    /// Clicks the ground with the right button.
    fn right_click(&mut self, spot: usize, shift: bool) {
        let place = pixel(&self.screen, Self::spot(spot), 0);
        for gesture in [Gesture::Move, Gesture::Context(AllyClick::Follow)] {
            let event = HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture,
                pixel: place,
                shift,
            };
            let taken = self.screen.presenter.on_event(at(self.screen.now), event);
            taken.expect("a movement of the hand");
        }
    }

    /// Sends the hero on a way that takes longer than any of these tests, and has orders wait for the
    /// end of it that lead to both of the other spots.
    fn plan_ahead(&mut self) {
        self.screen.order(Action::Move(Vec2::ZERO));
        self.wait(4);
        for spot in [1, 2] {
            self.right_click(spot, true);
            self.wait(4);
        }
    }

    /// Whether a flag can be seen on both of them. It covers sixty pixels.
    fn flags_seen(&self) -> [bool; 2] {
        [1, 2].map(|spot| self.sees_flag(spot))
    }

    fn flags(&self) -> usize {
        let systems = self.systems().into_iter();
        systems.filter(|system| *system == FLAG).count()
    }

    /// The first unit that is like this, and where it is.
    fn find(&self, is_one: impl Fn(&UnitView) -> bool) -> (EntityId, Vec2) {
        let snapshot = self.screen.presenter.match_snapshot(at(self.screen.now));
        let frame = snapshot.frame.as_ref().expect("a match is on");
        let unit = frame.units().find(|unit| is_one(unit.observation()));
        let unit = unit.expect("a unit");
        (unit.observation().id, unit.position())
    }

    fn hero(&self) -> EntityId {
        self.find(|unit| unit.hero.is_some()).0
    }

    /// Waits until the hero is at one of the spots.
    fn wait_for_hero(&mut self, spot: usize) {
        for _ in 0..4 * LONG {
            self.wait(1);
            let (_, place) = self.find(|unit| unit.hero.is_some());
            let aside = place - Self::spot(spot);
            if [aside.x, aside.y]
                .map(Fixed::to_f32)
                .iter()
                .all(|aside| aside.abs() < 40.0)
            {
                return;
            }
        }
        panic!("the hero never comes to {spot}");
    }

    fn give(&mut self, make: impl Fn(Presented) -> Input) {
        let now = at(self.screen.now);
        let snapshot = self.screen.presenter.match_snapshot(now);
        let input = make(snapshot.frame.as_ref().expect("a match is on").presented());
        let given = self.screen.presenter.input(now, input);
        given.expect("an order");
    }

    fn sees_flag(&self, spot: usize) -> bool {
        self.tints(spot).green > 40
    }

    fn wait(&mut self, frames: usize) {
        for _ in 0..frames {
            self.screen.settle();
        }
    }

    /// The marks on the ground that are shown now, each by its system.
    fn marks(&self) -> Vec<(&'static str, EffectSnapshot)> {
        let shown = self.screen.presenter.effect_snapshots().into_iter();
        let marks = shown.filter_map(|effect| {
            let mut systems = [MOVE, ATTACK, DIRECTION, FLAG].into_iter();
            let system = systems.find(|system| effect.root.ends_with(&format!("/{system}")))?;
            (effect.draws.iter().map(|draw| draw.count).sum::<u32>() > 0)
                .then_some((system, effect))
        });
        marks.collect()
    }

    fn systems(&self) -> Vec<&'static str> {
        let marks = self.marks().into_iter();
        marks.map(|(system, _)| system).collect()
    }

    fn tints(&self, spot: usize) -> Tints {
        let picture = self.screen.picture();
        let [x, y] = pixel(&self.screen, Self::spot(spot), 0);
        let mut tints = Tints::default();
        for row in y - REACH..y + REACH {
            for column in x - REACH..x + REACH {
                let first = ((row * self.screen.size[0] + column) * 4) as usize;
                let [red, green, blue] = [0, 1, 2].map(|channel| {
                    i32::from(picture[first + channel]) - i32::from(self.before[first + channel])
                });
                tints.green += usize::from(green > 40 && green > red.max(blue) + 30);
                tints.red += usize::from(red > 40 && red > green.max(blue) + 30);
            }
        }
        tints
    }
}

/// Whether a mark stands on the ground where an order points, in a colour.
fn stands(mark: &EffectSnapshot, spot: usize, colour: [f32; 3]) -> bool {
    let place = Player::spot(spot);
    let aside = [place.x, place.y].map(Fixed::to_f32);
    let is_there = (0..2).all(|axis| (mark.points[0][axis] - aside[axis]).abs() < 12.0);
    is_there && mark.points[1] == colour
}

#[test]
fn a_click_on_the_ground_leaves_a_green_arrow_that_the_next_one_takes_the_place_of() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    let bare = (player.systems(), player.tints(0));
    player.right_click(0, false);
    player.wait(8);
    let first = (player.marks(), player.tints(0));
    player.screen.save("order_move");
    player.right_click(1, false);
    player.wait(8);
    let second = (player.marks(), player.tints(0), player.tints(1));
    player.screen.save("order_move_again");
    player.wait(90);
    let late = player.systems();
    expect(
        (
            bare.0.is_empty() && bare.1.green < 20,
            matches!(&first.0[..], [(MOVE, mark)] if stands(mark, 0, GREEN)),
            first.1.green > 200 && first.1.red < 20,
            matches!(&second.0[..], [(MOVE, mark)] if stands(mark, 1, GREEN)),
            second.1.green < 20 && second.2.green > 200,
            late,
        ),
        Expected::contract(
            "one arrow is on the ground at a time, green and where the last order leads, for a second",
            (true, true, true, true, true, Vec::new()),
        ),
    );
}

#[test]
fn an_order_to_attack_on_the_way_leaves_a_red_arrow() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    press(&mut player.screen, "KeyA");
    let place = pixel(&player.screen, Player::spot(0), 0);
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        player.screen.hand(gesture, place);
        player.wait(1);
    }
    player.wait(7);
    let (marks, tints) = (player.marks(), player.tints(0));
    player.screen.save("order_attack");
    expect(
        (
            matches!(&marks[..], [(ATTACK, mark)] if stands(mark, 0, RED)),
            tints.red > 300 && tints.green < 20,
        ),
        Expected::contract("the arrow of an attack is red", (true, true)),
    );
}

#[test]
fn orders_that_wait_for_others_leave_flags_until_one_does_not() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    player.right_click(0, false);
    player.wait(4);
    player.right_click(1, true);
    player.wait(4);
    player.right_click(2, true);
    player.wait(12);
    let queued = player.marks();
    let flags: Vec<_> = queued
        .iter()
        .filter(|(system, _)| *system == FLAG)
        .collect();
    let arrows: Vec<_> = queued
        .iter()
        .filter(|(system, _)| *system == MOVE)
        .collect();
    // It takes a flag a second to come up in full.
    player.wait(40);
    let tints = [1, 2].map(|spot| player.tints(spot));
    player.screen.save("order_queued");
    player.right_click(0, false);
    player.wait(30);
    let faded = [1, 2].map(|spot| player.tints(spot));
    player.screen.save("order_queued_after");
    expect(
        (
            matches!(&flags[..], [(_, first), (_, second)]
                if stands(first, 1, GREEN) && stands(second, 2, GREEN)),
            matches!(&arrows[..], [(_, mark)] if stands(mark, 2, GREEN)),
            tints.map(|tints| tints.green > 40),
            faded.map(|tints| tints.green < 20),
        ),
        Expected::contract(
            "a flag stands wherever a queued order leads, with the arrow of the last, and all of them go with an order that is not queued",
            (true, true, [true; 2], [true; 2]),
        ),
    );
}

/// With Alt held a hero goes straight, if the player has set it so.
#[test]
fn an_order_to_go_straight_leaves_an_arrow_of_its_own() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    let client = player.screen.presenter.client_mut();
    client.set_setting("cl_dota_alt_unit_movetodirection", true);
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    player.wait(2);
    player.screen.key("AltLeft", alt, true);
    player.wait(2);
    player.right_click(0, false);
    player.screen.key("AltLeft", Modifiers::default(), false);
    player.wait(8);
    let (marks, tints) = (player.marks(), player.tints(0));
    player.screen.save("order_direction");
    expect(
        (
            matches!(&marks[..], [(DIRECTION, mark)] if stands(mark, 0, GREEN)),
            tints.green > 200,
        ),
        Expected::contract("the arrow of a straight way is its own", (true, true)),
    );
}

/// An order at a unit has rings about it for an answer, and takes the arrow away.
#[test]
fn an_order_at_a_unit_takes_the_arrow_away() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    player.right_click(0, false);
    player.wait(4);
    let first = player.systems();
    let hero = player.hero();
    player.screen.order(Action::Follow(hero));
    player.wait(4);
    expect(
        (first, player.systems()),
        Expected::contract("no arrow is left", (vec![MOVE], vec![])),
    );
}

/// The game has a flag fade after two seconds, though its order still waits. Here it tells where the
/// way leads for as long as there is any, also to who looked elsewhere meanwhile.
#[test]
fn a_flag_stands_for_as_long_as_its_order_waits_whether_it_is_looked_at_or_not() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    player.plan_ahead();
    player.wait(LONG);
    let watched = player.flags_seen();
    player.screen.save("order_flags_watched");
    let [middle, _] = aim_places();
    let away = middle + Vec2::from_ints(0, 6000);
    let now = at(player.screen.now);
    player.screen.presenter.focus_point(now, away);
    player.wait(LONG);
    let unseen = player.flags();
    let now = at(player.screen.now);
    player.screen.presenter.focus_point(now, middle);
    player.wait(4);
    let seen_again = player.flags_seen();
    player.screen.save("order_flags_seen_again");
    player.wait(LONG);
    let still = player.flags_seen();
    expect(
        (watched, unseen, seen_again, still),
        Expected::contract(
            "both flags stand after seconds on the screen, off it and on it again",
            ([true; 2], 0, [true; 2], [true; 2]),
        ),
    );
}

#[test]
fn whatever_empties_the_queue_takes_its_flags_and_the_arrow_away() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    let call = AbilitySlot::new(0).expect("a slot");
    let hero = player.hero();
    let left = [
        Action::Stop,
        Action::Hold,
        Action::Cast(call, Target::None),
        Action::Follow(hero),
    ]
    .map(|action| {
        player.plan_ahead();
        player.wait(60);
        player.right_click(2, true);
        player.wait(4);
        let has_arrow = |player: &Player| player.systems().contains(&MOVE);
        let before = (has_arrow(&player), player.flags_seen());
        player.screen.order(action);
        player.wait(1);
        let is_arrow_left = has_arrow(&player);
        player.wait(60);
        let is_bare = [1, 2].map(|spot| player.tints(spot).green < 20);
        (before, is_arrow_left, is_bare)
    });
    expect(
        left,
        Expected::contract(
            "of an arrow and two flags the arrow is gone at once and the flags soon",
            [((true, [true; 2]), false, [true; 2]); 4],
        ),
    );
}

/// It goes off beside the way, which leads on to where it did.
#[test]
fn an_item_that_is_used_at_once_leaves_the_flags_where_they_are() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    let item = dotaoss_core::item_by_key("item_black_king_bar").expect("an item");
    player.screen.act(Action::Setup(Cheat::Item { item }));
    player.plan_ahead();
    player.wait(60);
    let bar = ItemSlot::new(0).expect("a slot");
    player.screen.order(Action::Use(bar, Target::None));
    player.wait(LONG);
    let tints = player.flags_seen();
    player.screen.save("order_flags_after_an_item");
    expect(
        (player.flags(), tints),
        Expected::contract("both flags stand", (2, [true; 2])),
    );
}

#[test]
fn an_order_to_attack_on_the_way_that_waits_leaves_a_red_arrow_and_a_green_flag() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    player.screen.order(Action::Move(Vec2::ZERO));
    player.wait(4);
    press(&mut player.screen, "KeyA");
    let place = pixel(&player.screen, Player::spot(1), 0);
    player.screen.click_with_shift(place);
    player.wait(4);
    let marks = player.marks();
    player.screen.save("order_attack_queued");
    let has = |system: &str, colour| {
        let mut marks = marks.iter();
        marks.any(|(own, mark)| *own == system && stands(mark, 1, colour))
    };
    expect(
        (marks.len(), has(ATTACK, RED), has(FLAG, GREEN)),
        Expected::contract("the colours of the game", (2, true, true)),
    );
}

#[test]
fn a_flag_goes_once_its_order_is_carried_out() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    player.right_click(0, false);
    player.wait(4);
    player.right_click(1, true);
    player.wait(90);
    let on_the_way = player.flags();
    player.wait(3 * LONG);
    expect(
        (on_the_way, player.flags()),
        Expected::contract("a flag on the way, and none after it", (1, 0)),
    );
}

/// It stands on the spot for that, with nothing left to wait for.
#[test]
fn a_flag_stands_while_its_hero_turns_round_for_it() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    player.right_click(2, false);
    player.wait(4);
    player.right_click(3, true);
    player.wait_for_hero(2);
    // One that is let go of can be seen for another second.
    let flags = [15, 75].map(|frames| {
        player.wait(frames);
        player.flags()
    });
    player.screen.save("order_flags_turned_round");
    player.wait_for_hero(3);
    player.wait(90);
    expect(
        (flags, player.flags()),
        Expected::contract("it stands until the hero is there", ([1; 2], 0)),
    );
}

#[test]
fn a_flag_stands_through_a_pause_on_the_way_to_it() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    player.right_click(0, false);
    player.wait(4);
    player.right_click(2, true);
    player.wait_for_hero(0);
    player.wait(12);
    let place = |player: &Player| player.find(|unit| unit.hero.is_some()).1;
    player.give(|_| Input::Transport(Control::Pause));
    player.wait(30);
    let before = place(&player);
    player.wait(60);
    let has_stood = place(&player) == before;
    let paused = player.sees_flag(2);
    player.give(|_| Input::Transport(Control::Resume));
    player.wait(20);
    let goes_on = place(&player) != before;
    expect(
        (has_stood, paused, goes_on, player.sees_flag(2)),
        Expected::contract(
            "the flag stands and the hero goes on to it",
            (true, true, true, true),
        ),
    );
}

#[test]
fn an_order_takes_away_the_flags_of_those_it_is_given_to() {
    let _gpu = gpu_permit();
    let mut player = Player::new();
    player.plan_ahead();
    player.wait(60);
    let is_own = |unit: &UnitView| unit.owner == Some(SlotId::of::<0>());
    let (courier, _) = player.find(|unit| unit.kind == UnitKind::Courier && is_own(unit));
    let hero = player.hero();
    player.give(|stamp| Input::Select(stamp, courier));
    let somewhere = Player::spot(0);
    player.screen.order(Action::Move(somewhere));
    player.wait(60);
    let after_courier = player.flags_seen();
    player.screen.save("order_flags_after_the_courier");
    player.screen.order(Action::Stop);
    player.wait(60);
    let after_its_stop = player.flags_seen();
    // With Control held all but the courier are told, whoever is in hand.
    player.give(|stamp| Input::PlayByAll(stamp, Action::Move(Vec2::ZERO)));
    player.wait(60);
    let after_all = player.flags_seen();
    player.give(|stamp| Input::Select(stamp, hero));
    expect(
        (after_courier, after_its_stop, after_all),
        Expected::contract(
            "the flags of the hero stay when the courier is sent off, and go when all are",
            ([true; 2], [true; 2], [false; 2]),
        ),
    );
}
