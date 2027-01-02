//! What Troll Warlord shows and sounds like.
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
#[ignore = "red: GD-G23-001: ranged Whirling Axes are not drawn in flight"]
fn whirling_axes_of_a_ranged_troll_are_seen_in_flight() {
    let mut duel = Duel::against(HeroId::TROLL_WARLORD, HeroId::AXE, [700, 0]);
    let before = duel.screen.picture();
    duel.cast("troll_warlord_whirling_axes_ranged", Aim::Ground([700, 0]));
    let mut axes = 0;
    for _ in 0..30 {
        duel.ticks(1);
        axes = axes.max(duel.screen.drawn("troll_warlord_whirling_axe_ranged"));
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_TrollWarlord.WhirlingAxes.Ranged") > 0,
            duel.screen.heard("Hero_TrollWarlord.WhirlingAxes.Target") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "ranged Whirling Axes cast and hit aloud",
            (true, true, true, true),
        ),
    );
    expect(
        axes > 0,
        Expected::contract("ranged Whirling Axes are drawn in flight", true),
    );
}

#[test]
#[ignore = "red: GD-G23-017: Berserker's Rage melee stance does not draw its glow"]
fn the_rage_of_a_troll_in_melee_glows() {
    let mut duel = Duel::against(HeroId::TROLL_WARLORD, HeroId::AXE, [700, 0]);
    duel.cast("troll_warlord_switch_stance", Aim::Nobody);
    let mut glow = 0;
    for _ in 0..60 {
        duel.ticks(1);
        glow = glow.max(duel.screen.drawn("troll_warlord_berserk_buff"));
    }
    expect(
        (
            duel.screen.heard("Hero_TrollWarlord.BerserkersRage.Toggle") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("toggling Berserker's Rage is heard aloud", (true, true)),
    );
    expect(
        glow > 0,
        Expected::contract("Berserker's Rage melee stance draws its glow", true),
    );
}
