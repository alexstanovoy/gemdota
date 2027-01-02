use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

const FIELD: &str = "crystal_maiden_freezing_field";
const EXPLOSION: &str = "maiden_freezing_field_explosion";
const BANG: &str = "hero_Crystal.freezingField.explosion";

fn against_axe(away: i32) -> Duel {
    Duel::against(HeroId::CRYSTAL_MAIDEN, HeroId::AXE, [away, 0])
}

#[test]
fn crystal_nova_bursts_where_it_is_aimed_and_is_heard() {
    let mut duel = against_axe(450);
    duel.cast("crystal_maiden_crystal_nova", Aim::UnderFoe);
    duel.ticks(12);
    duel.expect_drawn("maiden_crystal_nova", 50);
    duel.ticks(90);
    duel.expect_heard(&[("Hero_Crystal.CrystalNova", 1)]);
    expect(
        duel.screen.drawn("maiden_crystal_nova"),
        Expected::contract("the nova is over", 0),
    );
}

/// The explosions come down around her whether or not anybody is there to be hurt.
#[test]
#[ignore = "red: GD-G05-001: the server tells of no explosion that hurts nobody"]
fn freezing_field_explodes_around_her_with_nobody_there() {
    let mut duel = Duel::alone(HeroId::CRYSTAL_MAIDEN);
    duel.ticks(30);
    duel.screen.forget();
    duel.cast(FIELD, Aim::Nobody);
    duel.ticks(60);
    duel.expect_drawn("maiden_freezing_field_snow", 1);
    duel.expect_heard(&[("hero_Crystal.freezingField.wind", 1)]);
    let [crystals, bangs] = [
        duel.screen.effects(EXPLOSION).len(),
        duel.screen.heard(BANG),
    ];
    expect(
        (crystals, bangs, crystals >= 5 && bangs >= 5),
        Expected::contract(
            "five or more of both in two seconds",
            (crystals, bangs, true),
        ),
    );
}

/// Each explosion is where its crystal comes down, 195 to 785 units from her, and not on whoever it
/// hurts.
#[test]
#[ignore = "red: GD-G05-002: an explosion is drawn on whom it hurts"]
fn freezing_field_explosions_are_spread_and_heard_around_a_foe() {
    let mut duel = against_axe(450);
    duel.cast(FIELD, Aim::Nobody);
    duel.ticks(75);
    let effects = duel.screen.effects(EXPLOSION).into_iter();
    let mut spots: Vec<[i32; 2]> = effects
        .map(|effect| [effect.points[0][0] as i32, effect.points[0][1] as i32])
        .collect();
    spots.sort_unstable();
    spots.dedup();
    let bangs = duel.screen.heard(BANG);
    expect(
        (spots.len(), bangs, spots.len() >= 5 && bangs >= 5),
        Expected::contract(
            "five or more places, each heard",
            (spots.len(), bangs, true),
        ),
    );
}

#[test]
fn frostbite_holds_a_foe_in_ice_that_is_seen_and_heard() {
    let mut duel = against_axe(350);
    duel.cast("crystal_maiden_frostbite", Aim::Foe);
    duel.ticks(35);
    duel.expect_drawn("maiden_frostbite", 1);
    duel.expect_heard(&[("hero_Crystal.frostbite", 1)]);
}

#[test]
fn a_crystal_clone_is_left_behind_and_bursts_within_hearing() {
    let mut duel = against_axe(350);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(10);
    duel.cast("crystal_maiden_crystal_clone", Aim::Ground([-300, 200]));
    duel.ticks(30);
    let coats = duel
        .screen
        .effects("status_fx/crystal_maiden_crystal_clone");
    expect(
        coats.len(),
        Expected::contract("a figure of ice stands there", 1),
    );
    duel.ticks(130);
    duel.expect_heard(&[("Hero_Crystal.CrystalClone.Destroy", 1)]);
}
