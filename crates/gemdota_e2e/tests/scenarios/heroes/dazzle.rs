use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

fn against_axe(away: [i32; 2]) -> Duel {
    Duel::against(HeroId::DAZZLE, HeroId::AXE, away)
}

/// Shadow Wave over himself and a friend, which lays Weave on both.
fn woven() -> Duel {
    let mut duel = against_axe([900, 0]);
    duel.friend = Some(duel.summon(HeroId::CRYSTAL_MAIDEN, false, [250, 200]));
    duel.ticks(60);
    duel.screen.forget();
    duel.cast("dazzle_shadow_wave", Aim::Friend);
    duel.ticks(20);
    duel
}

/// Poison Touch on a foe, until it has struck.
fn poisoned() -> Duel {
    let mut duel = against_axe([400, 0]);
    duel.cast("dazzle_poison_touch", Aim::Foe);
    duel.ticks(40);
    duel.expect_heard(&[("Hero_Dazzle.Poison_Touch", 1)]);
    duel
}

/// Nothl Projection as the soul leaves the body, and where the soul is.
fn projected(ticks: usize) -> (Duel, [f32; 2]) {
    let mut duel = against_axe([900, 300]);
    duel.cast("dazzle_nothl_projection", Aim::Ground([400, 200]));
    duel.ticks(ticks);
    duel.expect_heard(&[("Hero_Dazzle.NothlProjection.Soul", 1)]);
    let tether = duel.screen.effects("dazzle_nothl_voyage_tether");
    let [x, y, _] = tether.first().expect("the tether is drawn").points[0];
    (duel, [x, y])
}

#[test]
fn shallow_grave_is_seen_and_heard_on_whom_it_keeps_alive() {
    let mut duel = against_axe([900, 0]);
    duel.cast("dazzle_shallow_grave", Aim::Own);
    duel.ticks(40);
    duel.expect_drawn("dazzle_shallow_grave", 50);
    duel.expect_heard(&[("Hero_Dazzle.Shallow_Grave", 1)]);
}

#[test]
fn shadow_wave_leaps_to_a_friend_and_is_heard() {
    let duel = woven();
    duel.expect_drawn("dazzle_shadow_wave", 50);
    duel.expect_heard(&[("Hero_Dazzle.Shadow_Wave", 1)]);
}

#[test]
fn weave_shows_its_shield_over_himself_and_a_friend() {
    let mut duel = woven();
    duel.ticks(5);
    let shields = duel.screen.effects("dazzle_armor_friend");
    expect(shields.len(), Expected::contract("shields over friends", 2));
}

/// The number over whom Weave is on is the armor that it takes, 3.9 for each layer at level 30.
#[test]
#[ignore = "red: GD-G05-031: the number over a foe under Weave counts layers"]
fn the_number_over_a_foe_under_weave_is_the_armor_it_lost() {
    let over = poisoned().screen.effects("dazzle_armor_enemy");
    let told = over.first().expect("the shield is over the foe").points[2];
    expect(told[1].round() as i32, Expected::contract("the armor", 4));
}

#[test]
#[ignore = "red: GD-G05-032: Weave is silent as Poison Touch lays it"]
fn weave_is_heard_as_poison_touch_lays_it() {
    let duel = poisoned();
    let laid = !duel.screen.effects("dazzle_armor_enemy").is_empty();
    expect(laid, Expected::contract("it is laid", true));
    duel.expect_heard(&[("Hero_Dazzle.BadJuJu.Target", 1)]);
}

#[test]
#[ignore = "red: GD-G05-033: the soul of Dazzle looks like his body"]
fn his_soul_goes_in_a_dark_cloud() {
    projected(30).0.expect_drawn("dazzle_nothl_voyage_soul", 1);
}

#[test]
#[ignore = "red: GD-G05-034: the lights of a leaving soul stay on the body"]
fn the_lights_of_a_leaving_soul_go_with_the_soul() {
    let (duel, soul) = projected(17);
    let lights = duel.screen.effects("generic_hero_status/respawn");
    let [x, y, _] = lights.first().expect("the lights are drawn").points[0];
    let away = (x - soul[0]).hypot(y - soul[1]);
    expect(
        (away, away < 100.),
        Expected::contract("within 100 units of the soul", (away, true)),
    );
}
