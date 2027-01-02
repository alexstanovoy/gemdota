//! What Treant Protector shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

fn changed(before: &[u8], after: &[u8]) -> usize {
    let [before, after] = [before, after].map(|picture| picture.as_chunks::<4>().0);
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| {
            let diff: i32 = (0..3)
                .map(|channel| (i32::from(a[channel]) - i32::from(b[channel])).abs())
                .sum();
            diff > 48
        })
        .count()
}

#[test]
#[ignore = "red: GD-G23-004: Nature's Grasp draws only one patch of brambles instead of all patches along the line"]
fn brambles_grow_all_along_the_way_of_natures_grasp() {
    let mut duel = Duel::against(HeroId::TREANT, HeroId::AXE, [700, 0]);
    let before = duel.screen.picture();
    duel.cast("treant_natures_grasp", Aim::Ground([700, 0]));
    duel.ticks(45);
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Treant.NaturesGrasp.Cast") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Nature's Grasp casts aloud and changes the frame",
            (true, true, true),
        ),
    );
    let patches = duel
        .screen
        .effects("treant_bramble_root.vpcf")
        .into_iter()
        .filter(|fx| fx.draws.iter().any(|draw| draw.count > 0))
        .count();
    expect(
        (patches, patches >= 5),
        Expected::contract(
            "at least five bramble patches grow along Nature's Grasp",
            (patches, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G23-019: Leech Seed drains without its damage pulse or tick sound"]
fn leech_seed_is_seen_and_heard_to_drain() {
    let mut duel = Duel::against(HeroId::TREANT, HeroId::AXE, [300, 0]);
    duel.cast("treant_leech_seed", Aim::Foe);
    let mut pulses = 0;
    for _ in 0..120 {
        duel.ticks(1);
        pulses = pulses.max(duel.screen.drawn("treant_leech_seed_damage_pulse"));
    }
    expect(
        (
            duel.screen.heard("Hero_Treant.LeechSeed.Cast") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Leech Seed casts aloud", (true, true)),
    );
    let ticks = duel.screen.heard("Hero_Treant.LeechSeed.Tick");
    expect(
        (pulses > 0, ticks > 0),
        Expected::contract(
            "Leech Seed draws its drain pulse and plays its tick sound",
            (true, true),
        ),
    );
}
