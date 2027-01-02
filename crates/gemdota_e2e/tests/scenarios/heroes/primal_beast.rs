//! What Primal Beast shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{Cheat, CheatHitDamage, DamageKind, HeroId, Target, UnitView};
use gemdota_engine::api::{Action, Input};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn apart(point: [f32; 3], unit: &UnitView) -> f32 {
    let dx = point[0] - unit.pos.x.to_f32();
    let dy = point[1] - unit.pos.y.to_f32();
    (dx * dx + dy * dy).sqrt()
}

#[test]
#[ignore = "red: GD-G16-021: Rock Throw flight lacks control point 2 speed so the boulder is not drawn in flight"]
fn rock_throw_shows_the_boulder_in_flight() {
    let mut duel = Duel::against(HeroId::PRIMAL_BEAST, HeroId::AXE, [900, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(10);
    duel.screen.forget();

    duel.cast("primal_beast_rock_throw", Aim::UnderFoe);
    let mut arc_drawn = 0;
    let mut cp2_speed = 0.0_f32;
    for _ in 0..40 {
        duel.ticks(1);
        arc_drawn = arc_drawn.max(duel.screen.drawn("/primal_beast_rock_throw_arc.vpcf"));
        for fx in duel.screen.effects("/primal_beast_rock_throw_arc.vpcf") {
            cp2_speed = cp2_speed.max(fx.points[2][0]);
        }
    }
    duel.expect_heard(&[
        ("Hero_PrimalBeast.RockThrow.Cast", 1),
        ("Hero_PrimalBeast.RockThrow.Projectile", 1),
    ]);
    expect(
        (arc_drawn > 0, cp2_speed, cp2_speed > 0.0),
        Expected::contract(
            "Rock Throw flight draws the boulder with nonzero speed on control point 2",
            (true, cp2_speed, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-020: Rock Throw impact lacks control point 3 at the strike location"]
fn rock_throw_shows_the_boulder_strike() {
    let mut duel = Duel::against(HeroId::PRIMAL_BEAST, HeroId::AXE, [900, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(10);
    duel.screen.forget();

    let foe = duel.foe.expect("a foe");
    let enemy = duel.read(foe, |unit| unit.clone());
    duel.cast("primal_beast_rock_throw", Aim::UnderFoe);
    let mut stunned = false;
    let mut impact_drawn = 0;
    let mut cp3_at_strike = false;
    for _ in 0..85 {
        duel.ticks(1);
        stunned |= duel.read(foe, |unit| {
            unit.effects
                .iter()
                .any(|fx| fx.id.key() == Some("modifier_stunned"))
        });
        impact_drawn = impact_drawn.max(duel.screen.drawn("/primal_beast_rock_throw_impact.vpcf"));
        cp3_at_strike |= duel
            .screen
            .effects("/primal_beast_rock_throw_impact.vpcf")
            .iter()
            .any(|fx| drawn(fx) > 0 && apart(fx.points[3], &enemy) < 120.0);
    }

    expect(
        (
            stunned,
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_PrimalBeast.RockThrow.Projectile") > 0,
        ),
        Expected::contract(
            "Rock Throw flies aloud and stuns Axe on landing",
            (true, true, true),
        ),
    );
    expect(
        (impact_drawn > 0, cp3_at_strike),
        Expected::contract(
            "Rock Throw impact is drawn with control point 3 at the strike position",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-022: Uproar counter model effects and max stacks growl are missing"]
fn uproar_shows_and_sounds_how_far_it_is() {
    let mut duel = Duel::against(HeroId::PRIMAL_BEAST, HeroId::AXE, [900, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");

    let mut provoked = false;
    let mut model_drawn = 0;
    let mut icon_drawn = 0;
    let mut smoke_drawn = 0;
    for _ in 0..8 {
        let now = at(duel.screen.now);
        let stamp = duel
            .screen
            .presenter
            .match_snapshot(now)
            .frame
            .expect("a match is on")
            .presented();
        duel.screen
            .presenter
            .input(now, Input::Select(stamp, foe))
            .expect("select foe");
        let cheat = Cheat::Hit {
            target: Target::Unit(own),
            amount: CheatHitDamage::new(120).expect("valid hit"),
            kind: DamageKind::Pure,
            attributed: true,
        };
        duel.screen.order(Action::UnitCheat {
            cheat,
            skip_own_hero: true,
        });
        let now = at(duel.screen.now);
        let stamp = duel
            .screen
            .presenter
            .match_snapshot(now)
            .frame
            .expect("a match is on")
            .presented();
        duel.screen
            .presenter
            .input(now, Input::Select(stamp, own))
            .expect("select own");

        for _ in 0..4 {
            duel.ticks(1);
            provoked |= duel.read(own, |unit| {
                unit.effects
                    .iter()
                    .any(|fx| fx.id.key() == Some("modifier_primal_beast_uproar"))
            });
            model_drawn =
                model_drawn.max(duel.screen.drawn("/primal_beast_uproar_counter_model.vpcf"));
            icon_drawn = icon_drawn.max(
                duel.screen
                    .drawn("/primal_beast_uproar_counter_icon_start.vpcf"),
            );
            smoke_drawn =
                smoke_drawn.max(duel.screen.drawn("/primal_beast_uproar_counter_smoke.vpcf"));
        }
    }

    expect(
        provoked,
        Expected::contract("Primal Beast accumulates Uproar stacks when damaged", true),
    );
    expect(
        (
            model_drawn > 0,
            icon_drawn > 0,
            smoke_drawn > 0,
            duel.screen.heard("Hero_PrimalBeast.Uproar.MaxStacks"),
        ),
        Expected::contract(
            "Uproar draws its overhead counter model, icon start, and smoke, and growls at max stacks",
            (true, true, true, 1),
        ),
    );
}

#[test]
fn pulverize_is_seen_and_heard_at_every_blow() {
    let mut duel = Duel::against(HeroId::PRIMAL_BEAST, HeroId::AXE, [250, 0]);
    duel.cast("primal_beast_pulverize", Aim::Foe);
    let mut hits: BTreeMap<(i64, usize), u32> = BTreeMap::new();
    for _ in 0..80 {
        duel.ticks(1);
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects("/primal_beast_pulverize_hit.vpcf") {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let entry = hits.entry((effect.started_micros, *turn)).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
    }
    let blows = hits.values().filter(|&&count| count > 0).count();
    let heard = duel.screen.heard("Hero_PrimalBeast.Pulverize.Cast")
        + duel.screen.heard("Hero_PrimalBeast.Pulverize.Stun")
        + duel.screen.heard("Hero_PrimalBeast.Pulverize.Impact");
    expect(
        (blows >= 2, duel.screen.peak() > 0.05, heard >= 2),
        Expected::contract(
            "Pulverize draws at least two blows and is heard aloud",
            (true, true, true),
        ),
    );
}
