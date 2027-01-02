//! What Spectre shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G21-001: Spectral Dagger is not drawn while flying or laying its path"]
fn spectral_dagger_flies_over_the_path_it_lays_and_is_heard_to_strike() {
    let mut duel = Duel::against(HeroId::SPECTRE, HeroId::AXE, [900, 0]);
    duel.cast("spectre_spectral_dagger", Aim::Foe);
    let mut flight = 0usize;
    for _ in 0..24 {
        duel.ticks(1);
        flight += usize::from(duel.screen.drawn("spectre_spectral_dagger") > 0);
    }
    duel.ticks(40);
    let picture = duel.screen.picture();
    let lit = picture
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[..3].iter().any(|channel| *channel > 40))
        .count();
    let share = lit as f32 / (picture.len() / 4) as f32;
    expect(
        (
            duel.screen.heard("Hero_Spectre.DaggerCast") > 0,
            duel.screen.heard("Hero_Spectre.DaggerImpact") > 0,
            duel.screen.peak() > 0.05,
            share > 0.5,
        ),
        Expected::contract(
            "Spectral Dagger casts and impacts aloud on a lit frame",
            (true, true, true, true),
        ),
    );
    expect(
        (flight, flight >= 8),
        Expected::contract(
            "Spectral Dagger is drawn across at least 8 of 24 ticks in flight",
            (flight, true),
        ),
    );
}
