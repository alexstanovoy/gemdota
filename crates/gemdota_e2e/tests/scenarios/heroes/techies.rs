//! What Techies shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

#[test]
#[ignore = "red: GD-G21-003: Sticky Bomb is unseen while rolling and silent on cast and detonation"]
fn sticky_bomb_is_seen_rolling_and_heard_from_its_cast_to_its_blast() {
    let mut duel = Duel::against(HeroId::TECHIES, HeroId::AXE, [600, 0]);
    duel.cast("techies_sticky_bomb", Aim::Ground([450, 0]));
    let mut rolls = 0usize;
    for _ in 0..60 {
        duel.ticks(1);
        rolls += usize::from(duel.screen.drawn("techies_remote_cart") > 0);
    }
    duel.ticks(60);
    let picture = duel.screen.picture();
    let lit = picture
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[..3].iter().any(|channel| *channel > 40))
        .count();
    let share = lit as f32 / (picture.len() / 4) as f32;
    expect(share > 0.5, Expected::contract("the frame is lit", true));
    let heard = [
        duel.screen.heard("Hero_Techies.StickyBomb.Cast"),
        duel.screen.heard("Hero_Techies.StickyBomb.Detonate"),
    ];
    expect(
        (rolls, rolls >= 20, heard, duel.screen.peak() > 0.05),
        Expected::contract(
            "Sticky Bomb rolls in sight and sounds aloud on cast and detonation",
            (rolls, true, [1, 1], true),
        ),
    );
}
