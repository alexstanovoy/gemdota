//! What Phantom Lancer shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

#[test]
fn lance_and_doppelganger_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::PHANTOM_LANCER, HeroId::AXE, [800, 0]);
    duel.cast("phantom_lancer_spirit_lance", Aim::Foe);
    let mut lance_drawn = 0;
    for _ in 0..50 {
        duel.ticks(1);
        lance_drawn = lance_drawn.max(
            duel.screen
                .drawn("/phantomlancer_spiritlance_projectile.vpcf"),
        );
    }
    expect(
        lance_drawn > 0,
        Expected::contract("Spirit Lance projectile is drawn in flight", true),
    );

    duel.cast("phantom_lancer_doppelwalk", Aim::Ground([-300, 0]));
    duel.ticks(60);

    duel.expect_heard(&[
        ("Hero_PhantomLancer.SpiritLance.Throw", 1),
        ("Hero_PhantomLancer.SpiritLance.Impact", 1),
        ("Hero_PhantomLancer.Doppelganger.Cast", 1),
    ]);
    let copies = duel
        .units(|unit| (unit.is_illusion && unit.hp > 0).then_some(unit.id))
        .len();
    expect(
        (copies, copies >= 2),
        Expected::contract("Doppelganger spawns at least two illusions", (copies, true)),
    );
}
