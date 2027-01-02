//! What Huskar shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

fn against_axe(away: i32) -> Duel {
    Duel::against(HeroId::HUSKAR, HeroId::AXE, [away, 0])
}

#[test]
#[ignore = "red: GD-G09-006: Life Break splashes on Huskar himself as well as his target"]
fn huskar_life_break_splashes_only_the_one_he_leaps_at() {
    let mut duel = against_axe(450);
    // Health cost must apply so Life Break deals its self-damage as in a normal match.
    duel.cheat(Cheat::Wtf { on: false });
    duel.ticks(2);
    duel.screen.forget();
    duel.cast("huskar_life_break", Aim::Foe);
    duel.ticks(10);
    let mut places = BTreeMap::new();
    for _ in 0..12 {
        duel.ticks(1);
        for effect in duel.screen.effects("/huskar_life_break.vpcf") {
            let drawn: u32 = effect.draws.iter().map(|draw| draw.count).sum();
            if drawn > 0 {
                let [x, y, _] = effect.points[0];
                let place = [x as i32, y as i32];
                places
                    .entry((effect.started_micros, place))
                    .or_insert(place);
            }
        }
    }
    let spots: Vec<[i32; 2]> = places.into_values().collect();
    duel.expect_heard(&[("Hero_Huskar.Life_Break", 1)]);
    expect(
        (spots.len(), &spots),
        Expected::contract("one Life Break splash, on the target alone", (1, &spots)),
    );
}

#[test]
#[ignore = "red: GD-G09-036: Inner Fire leaves no push flames on pushed enemies"]
fn huskar_inner_fire_burns_on_those_it_pushes() {
    let mut duel = against_axe(250);
    duel.cast("huskar_inner_fire", Aim::Nobody);
    let (mut flame, mut push) = (0, 0);
    for _ in 0..40 {
        duel.ticks(1);
        flame = flame.max(duel.screen.drawn("/huskar_inner_fire.vpcf"));
        push = push.max(duel.screen.drawn("/huskar_inner_fire_push.vpcf"));
    }
    duel.expect_heard(&[("Hero_Huskar.Inner_Fire.Cast", 1)]);
    expect(
        (flame, flame > 20),
        Expected::contract("the Inner Fire ring burns", (flame, true)),
    );
    expect(
        push > 0,
        Expected::contract("flames trail from the pushed enemy", true),
    );
}
