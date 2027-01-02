//! What Juggernaut shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

fn against_axe(away: i32) -> Duel {
    Duel::against(HeroId::JUGGERNAUT, HeroId::AXE, [away, 0])
}

#[test]
fn juggernaut_healing_ward_stands_burns_and_is_heard() {
    let mut duel = against_axe(900);
    duel.cast("juggernaut_healing_ward", Aim::Ground([150, -150]));
    let mut rings = 0;
    for _ in 0..60 {
        duel.ticks(1);
        rings = rings.max(duel.screen.drawn("/juggernaut_healing_ward.vpcf"));
    }
    expect(
        (rings, rings > 50),
        Expected::contract("the ring of the Healing Ward is drawn", (rings, true)),
    );
    duel.expect_heard(&[("Hero_Juggernaut.HealingWard.Cast", 1)]);
}

#[test]
#[ignore = "red: GD-G09-037: Omnislash applies no status glow coat on Juggernaut"]
fn juggernaut_glows_while_he_slashes() {
    let mut duel = against_axe(300);
    duel.cast("juggernaut_omni_slash", Aim::Foe);
    let mut glows = false;
    for _ in 0..40 {
        duel.ticks(1);
        glows |= !duel
            .screen
            .effects("/status_effect_omnislash.vpcf")
            .is_empty();
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Juggernaut.OmniSlash") > 0,
        ),
        Expected::contract("Omnislash is heard aloud", (true, true)),
    );
    expect(
        glows,
        Expected::contract("the Omnislash status glow lies over Juggernaut", true),
    );
}

#[test]
#[ignore = "red: GD-G23-014: the flame of a Healing Ward burns at its foot instead of its bowl"]
fn the_flame_of_a_healing_ward_burns_in_its_bowl() {
    let mut duel = against_axe(700);
    duel.cast("juggernaut_healing_ward", Aim::Ground([0, -250]));
    let mut flame_drawn = 0;
    for _ in 0..45 {
        duel.ticks(1);
        let draws: u32 = duel
            .screen
            .effects("juggernaut_healing_ward.vpcf")
            .iter()
            .flat_map(|effect| &effect.draws)
            .filter(|draw| draw.system.contains("juggernaut_healingward_flame"))
            .map(|draw| draw.count)
            .sum();
        flame_drawn = flame_drawn.max(draws);
    }
    duel.expect_heard(&[("Hero_Juggernaut.HealingWard.Cast", 1)]);
    expect(
        flame_drawn > 0,
        Expected::contract("the Healing Ward flame is drawn", true),
    );
    let wards = duel.screen.effects("juggernaut_healing_ward.vpcf");
    let [foot, _, flame, ..] = wards.first().expect("what burns on the ward").points;
    let height = flame[2] - foot[2];
    expect(
        (height, height > 40.0),
        Expected::contract("the flame burns in the bowl above the foot", (height, true)),
    );
}
