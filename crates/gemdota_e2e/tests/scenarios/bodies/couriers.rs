//! A courier looks as its side and as it walks or flies.
use super::*;
use dotaoss_proto::{EntityId, Team, UnitKind, Vec2};

/// The rows of the table of forms that this is about.
pub(in super::super) const ROWS: [(&str, u8); 3] = [
    ("modifier_courier_flying", 1),
    ("modifier_courier_flying", 1),
    ("npc_dota_courier", 1),
];

/// Where either of the two stands in the picture.
const PLACES: [(&str, [u32; 4]); 2] = [
    ("Radiant", [420, 200, 620, 460]),
    ("Dire", [660, 200, 860, 460]),
];

fn of_side(player: &mut Client, kind: UnitKind, team: Team) -> Option<(EntityId, Vec2)> {
    let frame = player.frame();
    let mut units = frame.snapshot().units.iter();
    let own = units.find(|unit| unit.kind == kind && unit.team == team);
    own.map(|own| (own.id, own.pos))
}

fn courier(player: &mut Client, team: Team) -> Option<(EntityId, Vec2)> {
    of_side(player, UnitKind::Courier, team)
}

/// What a player does next, their unit of this kind does.
fn select(player: &mut Client, kind: UnitKind, team: Team) {
    let (own, _) = of_side(player, kind, team).expect("a unit of one's own");
    let at = player.frame().presented();
    player.act(Input::Select(at, own));
}

/// Between the outer towers of the middle lane, out of reach of both.
const MIDDLE: [i32; 2] = [-200, -200];

/// Both couriers walk to the middle, stand there side by side, and learn to fly.
fn meeting() -> Recording {
    const MOST: usize = 1_800;
    let spots = [-110, 110].map(|side| on_map([MIDDLE[0] + side, MIDDLE[1]]));
    Played::record_from_start([HeroId::AXE, HeroId::CENTAUR], |played| {
        let sides = [Team::Radiant, Team::Dire];
        let is_there = (0..300).find(|_| {
            played.step(1);
            let mut seen = sides.into_iter();
            seen.all(|team| courier(&mut played.first, team).is_some())
                && courier(&mut played.second, Team::Dire).is_some()
        });
        is_there.expect("both couriers at home");
        let players = [&mut played.first, &mut played.second];
        for ((player, team), [x, y]) in players.into_iter().zip(sides).zip(spots) {
            select(player, UnitKind::Courier, team);
            order(player, Action::Move(Vec2::from_ints(x, y)));
        }
        let are_there = |played: &mut Played| {
            sides.into_iter().zip(spots).all(|(team, [x, y])| {
                let (_, at) = courier(&mut played.first, team).expect("a courier");
                let far = [(at.x.raw >> 16) - x, (at.y.raw >> 16) - y];
                far.into_iter().all(|far| far.abs() < 24)
            })
        };
        let walked = (0..MOST).find(|_| {
            played.step(1);
            are_there(played)
        });
        walked.expect("both couriers in the middle");
        played.step(30);
        played.mark("walk");
        let players = [&mut played.first, &mut played.second];
        for (player, team) in players.into_iter().zip(sides) {
            select(player, UnitKind::Hero, team);
            setup(player, Cheat::Levels { count: 9 });
        }
        played.step(60);
        played.mark("fly");
        played.step(10);
    })
}

fn form(frame: &FrameCapture, team: &str) -> Option<String> {
    let mut units = frame.world.units.iter();
    let courier = units
        .find(|unit| unit.template.as_deref() == Some("npc_dota_courier") && unit.team == team);
    courier.expect("a courier in the picture").form.clone()
}

