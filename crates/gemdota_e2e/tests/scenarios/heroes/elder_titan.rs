//! What Elder Titan shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

#[test]
fn the_earth_splits_with_its_sounds() {
    let mut duel = Duel::against(HeroId::ELDER_TITAN, HeroId::AXE, [330, 0]);
    duel.cast("elder_titan_earth_splitter", Aim::Ground([700, 0]));
    let mut cracks = false;
    for _ in 0..60 {
        duel.ticks(1);
        if duel.screen.drawn("elder_titan_earth_splitter.vpcf") > 0 {
            cracks = true;
            break;
        }
    }
    duel.ticks(40);
    expect(
        cracks,
        Expected::contract("Earth Splitter draws along the ground", true),
    );
    duel.expect_heard(&[("Hero_ElderTitan.EarthSplitter.Cast", 1)]);
}
