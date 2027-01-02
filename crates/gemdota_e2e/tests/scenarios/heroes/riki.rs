//! What Riki shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, HeroId, Target};
use gemdota_testkit::{Expected, expect};

fn mend_foe(duel: &mut Duel) {
    let foe = duel.foe.expect("a foe");
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    if let Some(hp) = CheatHp::new(max_hp) {
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(hp),
        });
        duel.ticks(4);
    }
}

fn changed(before: &[u8], after: &[u8]) -> usize {
    let [before, after] = [before, after].map(|picture| picture.as_chunks::<4>().0);
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| (0..3).any(|channel| a[channel].abs_diff(b[channel]) > 48))
        .count()
}

#[test]
fn riki_spells_draw_their_effects_and_start_their_cast_sounds() {
    let mut duel = Duel::against(HeroId::RIKI, HeroId::AXE, [300, 0]);
    let spells = [
        (
            "riki_smoke_screen",
            Aim::Ground([250, 0]),
            "riki_smokebomb",
            "Hero_Riki.Smoke_Screen",
        ),
        (
            "riki_blink_strike",
            Aim::Foe,
            "riki_blink_strike",
            "Hero_Riki.Blink_Strike",
        ),
        (
            "riki_tricks_of_the_trade",
            Aim::Ground([200, 0]),
            "riki_tricks.vpcf",
            "Hero_Riki.TricksOfTheTrade",
        ),
    ];
    for (spell, aim, effect, sound) in spells {
        mend_foe(&mut duel);
        duel.screen.forget();
        let before = duel.screen.picture();
        duel.cast(spell, aim);
        let mut drawn = false;
        for _ in 0..60 {
            duel.ticks(1);
            if duel.screen.drawn(effect) > 0 {
                drawn = true;
                break;
            }
        }
        duel.ticks(8);
        let diff = changed(&before, &duel.screen.picture());
        let heard = duel.screen.heard(sound);
        let aloud = duel.screen.peak() > 0.05;
        expect(
            (spell, drawn, diff > 200, heard > 0, aloud),
            Expected::contract(
                "each spell draws its effect, changes the frame, and sounds aloud",
                (spell, true, true, true, true),
            ),
        );
        duel.ticks(120);
        duel.screen.forget();
    }
}
