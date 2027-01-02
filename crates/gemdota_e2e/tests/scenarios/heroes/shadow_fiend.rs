//! What Shadow Fiend shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CreepSide, Fixed, HeroId, Target, Team, UnitKind, Vec2};
use gemdota_testkit::{Expected, expect};

fn against_pudge() -> Duel {
    Duel::against(HeroId::SHADOW_FIEND, HeroId::PUDGE, [700, 0])
}

fn exact_drawn(duel: &Duel, system: &str) -> u32 {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|effect| effect.root.ends_with(&suffix))
        .flat_map(|effect| effect.draws)
        .map(|draw| draw.count)
        .sum()
}

fn gather_souls(duel: &mut Duel, count: usize) {
    let own = duel.read(duel.own(), |unit| unit.pos);
    let spot = own + Vec2::from_ints(250, -150);
    for _ in 0..count.div_ceil(4) {
        duel.cheat(Cheat::CreateCreeps {
            enemy: true,
            at: spot,
        });
        duel.ticks(6);
        let creeps = duel.units(|unit| {
            let is_dire_creep = unit.team == Team::Dire
                && unit.hero.is_none()
                && unit.max_mana == 0
                && unit.move_speed > Fixed::ZERO;
            is_dire_creep.then_some(unit.id)
        });
        for creep in creeps {
            duel.cheat(Cheat::Destroy {
                target: Target::Unit(creep),
            });
            duel.ticks(2);
        }
    }
    duel.ticks(30);
}

#[test]
fn a_soul_is_seen_to_fly_to_shadow_fiend() {
    let mut duel = against_pudge();
    let own = duel.read(duel.own(), |unit| unit.pos);
    duel.cheat(Cheat::CreateCreeps {
        enemy: true,
        at: own + Vec2::from_ints(250, -150),
    });
    duel.ticks(12);
    let creep = duel
        .units(|unit| {
            (unit.kind == UnitKind::CreepMelee && unit.team == Team::Dire).then_some(unit.id)
        })
        .into_iter()
        .next()
        .expect("a Dire melee creep");
    duel.screen.forget();
    duel.cheat(Cheat::Destroy {
        target: Target::Unit(creep),
    });
    let (mut worn, mut flying) = (0, 0);
    for _ in 0..30 {
        duel.ticks(1);
        worn = worn.max(exact_drawn(&duel, "nevermore_souls"));
        flying = flying.max(exact_drawn(&duel, "nevermore_necro_souls"));
    }
    expect(
        (
            duel.screen.heard("General.Coins") > 0,
            duel.screen.peak() > 0.05,
            worn > 0,
            flying > 0,
        ),
        Expected::contract(
            "killing a creep plays gold aloud and draws both worn and flying souls",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G19-012: the lines of souls of Requiem of Souls are not drawn"]
fn the_souls_of_a_requiem_are_seen_to_fly_out() {
    let conversion = dotaoss_core::ability_data("nevermore_requiem")
        .expect("requiem script")
        .value("requiem_soul_conversion")
        .at(3)
        .int() as usize;
    let expected_lines = 20 / conversion.max(1);
    let mut duel = against_pudge();
    gather_souls(&mut duel, 20);
    duel.cheat(Cheat::KillCreeps {
        which: CreepSide::All,
    });
    duel.ticks(4);
    duel.screen.forget();
    duel.cast("nevermore_requiem", Aim::Nobody);
    duel.ticks(54);
    let (mut burst, mut max_lines) = (0, 0usize);
    for _ in 0..25 {
        duel.ticks(1);
        burst = burst.max(exact_drawn(&duel, "nevermore_requiemofsouls"));
        let lines = duel
            .screen
            .effects("nevermore_requiemofsouls_line.vpcf")
            .into_iter()
            .filter(|fx| fx.draws.iter().any(|draw| draw.count > 0))
            .count();
        max_lines = max_lines.max(lines);
    }
    duel.expect_heard(&[("Hero_Nevermore.RequiemOfSouls", 1)]);
    expect(
        burst > 0,
        Expected::contract("the Requiem burst is drawn", true),
    );
    expect(
        (max_lines, expected_lines, max_lines >= expected_lines),
        Expected::contract(
            "Requiem draws as many soul lines as the script gives for 20 souls",
            (max_lines, expected_lines, true),
        ),
    );
}