/// How red, green and blue what stands there is against the same place without it.
fn colour(frame: &FrameCapture, empty: &FrameCapture, area: [u32; 4]) -> [f64; 3] {
    let [left, top, right, bottom] = area;
    let [width, _] = frame.meta.viewport;
    let mut sum = [0.0; 3];
    let mut count = 0.0;
    for at in (top..bottom).flat_map(|y| (left..right).map(move |x| ((y * width + x) * 4) as usize))
    {
        let of = |frame: &FrameCapture| [0, 1, 2].map(|part| f64::from(frame.rgba8[at + part]));
        let (seen, ground) = (of(frame), of(empty));
        let differs: f64 = seen.iter().zip(ground).map(|(a, b)| (a - b).abs()).sum();
        if differs > 48.0 {
            count += 1.0;
            sum.iter_mut()
                .zip(seen)
                .for_each(|(sum, seen)| *sum += seen);
        }
    }
    hold("a courier stands there", count > 1_500.0, count);
    sum.map(|sum| sum / count)
}

/// The donkey of Dire has another coat than that of Radiant, and both have wings to fly with.
#[test]
fn each_side_has_its_own_courier_that_walks_and_then_flies_on_wings() {
    let recording = meeting();
    let middle = |name, mark: &str, lead| Shot {
        name,
        tick: recording.marks[mark].tick,
        lead: Some(lead),
        focus: on_map(MIDDLE),
        viewer: CapturePerspective::Spectator,
    };
    let start = recording.path.keys().next().expect("a first tick");
    let empty = Shot {
        name: "couriers_not_there",
        tick: start + 40,
        lead: Some(4),
        focus: on_map(MIDDLE),
        viewer: CapturePerspective::Spectator,
    };
    let shots = [
        empty,
        middle("couriers_walk", "walk", 10),
        middle("couriers_fly", "fly", 30),
    ];
    let frames = shoot(&recording, &shots);
    let forms = ["couriers_walk", "couriers_fly"]
        .map(|name| PLACES.map(|(team, _)| form(&frames[name], team)));
    let forms = forms
        .each_ref()
        .map(|sides| sides.each_ref().map(Option::as_deref));
    expect(
        forms,
        Expected::contract(
            "item 595 of items_game.txt has four models",
            [
                [None, Some("npc_dota_courier/1/Dire")],
                [
                    Some("modifier_courier_flying/1/Radiant"),
                    Some("modifier_courier_flying/1/Dire"),
                ],
            ],
        ),
    );
    let empty = &frames["couriers_not_there"];
    for name in ["couriers_walk", "couriers_fly"] {
        let [radiant, dire] = PLACES.map(|(_, place)| colour(&frames[name], empty, place));
        let apart: f64 = radiant.iter().zip(dire).map(|(a, b)| (a - b).abs()).sum();
        hold("coats of their own", apart > 24.0, (name, radiant, dire));
    }
    for (team, place) in PLACES {
        let moved = changed(&frames["couriers_walk"], &frames["couriers_fly"], place);
        hold("wings", moved > 2_500, (team, moved));
    }
}

/// She whistles, and the courier is seen and heard arriving beside her.
#[test]
fn a_special_delivery_is_seen_and_heard_to_arrive() {
    let mut stage = super::stage::Stage::against(HeroId::MARCI, HeroId::AXE, [450, 0]);
    stage.upgrade(true);
    stage.upgrade(false);
    stage.ticks(10);
    stage.forget();
    stage.cast("marci_special_delivery", Target::None);
    let film = stage.film_ticks(90);
    stage.expect_aloud(0.05);
    let cast = stage.heard("Hero_Marci.SpecialDelivery.Cast") > 0;
    let courier = stage.heard("Hero_Marci.SpecialDelivery.Courier") > 0;
    expect(
        (cast, courier),
        Expected::contract("the whistle and courier arrival are heard", (true, true)),
    );
    let seen = film.drawn_whole("marci_courier_recall.vpcf") > 0;
    expect(
        (seen, &film.max_whole),
        Expected::contract(
            "the Special Delivery courier recall effect is drawn whole",
            (true, &film.max_whole),
        ),
    );
}
