//! What Bane shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

#[test]
fn each_spell_of_bane_is_seen_on_its_victim_and_heard() {
    let mut duel = Duel::against(HeroId::BANE, HeroId::SVEN, [350, 0]);
    let foe = duel.foe.expect("a foe");
    let ticks = ModifierTicks::new(3_000).expect("valid ticks");
    for target in [Target::None, Target::Unit(foe)] {
        duel.cheat(Cheat::Control {
            target,
            control: ControlKind::Disarm,
            ticks,
        });
    }
    duel.ticks(6);

    let spells = [
        ("bane_enfeeble", "bane_enfeeble.vpcf", "Hero_Bane.Enfeeble"),
        (
            "bane_brain_sap",
            "bane_sap.vpcf",
            "Hero_Bane.BrainSap.Target",
        ),
        (
            "bane_nightmare",
            "bane_nightmare.vpcf",
            "Hero_Bane.Nightmare",
        ),
        (
            "bane_fiends_grip",
            "bane_fiends_grip.vpcf",
            "Hero_Bane.FiendsGrip.Cast",
        ),
    ];
    for (spell, system, sound) in spells {
        duel.screen.forget();
        duel.cast(spell, Aim::Foe);
        let mut drawn = 0;
        for _ in 0..24 {
            duel.ticks(1);
            drawn = drawn.max(duel.screen.drawn(system));
        }
        expect(
            (spell, drawn > 0),
            Expected::contract("the spell's effect draws particles", (spell, true)),
        );
        expect(
            (
                spell,
                duel.screen.peak() > 0.05,
                duel.screen.heard(sound) > 0,
            ),
            Expected::contract("the spell is heard aloud", (spell, true, true)),
        );
        duel.screen.order(Action::Stop);
        duel.ticks(20);
    }
}
