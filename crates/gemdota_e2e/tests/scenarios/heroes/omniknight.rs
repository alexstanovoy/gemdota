//! What Omniknight shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G15-012: Guardian Angel wings are not drawn on Omniknight himself"]
fn a_guardian_angel_gives_wings_to_its_bearer() {
    let mut duel = Duel::against(HeroId::OMNIKNIGHT, HeroId::AXE, [300, 0]);
    duel.cast("omniknight_guardian_angel", Aim::Nobody);
    let mut halo_drawn = 0;
    let mut wings_drawn = 0;
    for _ in 0..90 {
        duel.ticks(1);
        halo_drawn = halo_drawn.max(
            duel.screen
                .drawn("/omniknight_guardian_angel_halo_buff.vpcf"),
        );
        wings_drawn = wings_drawn.max(
            duel.screen
                .drawn("/omniknight_guardian_angel_wings_buff.vpcf"),
        );
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Omniknight.GuardianAngel.Cast") > 0,
        ),
        Expected::contract("Guardian Angel cast is heard aloud", (true, true)),
    );
    expect(
        halo_drawn > 0,
        Expected::contract("Guardian Angel halo is drawn", true),
    );
    expect(
        wings_drawn > 0,
        Expected::contract("Guardian Angel wings are drawn on its bearer", true),
    );
}

#[test]
#[ignore = "red: GD-G15-004: Hammer of Purity target impact sound is missing"]
fn a_hammer_of_purity_is_heard_on_whom_it_strikes() {
    let mut duel = Duel::against(HeroId::OMNIKNIGHT, HeroId::AXE, [250, 0]);
    duel.cast("omniknight_hammer_of_purity", Aim::Foe);
    let mut hit_drawn = 0;
    for _ in 0..65 {
        duel.ticks(1);
        hit_drawn = hit_drawn.max(
            duel.screen
                .drawn("/omniknight_shard_hammer_of_purity_target.vpcf"),
        );
    }
    expect(
        hit_drawn > 0,
        Expected::contract(
            "Hammer of Purity strike effect is drawn on the target",
            true,
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Omniknight.Attack") > 0,
        ),
        Expected::contract("Omniknight's swing is heard aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_Omniknight.HammerOfPurity.Target") > 0,
        Expected::contract("Hammer of Purity impact is heard on the target", true),
    );
}

#[test]
fn purification_is_seen_and_heard_on_whom_it_mends() {
    let mut duel = Duel::against(HeroId::OMNIKNIGHT, HeroId::AXE, [400, 0]);
    duel.cast("omniknight_purification", Aim::Own);
    let mut drawn = 0;
    for _ in 0..35 {
        duel.ticks(1);
        drawn = drawn.max(duel.screen.drawn("/omniknight_purification.vpcf"));
    }
    expect(
        drawn > 0,
        Expected::contract("Purification burst is drawn on its target", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Omniknight.Purification") > 0,
        ),
        Expected::contract("Purification is heard aloud", (true, true)),
    );
}
