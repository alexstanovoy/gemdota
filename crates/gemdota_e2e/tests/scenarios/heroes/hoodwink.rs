//! What Hoodwink shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

fn against_axe(away: i32) -> Duel {
    Duel::against(HeroId::HOODWINK, HeroId::AXE, [away, 0])
}

fn most_drawn(duel: &mut Duel, file: &str, ticks: usize) -> u32 {
    let mut most = 0;
    for _ in 0..ticks {
        duel.ticks(1);
        most = most.max(duel.screen.drawn(file));
    }
    most
}

#[test]
#[ignore = "red: GD-G09-011: no view tells of the Sharpshooter bolt in flight"]
fn hoodwink_sharpshooter_bolt_is_seen_to_fly() {
    let mut duel = against_axe(700);
    duel.cast("hoodwink_sharpshooter", Aim::UnderFoe);
    duel.ticks(60);
    duel.cast("hoodwink_sharpshooter_release", Aim::Nobody);
    let bolt = most_drawn(&mut duel, "/hoodwink_sharpshooter_projectile.vpcf", 20);
    duel.ticks(20);
    duel.expect_heard(&[
        ("Hero_Hoodwink.Sharpshooter.Channel", 1),
        ("Hero_Hoodwink.Sharpshooter.Cast", 1),
        ("Hero_Hoodwink.Sharpshooter.Projectile", 1),
    ]);
    expect(
        bolt > 0,
        Expected::contract("the Sharpshooter bolt is drawn in flight", true),
    );
}

#[test]
#[ignore = "red: GD-G09-013: no view tells of the Acorn Shot missile on its initial flight"]
fn hoodwink_acorn_is_seen_to_fly_to_the_first_it_strikes() {
    let mut duel = against_axe(650);
    duel.cast("hoodwink_acorn_shot", Aim::Foe);
    let acorn = most_drawn(&mut duel, "/hoodwink_acorn_shot_initial.vpcf", 30);
    duel.ticks(2);
    duel.expect_heard(&[("Hero_Hoodwink.AcornShot.Cast", 1)]);
    let struck = duel.screen.heard("Hero_Hoodwink.AcornShot.Target");
    expect(
        struck > 0,
        Expected::contract("the acorn is heard to strike", true),
    );
    expect(
        acorn > 0,
        Expected::contract("the acorn is drawn on its way to its first target", true),
    );
}

#[test]
#[ignore = "red: GD-G09-032: Hunter's Boomerang is not drawn on its return flight"]
fn hoodwink_boomerang_is_seen_to_fly_out_and_back() {
    let mut duel = against_axe(450);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("hoodwink_hunters_boomerang", Aim::Ground([500, 0]));
    let mut ticks = 0;
    for _ in 0..60 {
        duel.ticks(1);
        let effects = duel.screen.presenter.effect_snapshots();
        let mut draws = effects.iter().flat_map(|effect| &effect.draws);
        let blade = draws.any(|draw| draw.count > 0 && draw.system.contains("boomerang_core"));
        let struck = duel.screen.heard("Hero_Hoodwink.Boomerang.Target") > 0;
        ticks += usize::from(blade && struck);
    }
    duel.expect_heard(&[("Hero_Hoodwink.Boomerang.Cast", 1)]);
    expect(
        (ticks, ticks > 12),
        Expected::contract(
            "the boomerang blade is drawn on its return for over 12 ticks",
            (ticks, true),
        ),
    );
}
