//! What Witch Doctor shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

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

#[test]
fn a_death_ward_is_built_in_sight_and_in_earshot() {
    let mut duel = Duel::against(HeroId::WITCH_DOCTOR, HeroId::AXE, [400, 0]);
    duel.cast("witch_doctor_death_ward", Aim::Ground([150, 150]));
    let (mut skull, mut staff_fire) = (0u32, 0u32);
    for _ in 0..60 {
        duel.ticks(1);
        skull = skull.max(exact_drawn(&duel, "witchdoctor_ward_skull"));
        staff_fire = staff_fire.max(exact_drawn(&duel, "witchdoctor_ward_cast_staff_fire"));
    }
    expect(
        (
            skull > 0,
            staff_fire > 0,
            duel.screen.heard("Hero_WitchDoctor.Death_WardBuild") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Death Ward draws its skull and staff fire and plays Death_WardBuild",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-006: Paralyzing Cask draws no witchdoctor_cask projectile in flight"]
fn a_paralyzing_cask_is_seen_as_it_leaps() {
    let mut duel = Duel::against(HeroId::WITCH_DOCTOR, HeroId::AXE, [400, 0]);
    duel.summon(HeroId::LION, true, [620, 60]);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("witch_doctor_paralyzing_cask", Aim::Foe);
    let (mut stunned, mut cask) = (0u32, 0u32);
    for _ in 0..60 {
        duel.ticks(1);
        stunned = stunned.max(exact_drawn(&duel, "generic_stunned"));
        cask = cask.max(exact_drawn(&duel, "witchdoctor_cask"));
    }
    expect(
        (
            stunned > 0,
            duel.screen.heard("Hero_WitchDoctor.Paralyzing_Cask_Cast") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Paralyzing Cask casts audibly and stuns its targets",
            (true, true, true),
        ),
    );
    expect(
        (
            cask > 0,
            duel.screen.heard("Hero_WitchDoctor.Paralyzing_Cask_Bounce") > 0,
        ),
        Expected::contract(
            "Paralyzing Cask draws witchdoctor_cask in flight and plays Paralyzing_Cask_Bounce",
            (true, true),
        ),
    );
}
