//! What Mirana shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G13-016a: Starfall target impact sound is not heard on the struck foe"]
fn mirana_starfall_is_heard_on_the_foe_it_is_seen_to_strike() {
    let mut duel = Duel::against(HeroId::MIRANA, HeroId::AXE, [300, 0]);
    let foe = duel.foe.expect("a foe");
    let hp_before = duel.read(foe, |unit| unit.hp);
    duel.cast("mirana_starfall", Aim::Nobody);
    let mut star_whole = 0;
    for _ in 0..45 {
        duel.ticks(1);
        star_whole = star_whole.max(duel.screen.drawn_whole("/mirana_starfall_attack.vpcf"));
    }
    let damage = hp_before - duel.read(foe, |unit| unit.hp);

    duel.expect_heard(&[("Ability.Starfall", 1)]);
    expect(
        star_whole > 0,
        Expected::contract("a star renders whole on the struck foe", true),
    );
    expect(
        damage > 50,
        Expected::contract("Starfall damages the foe", true),
    );
    expect(
        duel.screen.heard("Ability.StarfallImpact") > 0,
        Expected::contract("Starfall impact is heard on the struck foe", true),
    );
}
