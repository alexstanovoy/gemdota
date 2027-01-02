//! What Abaddon shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHitDamage, DamageKind, HeroId, Target, Vec2};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], pos: Vec2) -> f32 {
    let [x, y] = [pos.x, pos.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

#[test]
#[ignore = "red: GD-G01-024: no row binds what an Aphotic Shield with a Shard burns on nearby foes"]
fn a_shield_with_a_shard_burns_those_near_it() {
    let mut duel = Duel::against(HeroId::ABADDON, HeroId::AXE, [300, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(6);
    duel.screen.forget();

    let before = duel.read(foe, |unit| unit.hp);
    duel.cast("abaddon_aphotic_shield", Aim::Own);
    let mut shield_drawn = 0;
    for _ in 0..20 {
        duel.ticks(1);
        shield_drawn = shield_drawn.max(duel.screen.drawn("abaddon_aphotic_shield.vpcf"));
    }

    duel.cheat(Cheat::Hit {
        target: Target::Unit(own),
        amount: CheatHitDamage::new(900).expect("within bounds"),
        kind: DamageKind::Pure,
        attributed: true,
    });

    let mut burn_hits = Vec::new();
    for _ in 0..20 {
        duel.ticks(1);
        for effect in duel.screen.effects("abaddon_burning_shield.vpcf") {
            if effect_drawn(&effect) > 0 {
                burn_hits.push((effect.points[0], effect.points[1]));
            }
        }
    }

    let lost = before - duel.read(foe, |unit| unit.hp);
    expect(
        (lost, lost > 200),
        Expected::contract("the shield bursts for damage on nearby Axe", (lost, true)),
    );
    expect(
        (shield_drawn, shield_drawn > 0),
        Expected::contract("the Aphotic Shield is drawn", (shield_drawn, true)),
    );
    duel.expect_heard(&[("Hero_Abaddon.AphoticShield.Destroy", 1)]);

    let axe_pos = duel.read(foe, |unit| unit.pos);
    let own_pos = duel.read(own, |unit| unit.pos);
    let placed_burn = burn_hits
        .iter()
        .any(|&(cp0, cp1)| distance(cp0, axe_pos) < 100.0 && distance(cp1, own_pos) < 100.0);
    expect(
        (burn_hits.len(), placed_burn),
        Expected::contract(
            "abaddon_burning_shield draws with CP0 on Axe and CP1 on Abaddon",
            (burn_hits.len().max(1), true),
        ),
    );
}
