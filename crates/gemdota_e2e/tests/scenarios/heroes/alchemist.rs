//! What Alchemist shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G01-003a: a thrown Unstable Concoction bursts in Alchemist's hand because effect end reasons are not distinguished"]
fn a_thrown_concoction_bursts_on_its_target_alone() {
    let mut duel = Duel::against(HeroId::ALCHEMIST, HeroId::AXE, [700, 0]);
    duel.cast("alchemist_unstable_concoction", Aim::Nobody);
    duel.ticks(45);
    duel.screen.forget();

    duel.cast("alchemist_unstable_concoction_throw", Aim::Foe);
    for _ in 0..16 {
        duel.ticks(1);
        if duel.screen.heard("Hero_Alchemist.UnstableConcoction.Throw") > 0 {
            break;
        }
    }

    let mut in_hand = 0;
    for _ in 0..6 {
        duel.ticks(1);
        in_hand = in_hand.max(
            duel.screen
                .drawn("alchemist_unstable_concoction_explosion.vpcf"),
        );
    }
    let early = duel.screen.heard("Hero_Alchemist.UnstableConcoction.Stun");

    let mut burst = 0;
    for _ in 0..35 {
        duel.ticks(1);
        burst = burst.max(
            duel.screen
                .drawn("alchemist_unstable_concoction_explosion.vpcf"),
        );
    }

    expect(
        (burst, burst > 0),
        Expected::contract("the concoction bursts where it strikes", (burst, true)),
    );
    duel.expect_heard(&[("Hero_Alchemist.UnstableConcoction.Stun", 1)]);
    expect(
        early,
        Expected::contract("the stun has not sounded before impact", 0),
    );
    expect(
        in_hand,
        Expected::contract("the concoction does not burst in the hand that threw it", 0),
    );
}
