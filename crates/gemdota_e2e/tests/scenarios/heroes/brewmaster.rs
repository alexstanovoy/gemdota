//! What Brewmaster shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

fn brewlings(duel: &Duel) -> Vec<(&'static str, Vec2)> {
    duel.units(|unit| {
        let key = unit.template.and_then(|template| template.key())?;
        key.starts_with("npc_dota_brewmaster_")
            .then_some((key, unit.pos))
    })
}

#[test]
#[ignore = "red: GD-G03-007: Liquid Courage is neither drawn nor heard on Brewmaster"]
fn liquid_courage_is_drawn_and_heard_on_who_drinks_it() {
    let mut duel = Duel::against(HeroId::BREWMASTER, HeroId::AXE, [350, -60]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(60);
    duel.screen.order(Action::Hold);
    duel.screen.forget();

    duel.cast("brewmaster_liquid_courage", Aim::Own);
    let mut drawn = false;
    let mut drank = false;
    let own = duel.own();
    for _ in 0..45 {
        duel.ticks(1);
        drawn |= duel.screen.drawn("brewmaster_liquid_courage.vpcf") > 0;
        drank |= duel.read(own, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_brewmaster_liquid_courage_passive")
            })
        });
    }

    expect(
        drank,
        Expected::contract(
            "Brewmaster gains modifier_brewmaster_liquid_courage_passive",
            true,
        ),
    );
    let heard = [
        "Hero_Brewmaster.LiquidCourage",
        "Hero_Brewmaster.LiquidCourage.Cast",
        "Hero_Brewmaster.LiquidCourage.Self",
    ]
    .into_iter()
    .any(|event| duel.screen.heard(event) > 0);
    expect(
        (drawn, heard, duel.screen.peak() > 0.05),
        Expected::contract(
            "Liquid Courage draws on Brewmaster and sounds aloud",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-008: brewling death bursts play prematurely while they still fight instead of after Primal Split ends"]
fn no_brewling_bursts_while_it_still_fights() {
    let mut duel = Duel::against(HeroId::BREWMASTER, HeroId::AXE, [350, -60]);
    duel.cast("brewmaster_primal_split", Aim::Nobody);
    duel.ticks(60);

    expect(
        brewlings(&duel).len(),
        Expected::contract("all three brewlings are fighting", 3),
    );
    duel.expect_heard(&[("Hero_Brewmaster.PrimalSplit.Cast", 1)]);

    let mut early_bursts = 0;
    let mut last_pos = [None::<Vec2>; 3];
    let prefixes = [
        "npc_dota_brewmaster_earth",
        "npc_dota_brewmaster_fire",
        "npc_dota_brewmaster_storm",
    ];
    let burst_fx = [
        "brewmaster_earth_death.vpcf",
        "brewmaster_fire_death.vpcf",
        "brewmaster_storm_death.vpcf",
    ];

    let mut split_end_tick = None;
    for _ in 0..800 {
        duel.ticks(1);
        let live = brewlings(&duel);
        if live.is_empty() {
            split_end_tick = Some(duel.screen.tick());
            break;
        }
        for (key, pos) in &live {
            for (index, prefix) in prefixes.iter().enumerate() {
                if key.starts_with(prefix) {
                    last_pos[index] = Some(*pos);
                }
            }
        }
        for fx in &burst_fx {
            if duel.screen.drawn(fx) > 0 {
                early_bursts += 1;
            }
        }
    }

    let split_end_tick = split_end_tick.expect("Primal Split finishes");

    let mut bursts: [BTreeMap<i64, (u32, [f32; 3])>; 3] =
        [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()];
    for _ in 0..45 {
        duel.ticks(1);
        let tick = duel.screen.tick();
        for (index, fx) in burst_fx.iter().enumerate() {
            for effect in duel.screen.effects(fx) {
                if effect_drawn(&effect) > 0 {
                    bursts[index]
                        .entry(effect.started_micros)
                        .or_insert((tick, effect.points[0]));
                }
            }
        }
    }

    let end_bursts: [bool; 3] = std::array::from_fn(|index| {
        if bursts[index].len() != 1 {
            return false;
        }
        let Some(pos) = last_pos[index] else {
            return false;
        };
        let &(tick, spot) = bursts[index].values().next().expect("single burst");
        // Each brewling bursts ~0.6 s (18 ticks) after the split ends, at its own place.
        tick.saturating_sub(split_end_tick).abs_diff(18) <= 6 && distance(spot, pos) < 150.0
    });

    expect(
        (early_bursts, end_bursts),
        Expected::contract(
            "no brewling bursts while fighting, and each of the three bursts once ~0.6 s after the split ends at its own place",
            (0, [true; 3]),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-009: Drunken Brawler stance is not told to the client or drawn around Brewmaster"]
fn the_stance_of_a_brawler_is_drawn_about_him() {
    let mut duel = Duel::against(HeroId::BREWMASTER, HeroId::AXE, [350, -60]);
    duel.cast("brewmaster_drunken_brawler", Aim::Nobody);

    let mut stance_drawn = false;
    for _ in 0..45 {
        duel.ticks(1);
        stance_drawn |= duel.screen.drawn("brewmaster_drunken_stance_") > 0;
    }

    duel.expect_heard(&[("Hero_Brewmaster.Brawler.Cast", 1)]);
    expect(
        stance_drawn,
        Expected::contract("a Drunken Brawler stance effect is drawn around him", true),
    );
}

#[test]
#[ignore = "red: GD-G03-010: Cinder Brew landing puddle, Barrel.Explode, and CinderBrew.Ignite are missing"]
fn a_barrel_of_brew_bursts_into_a_puddle_and_is_heard() {
    let mut duel = Duel::against(HeroId::BREWMASTER, HeroId::AXE, [220, 0]);
    duel.cast("brewmaster_cinder_brew", Aim::UnderFoe);

    let mut barrel = false;
    let mut debuff = false;
    let mut puddle = false;
    for tick in 0..75 {
        if tick == 45 {
            duel.cast("brewmaster_thunder_clap", Aim::Nobody);
        }
        duel.ticks(1);
        barrel |= duel.screen.drawn("brewmaster_barrel_of_ale.vpcf") > 0;
        debuff |= duel.screen.drawn("brewmaster_cinder_brew_debuff.vpcf") > 0;
        puddle |= duel.screen.drawn("brewmaster_cinder_brew_aoe.vpcf") > 0;
    }

    expect(
        (
            barrel,
            debuff,
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Brewmaster.Barrel.Cast") > 0,
        ),
        Expected::contract(
            "the barrel flies, wets Axe, and the throw is heard aloud",
            (true, true, true, true),
        ),
    );
    let exploded = duel.screen.heard("Hero_Brewmaster.Barrel.Explode") > 0;
    let ignited = duel.screen.heard("Hero_BrewMaster.CinderBrew.Ignite") > 0;
    expect(
        (puddle, exploded, ignited),
        Expected::contract(
            "Cinder Brew draws its puddle, sounds Barrel.Explode, and sounds CinderBrew.Ignite when lit",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-011: Thunder Clap victims play no ThunderClap.Target sound"]
fn a_thunder_clap_is_seen_and_heard_on_whom_it_strikes() {
    let mut duel = Duel::against(HeroId::BREWMASTER, HeroId::AXE, [200, 0]);
    let foe = duel.foe.expect("a foe");
    let second = duel.summon(HeroId::CRYSTAL_MAIDEN, true, [-200, 0]);
    let ticks = ModifierTicks::new(3_000).expect("valid ticks");
    for target in [Target::None, Target::Unit(foe), Target::Unit(second)] {
        duel.cheat(Cheat::Control {
            target,
            control: ControlKind::Disarm,
            ticks,
        });
    }
    duel.ticks(10);
    duel.screen.forget();

    duel.cast("brewmaster_thunder_clap", Aim::Nobody);
    let mut clap = false;
    let mut debuff = false;
    for _ in 0..45 {
        duel.ticks(1);
        clap |= duel.screen.drawn("brewmaster_thunder_clap.vpcf") > 0;
        debuff |= duel.screen.drawn("brewmaster_thunder_clap_debuff.vpcf") > 0;
    }

    expect(
        (clap, debuff),
        Expected::contract("Thunder Clap burst and debuff draw", (true, true)),
    );
    duel.expect_heard(&[
        ("Hero_Brewmaster.ThunderClap", 1),
        ("Hero_Brewmaster.ThunderClap.Target", 2),
    ]);
}
