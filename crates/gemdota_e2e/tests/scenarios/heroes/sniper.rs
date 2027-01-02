//! What Sniper shows and sounds like.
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

#[test]
fn sniper_casts_the_spells_with_their_effects_and_sounds() {
    let mut duel = Duel::against(HeroId::SNIPER, HeroId::AXE, [600, 0]);
    let spells = [
        (
            "sniper_shrapnel",
            Aim::UnderFoe,
            "sniper_shrapnel_launch",
            "Hero_Sniper.ShrapnelShoot",
        ),
        (
            "sniper_take_aim",
            Aim::Nobody,
            "sniper_take_aim_overhead",
            "Hero_Sniper.TakeAim.Cast",
        ),
        (
            "sniper_assassinate",
            Aim::Foe,
            "sniper_crosshair",
            "Ability.AssassinateLoad",
        ),
    ];
    for (spell, aim, effect, sound) in spells {
        mend_foe(&mut duel);
        duel.screen.forget();
        duel.cast(spell, aim);
        let (mut seen, mut heard) = (false, false);
        for _ in 0..60 {
            duel.ticks(1);
            seen |= duel.screen.drawn(effect) > 0;
            heard |= duel.screen.heard(sound) > 0;
            if seen && heard {
                break;
            }
        }
        duel.ticks(4);
        expect(
            (spell, seen, heard, duel.screen.peak() > 0.05),
            Expected::contract(
                "each Sniper spell is drawn and heard aloud",
                (spell, true, true, true),
            ),
        );
        duel.ticks(75);
    }
}
