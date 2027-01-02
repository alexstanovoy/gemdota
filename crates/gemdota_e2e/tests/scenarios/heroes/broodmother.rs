//! What Broodmother shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

#[test]
fn a_web_is_spun_over_the_ground_and_heard() {
    let mut duel = Duel::alone(HeroId::BROODMOTHER);
    duel.ticks(30);
    duel.screen.forget();

    let bare = duel.screen.picture();
    duel.cast("broodmother_spin_web", Aim::Ground([250, 100]));
    let mut threads = 0;
    let mut web = 0;
    for _ in 0..60 {
        duel.ticks(1);
        threads = threads.max(duel.screen.drawn("broodmother_spin_web_cast"));
        web = web.max(duel.screen.drawn("broodmother_web"));
    }

    let after = duel.screen.picture();
    let changed = bare
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
        .filter(|(a, b)| a[0].abs_diff(b[0]) > 12)
        .count();

    expect(
        (threads > 0, web > 0, changed > 100_000),
        Expected::contract(
            "the spinning threads and ground web draw visibly across the terrain",
            (true, true, true),
        ),
    );
    duel.expect_heard(&[("Hero_Broodmother.SpinWebCast", 1)]);
}

#[test]
#[ignore = "red: GD-G04-001: Spinner's Snare ground zone is not told, so neither telegraph nor web is drawn or heard"]
fn a_sticky_snare_is_strung_up_and_heard() {
    let mut duel = Duel::alone(HeroId::BROODMOTHER);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(90);
    duel.screen.forget();

    duel.cast(
        "broodmother_sticky_snare",
        Aim::Drag([300, -200], [300, 200]),
    );
    let mut telegraph = 0;
    let mut web = 0;
    for tick in 1..=90 {
        duel.ticks(1);
        telegraph = telegraph.max(
            duel.screen
                .drawn("broodmother_scepter_sticky_snare_telegraph"),
        );
        if tick >= 60 {
            web = web.max(duel.screen.drawn("broodmother_scepter_sticky_snare.vpcf"));
        }
    }

    let cast = duel.screen.heard("Hero_Broodmother.StickySnare.Cast");
    let strung = duel.screen.heard("Hero_Broodmother.StickySnare");
    expect(
        (
            telegraph > 0,
            web > 0,
            cast > 0,
            strung > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Sticky Snare draws its telegraph and web after 60 ticks and plays its cast and snare sounds aloud",
            (true, true, true, true, true),
        ),
    );
}
