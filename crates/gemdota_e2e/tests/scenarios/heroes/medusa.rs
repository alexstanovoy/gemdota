//! What Medusa shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_testkit::{Expected, expect};

fn unheard(duel: &Duel, wanted: &[(&'static str, usize)]) -> Vec<String> {
    wanted
        .iter()
        .filter(|(event, least)| duel.screen.heard(event) < *least)
        .map(|(event, least)| format!("{event}: {} of {least}", duel.screen.heard(event)))
        .collect()
}

#[test]
#[ignore = "red: GD-G13-002: Mystic Snake missile is not drawn in flight"]
fn medusa_mystic_snake_is_seen_to_fly_between_the_cast_and_the_hit_that_are_heard() {
    let mut duel = Duel::against(HeroId::MEDUSA, HeroId::AXE, [500, 0]);
    duel.cast("medusa_mystic_snake", Aim::Foe);
    let mut snake_whole = 0;
    for _ in 0..60 {
        duel.ticks(1);
        snake_whole = snake_whole.max(
            duel.screen
                .drawn_whole("/medusa_mystic_snake_projectile.vpcf"),
        );
    }
    duel.expect_heard(&[
        ("Hero_Medusa.MysticSnake.Cast", 1),
        ("Hero_Medusa.MysticSnake.Target", 1),
    ]);
    expect(
        snake_whole > 0,
        Expected::contract("Mystic Snake projectile renders whole in flight", true),
    );
}

#[test]
#[ignore = "red: GD-G13-020d: Mystic Snake return and Gorgon's Grasp impact sounds are missing"]
fn medusa_is_heard_to_take_her_snake_back_and_to_grasp_the_ground() {
    let mut duel = Duel::against(HeroId::MEDUSA, HeroId::AXE, [400, 0]);
    let foe = duel.foe.expect("a foe");
    for control in [ControlKind::Root, ControlKind::Disarm] {
        duel.cheat(Cheat::Control {
            target: Target::Unit(foe),
            control,
            ticks: ModifierTicks::new(600).expect("valid ticks"),
        });
    }
    duel.ticks(5);
    duel.screen.forget();

    let hp_before_snake = duel.read(foe, |unit| unit.hp);
    duel.cast("medusa_mystic_snake", Aim::Foe);
    duel.ticks(90);
    let snake_damage = hp_before_snake - duel.read(foe, |unit| unit.hp);
    let mut missing = unheard(
        &duel,
        &[
            ("Hero_Medusa.MysticSnake.Cast", 1),
            ("Hero_Medusa.MysticSnake.Target", 1),
            ("Hero_Medusa.MysticSnake.Return", 1),
        ],
    );

    duel.screen.forget();
    let hp_before_grasp = duel.read(foe, |unit| unit.hp);
    duel.cast("medusa_gorgon_grasp", Aim::UnderFoe);
    duel.ticks(90);
    let grasp_damage = hp_before_grasp - duel.read(foe, |unit| unit.hp);
    missing.extend(unheard(
        &duel,
        &[
            ("Hero_Medusa.GorgonsGrasp.Cast", 1),
            ("Hero_Medusa.GorgonsGrasp.Impact", 3),
        ],
    ));

    expect(
        snake_damage > 50,
        Expected::contract("Mystic Snake damages the enemy hero", true),
    );
    expect(
        grasp_damage > 50,
        Expected::contract("Gorgon's Grasp damages the enemy hero", true),
    );
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("Medusa's spells are heard aloud", true),
    );
    expect(
        missing,
        Expected::contract(
            "Mystic Snake return and Gorgon's Grasp impact sounds are all heard",
            Vec::<String>::new(),
        ),
    );
}
