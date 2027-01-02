//! What Undying shows and sounds like.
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
fn stolen_strength_glows_on_undying() {
    let mut duel = Duel::against(HeroId::UNDYING, HeroId::AXE, [350, 0]);
    let before = duel.screen.picture();
    duel.cast("undying_decay", Aim::Ground([350, 0]));
    let (mut xfer, mut glow) = (0, 0);
    for _ in 0..70 {
        duel.ticks(1);
        xfer = xfer.max(duel.screen.drawn("undying_decay_strength_xfer"));
        glow = glow.max(duel.screen.drawn("undying_decay_strength_buff"));
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Undying.Decay.Cast") > 0,
            duel.screen.peak() > 0.05,
            xfer > 0,
            glow > 0,
        ),
        Expected::contract(
            "Decay casts aloud and draws both strength transfer and buff glow",
            (true, true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G23-008: Soul Rip on an enemy draws the healing effect alongside the damage effect"]
fn soul_rip_of_an_enemy_shows_its_harm_alone() {
    let mut duel = Duel::against(HeroId::UNDYING, HeroId::AXE, [350, 0]);
    let before = duel.screen.picture();
    duel.cast("undying_soul_rip", Aim::Foe);
    let (mut damage, mut heal) = (0, 0);
    for _ in 0..30 {
        duel.ticks(1);
        damage = damage.max(duel.screen.drawn("undying_soul_rip_damage"));
        heal = heal.max(duel.screen.drawn("undying_soul_rip_heal"));
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Undying.SoulRip.Cast") > 0,
            duel.screen.peak() > 0.05,
            damage > 0,
        ),
        Expected::contract(
            "Soul Rip casts aloud and draws its damage effect",
            (true, true, true, true),
        ),
    );
    expect(
        heal,
        Expected::contract("Soul Rip on an enemy draws no healing particles", 0),
    );
}
