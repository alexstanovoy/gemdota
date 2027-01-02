//! What Jakiro shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

fn against_axe() -> Duel {
    Duel::against(HeroId::JAKIRO, HeroId::AXE, [500, 0])
}

#[test]
fn jakiro_breathes_ice_and_fire_and_both_are_seen_and_heard() {
    let mut duel = against_axe();
    duel.cast("jakiro_dual_breath", Aim::Foe);
    let (mut ice, mut fire) = (0, 0);
    for _ in 0..50 {
        duel.ticks(1);
        ice = ice.max(duel.screen.drawn("/jakiro_dual_breath_ice.vpcf"));
        fire = fire.max(duel.screen.drawn("/jakiro_dual_breath_fire.vpcf"));
    }
    expect(
        (ice, ice > 50),
        Expected::contract("the ice breath is drawn", (ice, true)),
    );
    expect(
        (fire, fire > 50),
        Expected::contract("the fire breath is drawn", (fire, true)),
    );
    expect(
        duel.screen.heard("Hero_Jakiro.DualBreath.Cast") > 0,
        Expected::contract("the cast is heard", true),
    );
    duel.expect_heard(&[("Hero_Jakiro.DualBreath.Burn", 1)]);
}

#[test]
fn jakiro_ice_path_and_macropyre_cover_the_ground_and_are_heard() {
    let mut duel = against_axe();
    duel.cast("jakiro_ice_path", Aim::Ground([600, 0]));
    let mut ice = 0;
    for _ in 0..40 {
        duel.ticks(1);
        ice = ice.max(duel.screen.drawn("/jakiro_ice_path.vpcf"));
    }
    duel.cast("jakiro_macropyre", Aim::Ground([600, 0]));
    let mut fire = 0;
    for _ in 0..70 {
        duel.ticks(1);
        fire = fire.max(duel.screen.drawn("/jakiro_macropyre.vpcf"));
    }
    expect(
        (ice, ice > 100),
        Expected::contract("Ice Path is drawn", (ice, true)),
    );
    expect(
        (fire, fire > 100),
        Expected::contract("Macropyre is drawn", (fire, true)),
    );
    duel.expect_heard(&[
        ("Hero_Jakiro.IcePath", 1),
        ("Hero_Jakiro.IcePath.Cast", 1),
        ("Hero_Jakiro.Macropyre.Cast", 1),
        ("hero_jakiro.macropyre", 1),
    ]);
}
