//! What Void Spirit shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, EffectId, EntityId, HeroId};
use gemdota_testkit::{Expected, expect};

fn void_before_axe() -> (Duel, EntityId) {
    let mut duel = Duel::against(HeroId::VOID_SPIRIT, HeroId::AXE, [300, 0]);
    for scepter in [false, true] {
        duel.cheat(Cheat::ToggleUpgrade { scepter });
        duel.ticks(2);
    }
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(20);
    duel.screen.forget();
    let axe = duel.foe.expect("Axe is present");
    (duel, axe)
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

fn has_effect(duel: &Duel, unit: EntityId, effect: EffectId) -> bool {
    duel.read(unit, |seen| {
        seen.effects.iter().any(|held| held.id == effect)
    })
}

#[test]
fn astral_step_and_dissimilate_are_seen_and_heard() {
    let (mut duel, axe) = void_before_axe();
    let debuff =
        EffectId::from_key("modifier_void_spirit_astral_step_debuff").expect("astral step debuff");
    let (mut step, mut step_debuff, mut step_dmg, mut dissim, mut dissim_dmg) = (0, 0, 0, 0, 0);
    let mut sample = |duel: &Duel| {
        step = step.max(exact_drawn(duel, "void_spirit_astral_step"));
        step_debuff = step_debuff.max(exact_drawn(duel, "void_spirit_astral_step_debuff"));
        step_dmg = step_dmg.max(exact_drawn(duel, "void_spirit_astral_step_dmg"));
        dissim = dissim.max(exact_drawn(duel, "void_spirit_dissimilate"));
        dissim_dmg = dissim_dmg.max(exact_drawn(duel, "void_spirit_dissimilate_dmg"));
    };
    duel.cast("void_spirit_astral_step", Aim::Ground([700, 0]));
    for _ in 0..20 {
        duel.ticks(1);
        sample(&duel);
    }
    expect(
        has_effect(&duel, axe, debuff),
        Expected::contract("Astral Step leaves its debuff on Axe", true),
    );
    for _ in 0..40 {
        duel.ticks(1);
        sample(&duel);
    }
    duel.cast("void_spirit_dissimilate", Aim::Nobody);
    for _ in 0..60 {
        duel.ticks(1);
        sample(&duel);
    }
    duel.expect_heard(&[
        ("Hero_VoidSpirit.AstralStep.Start", 1),
        ("Hero_VoidSpirit.AstralStep.End", 1),
        ("Hero_VoidSpirit.Dissimilate.Cast", 1),
        ("Hero_VoidSpirit.Dissimilate.Portals", 1),
    ]);
    expect(
        (
            step > 0,
            step_debuff > 0,
            step_dmg > 0,
            dissim > 0,
            dissim_dmg > 0,
        ),
        Expected::contract(
            "Astral Step and Dissimilate draw all of their effects",
            (true, true, true, true, true),
        ),
    );
}

#[test]
fn resonant_pulse_with_a_scepter_shows_the_enemy_silenced() {
    let (mut duel, axe) = void_before_axe();
    duel.cast("void_spirit_resonant_pulse", Aim::Nobody);
    let (mut silenced, mut sign_drawn) = (false, 0u32);
    for _ in 0..20 {
        duel.ticks(1);
        silenced |= has_effect(&duel, axe, EffectId::SILENCED);
        sign_drawn = sign_drawn.max(exact_drawn(&duel, "generic_silenced"));
    }
    duel.expect_heard(&[("Hero_VoidSpirit.Pulse.Cast", 1)]);
    expect(
        silenced,
        Expected::contract("Resonant Pulse with a Scepter silences the enemy", true),
    );
    expect(
        sign_drawn > 0,
        Expected::contract(
            "a silenced enemy shows the silence sign over its head",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-008: Resonant Pulse draws no returning absorb mote from struck enemies"]
fn resonant_pulse_brings_a_mote_back_from_the_enemy_it_strikes() {
    let (mut duel, axe) = void_before_axe();
    let before_hp = duel.read(axe, |unit| unit.hp);
    duel.cast("void_spirit_resonant_pulse", Aim::Nobody);
    let (mut pulse, mut absorb, mut struck) = (0u32, 0u32, false);
    for _ in 0..24 {
        duel.ticks(1);
        pulse = pulse.max(exact_drawn(&duel, "void_spirit_pulse"));
        absorb = absorb.max(exact_drawn(&duel, "void_spirit_pulse_absorb"));
        struck |= duel.read(axe, |unit| unit.hp) < before_hp;
    }
    duel.expect_heard(&[("Hero_VoidSpirit.Pulse.Cast", 1)]);
    expect(
        (pulse > 0, struck),
        Expected::contract(
            "Resonant Pulse radiates and strikes the enemy",
            (true, true),
        ),
    );
    expect(
        absorb > 0,
        Expected::contract(
            "Resonant Pulse draws the returning absorb mote that feeds his shield",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-048: Resonant Pulse draws no impact effect on the enemy it strikes"]
fn resonant_pulse_shows_its_impact_on_the_enemy_it_strikes() {
    let (mut duel, axe) = void_before_axe();
    let before_hp = duel.read(axe, |unit| unit.hp);
    duel.cast("void_spirit_resonant_pulse", Aim::Nobody);
    let (mut pulse, mut impact, mut struck) = (0u32, 0u32, false);
    for _ in 0..40 {
        duel.ticks(1);
        pulse = pulse.max(exact_drawn(&duel, "void_spirit_pulse"));
        impact = impact.max(duel.screen.drawn("void_spirit_pulse_impact.vpcf"));
        struck |= duel.read(axe, |unit| unit.hp) < before_hp;
    }
    duel.expect_heard(&[("Hero_VoidSpirit.Pulse.Cast", 1)]);
    expect(
        (pulse > 0, struck),
        Expected::contract(
            "Resonant Pulse radiates and strikes the enemy",
            (true, true),
        ),
    );
    expect(
        impact > 0,
        Expected::contract(
            "Resonant Pulse draws its impact effect on the struck enemy",
            true,
        ),
    );
}
