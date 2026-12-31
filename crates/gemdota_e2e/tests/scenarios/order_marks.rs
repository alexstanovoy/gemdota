//! What an order leaves on the ground where it points, on the screen of the player who gives it.
use super::{
    aims::{demo_of, pixel, press},
    gpu_permit,
    screen::{Screen, at},
};
use dotaoss_proto::{Fixed, Vec2};
use gemdota_engine::api::{AllyClick, Gesture, Input};
use gemdota_present::{HostEvent, Modifiers, capture::EffectSnapshot};
use gemdota_testkit::{Expected, capture::looks::aim_places, expect};
use gemdota_ui::Pointer;

const MOVE: &str = "clicked_occlusion_basemove.vpcf";
const ATTACK: &str = "clicked_occlusion_basemove_attack.vpcf";
const DIRECTION: &str = "clicked_moveto.vpcf";
const FLAG: &str = "waypoint_flag.vpcf";
const GREEN: [f32; 3] = [0.0, 255.0, 0.0];
const RED: [f32; 3] = [255.0, 0.0, 0.0];
/// Where orders point, from the middle of the screen, on open ground.
const SPOTS: [[i32; 2]; 3] = [[260, 40], [120, -260], [420, -200]];
/// How far around a mark the screen is looked at, in pixels.
const REACH: u32 = 70;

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
    let now = at(player.screen.now);
    let snapshot = player.screen.presenter.match_snapshot(now);
    let frame = snapshot.frame.as_ref().expect("a match is on");
    let hero = frame.units().find(|unit| unit.observation().hero.is_some());
    let hero = hero.expect("a hero").observation().id;
    let follow = gemdota_engine::api::Action::Follow(hero);
    let input = Input::Play(frame.presented(), follow);
    let given = player.screen.presenter.input(now, input);
    given.expect("an order");
    player.wait(4);
    expect(
        (first, player.systems()),
        Expected::contract("no arrow is left", (vec![MOVE], vec![])),
    );
}
