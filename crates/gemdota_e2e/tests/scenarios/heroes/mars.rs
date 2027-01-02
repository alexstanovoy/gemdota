//! What Mars shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn unheard(duel: &Duel, wanted: &[(&'static str, usize)]) -> Vec<String> {
    wanted
        .iter()
        .filter(|(event, least)| duel.screen.heard(event) < *least)
        .map(|(event, least)| format!("{event}: {} of {least}", duel.screen.heard(event)))
        .collect()
}

#[test]
#[ignore = "red: GD-G13-020b: Arena of Blood loop roar and end sound are missing"]
fn mars_arena_of_blood_roars_while_it_stands_and_is_heard_to_end() {
    let mut duel = Duel::against(HeroId::MARS, HeroId::AXE, [300, 0]);
    duel.cast("mars_arena_of_blood", Aim::Ground([100, 0]));
    let mut stood = false;
    for _ in 0..90 {
        duel.ticks(1);
        stood |= !duel.screen.effects("/mars_arena_of_blood.vpcf").is_empty();
    }
    let mut is_gone = false;
    for _ in 0..600 {
        if duel.screen.effects("/mars_arena_of_blood.vpcf").is_empty() {
            is_gone = true;
            break;
        }
        duel.ticks(1);
    }
    duel.ticks(10);
    expect(
        stood,
        Expected::contract("the arena is seen to stand", true),
    );
    expect(is_gone, Expected::contract("the arena ends", true));
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("the arena is heard aloud", true),
    );
    let wanted = [
        ("Hero_Mars.ArenaOfBlood.Start", 1),
        ("Hero_Mars.ArenaOfBlood", 1),
        ("Hero_Mars.ArenaOfBlood.End", 1),
    ];
    expect(
        unheard(&duel, &wanted),
        Expected::contract(
            "Arena of Blood start, roar, and end are all heard",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-020c: Spear knockback and God's Rebuke crit sounds are missing"]
fn mars_is_heard_to_catch_a_hero_on_his_spear_and_to_strike_one_with_his_shield() {
    let mut duel = Duel::against(HeroId::MARS, HeroId::AXE, [300, 0]);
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

    let hp_before_spear = duel.read(foe, |unit| unit.hp);
    duel.cast("mars_spear", Aim::Ground([900, 0]));
    duel.ticks(60);
    let spear_damage = hp_before_spear - duel.read(foe, |unit| unit.hp);
    let mut missing = unheard(
        &duel,
        &[
            ("Hero_Mars.Spear.Target", 1),
            ("Hero_Mars.Spear.Knockback", 1),
        ],
    );

    let foe_pos = duel.read(foe, |unit| unit.pos);
    let close = foe_pos - Vec2::from_ints(200, 0);
    duel.cheat(Cheat::Teleport { at: close });
    duel.screen.order(Action::Stop);
    duel.cheat(Cheat::SetFacing {
        target: Target::None,
        toward: foe_pos,
    });
    duel.cheat(Cheat::Refresh);
    duel.ticks(15);
    duel.screen.forget();

    let hp_before_rebuke = duel.read(foe, |unit| unit.hp);
    duel.cast("mars_gods_rebuke", Aim::UnderFoe);
    duel.ticks(40);
    let rebuke_damage = hp_before_rebuke - duel.read(foe, |unit| unit.hp);
    missing.extend(unheard(
        &duel,
        &[("Hero_Mars.Shield.Cast", 1), ("Hero_Mars.Shield.Crit", 1)],
    ));

    expect(
        spear_damage > 50,
        Expected::contract("Spear of Mars damages the enemy hero", true),
    );
    expect(
        rebuke_damage > 50,
        Expected::contract("God's Rebuke damages the enemy hero", true),
    );
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("Mars's attacks are heard aloud", true),
    );
    expect(
        missing,
        Expected::contract(
            "Spear knockback and God's Rebuke crit sounds are all heard",
            Vec::<String>::new(),
        ),
    );
}
