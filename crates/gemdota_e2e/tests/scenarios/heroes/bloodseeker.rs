//! What Bloodseeker shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_testkit::{Expected, expect};

#[test]
fn what_bloodseeker_casts_is_drawn_and_heard() {
    let mut duel = Duel::against(HeroId::BLOODSEEKER, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("a foe");
    let ticks = ModifierTicks::new(3_000).expect("valid ticks");
    for target in [Target::None, Target::Unit(foe)] {
        duel.cheat(Cheat::Control {
            target,
            control: ControlKind::Disarm,
            ticks,
        });
    }

    let acts: [(&str, Aim, &[&str], &[&str]); 3] = [
        (
            "bloodseeker_bloodrage",
            Aim::Nobody,
            &["bloodseeker_bloodrage.vpcf"],
            &["hero_bloodseeker.bloodRage"],
        ),
        (
            "bloodseeker_blood_bath",
            Aim::Ground([150, 250]),
            &["bloodseeker_bloodritual_ring.vpcf"],
            &[
                "Hero_Bloodseeker.BloodRite.Cast",
                "hero_bloodseeker.bloodRite",
            ],
        ),
        (
            "bloodseeker_rupture",
            Aim::Foe,
            &["bloodseeker_rupture.vpcf", "rupture_duration_overhead.vpcf"],
            &["hero_bloodseeker.rupture", "hero_bloodseeker.rupture.cast"],
        ),
    ];

    for (spell, aim, systems, sounds) in acts {
        duel.cheat(Cheat::Refresh);
        duel.ticks(6);
        duel.screen.forget();
        duel.cast(spell, aim);
        let mut drew = vec![false; systems.len()];
        for _ in 0..45 {
            duel.ticks(1);
            for (slot, &system) in systems.iter().enumerate() {
                drew[slot] |= duel.screen.drawn(system) > 0;
            }
        }
        let missing_fx: Vec<_> = systems
            .iter()
            .zip(drew)
            .filter_map(|(&system, ok)| (!ok).then_some(system))
            .collect();
        let missing_sounds: Vec<_> = sounds
            .iter()
            .copied()
            .filter(|event| duel.screen.heard(event) == 0)
            .collect();
        expect(
            (spell, duel.screen.peak() > 0.05, missing_fx, missing_sounds),
            Expected::contract(
                "each Bloodseeker spell draws its systems and plays its sounds aloud",
                (spell, true, Vec::<&str>::new(), Vec::<&str>::new()),
            ),
        );
        duel.ticks(50);
    }
}
