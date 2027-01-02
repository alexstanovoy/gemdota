//! What Necrophos shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

#[test]
fn death_pulse_is_heard_once_and_flies_to_an_ally_as_the_friendly_pulse() {
    let mut duel = Duel::alone(HeroId::NECROPHOS);
    duel.friend = Some(duel.summon(HeroId::SVEN, false, [0, 350]));
    duel.ticks(10);
    duel.screen.forget();

    duel.cast("necrolyte_death_pulse", Aim::Nobody);
    let mut friendly: BTreeMap<i64, u32> = BTreeMap::new();
    let mut hostile: BTreeMap<i64, u32> = BTreeMap::new();
    let mut friendly_whole = 0;
    for _ in 0..15 {
        duel.ticks(1);
        friendly_whole =
            friendly_whole.max(duel.screen.drawn_whole("/necrolyte_pulse_friend.vpcf"));
        for effect in duel.screen.effects("/necrolyte_pulse_friend.vpcf") {
            let entry = friendly.entry(effect.started_micros).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
        for effect in duel.screen.effects("/necrolyte_pulse_enemy.vpcf") {
            let entry = hostile.entry(effect.started_micros).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
    }
    duel.expect_heard(&[("Hero_Necrolyte.DeathPulse", 1)]);
    let friendly_drawn = friendly.values().filter(|&&count| count > 0).count();
    let hostile_drawn = hostile.values().filter(|&&count| count > 0).count();
    expect(
        (friendly_drawn, hostile_drawn, friendly_whole > 0),
        Expected::contract(
            "Death Pulse flies to one ally as one whole friendly pulse only",
            (1, 0, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-018: Death Seeker arrival burst sound Hero_Necrolyte.DeathPulse is missing"]
fn death_seeker_is_heard_to_leave_and_to_burst() {
    let mut duel = Duel::against(HeroId::NECROPHOS, HeroId::AXE, [350, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(15);
    duel.screen.forget();

    duel.cast("necrolyte_death_seeker", Aim::Foe);
    let mut pulse_whole = 0;
    for _ in 0..45 {
        duel.ticks(1);
        pulse_whole = pulse_whole.max(duel.screen.drawn_whole("/necrolyte_pulse_enemy.vpcf"));
    }
    expect(
        pulse_whole > 0,
        Expected::contract(
            "Death Seeker bursts with a whole Death Pulse projectile",
            true,
        ),
    );
    duel.expect_heard(&[
        ("Hero_Necrolyte.DeathSeeker", 1),
        ("Hero_Necrolyte.DeathPulse", 1),
    ]);
}
