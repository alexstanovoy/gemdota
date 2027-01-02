//! What Outworld Destroyer shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatMana, CheatVitals, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G15-009: Arcane Orb landing sound Hero_ObsidianDestroyer.ArcaneOrb.Impact is missing"]
fn an_arcane_orb_is_heard_as_it_strikes() {
    let mut duel = Duel::against(HeroId::OBSIDIAN_DESTROYER, HeroId::AXE, [400, 0]);
    duel.cast("obsidian_destroyer_arcane_orb", Aim::Foe);
    let mut orb_whole = 0;
    for _ in 0..35 {
        duel.ticks(1);
        orb_whole = orb_whole.max(
            duel.screen
                .drawn_whole("/obsidian_destroyer_arcane_orb.vpcf"),
        );
    }
    expect(
        orb_whole > 0,
        Expected::contract("Arcane Orb projectile renders whole in flight", true),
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
    duel.cheat(Cheat::Refresh);
    duel.ticks(6);
    let mana = CheatMana::new(300).expect("valid mana");
    duel.cheat(Cheat::SetVitals {
        target: Target::None,
        vitals: CheatVitals::Mana(mana),
    });
    // Deterministic Hero Demo seed + fixed cast tick so Essence Flux procs on the single cast.
    let setup_tick = duel.screen.tick();
    expect(
        (setup_tick, setup_tick < 127),
        Expected::contract(
            "setup finishes before the fixed Essence Flux cast tick",
            (setup_tick, true),
        ),
    );
    for _ in 0..(127 - setup_tick + 5) {
        if duel.screen.tick() >= 127 {
            break;
        }
        duel.ticks(1);
    }
    expect(
        duel.screen.tick(),
        Expected::contract(
            "Outworld Destroyer reaches the exact fixed Essence Flux cast tick",
            127,
        ),
    );
    duel.screen.forget();
    duel.cast("obsidian_destroyer_objurgation", Aim::Nobody);
    let mut before = duel.read(own, |unit| unit.mana);
    let mut restored = false;
    let mut swirl_whole = 0;
    for _ in 0..24 {
        duel.ticks(1);
        let now = duel.read(own, |unit| unit.mana);
        restored |= now - before >= 25;
        before = now;
        swirl_whole = swirl_whole.max(
            duel.screen
                .drawn_whole("/obsidian_destroyer_essence_effect.vpcf"),
        );
    }
    expect(
        restored,
        Expected::contract(
            "Essence Flux restores mana to Outworld Destroyer on the fixed-seed cast",
            true,
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_ObsidianDestroyer.Shield.Cast"),
        ),
        Expected::contract("Objurgation cast is heard once aloud", (true, 1)),
    );
    expect(
        swirl_whole > 0,
        Expected::contract(
            "Essence Flux swirl renders whole around Outworld Destroyer",
            true,
        ),
    );
}
