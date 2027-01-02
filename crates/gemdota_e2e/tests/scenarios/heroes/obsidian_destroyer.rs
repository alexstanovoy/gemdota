//! What Outworld Destroyer shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatMana, CheatVitals, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G15-009: Arcane Orb landing sound Hero_ObsidianDestroyer.ArcaneOrb.Impact is missing"]
fn an_arcane_orb_is_heard_as_it_strikes() {
    let mut duel = Duel::against(HeroId::OBSIDIAN_DESTROYER, HeroId::AXE, [400, 0]);
    duel.cast("obsidian_destroyer_arcane_orb", Aim::Foe);
    let mut orb_drawn = 0;
    for _ in 0..35 {
        duel.ticks(1);
        orb_drawn = orb_drawn.max(duel.screen.drawn("/obsidian_destroyer_arcane_orb.vpcf"));
    }
    expect(
        orb_drawn > 0,
        Expected::contract("Arcane Orb projectile is drawn in flight", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_ObsidianDestroyer.ArcaneOrb") > 0,
        ),
        Expected::contract("Arcane Orb launch is heard aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_ObsidianDestroyer.ArcaneOrb.Impact") > 0,
        Expected::contract("Arcane Orb impact sound is heard on landing", true),
    );
}

#[test]
fn mana_that_comes_back_to_outworld_destroyer_swirls_around_him() {
    let mut duel = Duel::against(HeroId::OBSIDIAN_DESTROYER, HeroId::AXE, [400, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    for control in [ControlKind::Root, ControlKind::Disarm] {
        duel.cheat(Cheat::Control {
            target: Target::Unit(foe),
            control,
            ticks: ModifierTicks::new(900).expect("valid ticks"),
        });
    }
    duel.cheat(Cheat::Wtf { on: false });
    duel.ticks(5);

    let mut restored = false;
    let mut swirl_drawn = 0;
    for _ in 0..25 {
        duel.cheat(Cheat::Refresh);
        duel.ticks(6);
        let mana = CheatMana::new(300).expect("valid mana");
        duel.cheat(Cheat::SetVitals {
            target: Target::None,
            vitals: CheatVitals::Mana(mana),
        });
        duel.ticks(4);
        duel.screen.forget();
        duel.cast("obsidian_destroyer_objurgation", Aim::Nobody);
        let mut before = duel.read(own, |unit| unit.mana);
        let mut has_come = false;
        for _ in 0..16 {
            duel.ticks(1);
            let now = duel.read(own, |unit| unit.mana);
            has_come |= now - before >= 25;
            before = now;
            swirl_drawn =
                swirl_drawn.max(duel.screen.drawn("/obsidian_destroyer_essence_effect.vpcf"));
        }
        if has_come {
            for _ in 0..8 {
                duel.ticks(1);
                swirl_drawn =
                    swirl_drawn.max(duel.screen.drawn("/obsidian_destroyer_essence_effect.vpcf"));
            }
            restored = true;
            break;
        }
    }
    expect(
        restored,
        Expected::contract("Essence Flux restores mana to Outworld Destroyer", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_ObsidianDestroyer.Shield.Cast") > 0,
        ),
        Expected::contract("Objurgation cast is heard aloud", (true, true)),
    );
    expect(
        swirl_drawn > 0,
        Expected::contract(
            "Essence Flux swirl is drawn around Outworld Destroyer",
            true,
        ),
    );
}
