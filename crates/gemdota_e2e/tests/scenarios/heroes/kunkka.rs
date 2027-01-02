//! What Kunkka shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId, Vec2};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn against_pudge(away: i32) -> Duel {
    Duel::against(HeroId::KUNKKA, HeroId::PUDGE, [away, 0])
}

fn drawn_count(duel: &Duel, file: &str) -> usize {
    duel.screen
        .effects(file)
        .into_iter()
        .filter(|effect| effect.draws.iter().map(|draw| draw.count).sum::<u32>() > 0)
        .count()
}

#[test]
#[ignore = "red: GD-G10-004: no view tells of Ghostship sailing across the ground"]
fn a_ghostship_sails_to_where_it_is_heard_to_crash() {
    let mut duel = against_pudge(350);
    duel.cast("kunkka_ghostship", Aim::UnderFoe);
    let (mut marker, mut ship) = (0, 0);
    for _ in 0..110 {
        duel.ticks(1);
        marker = marker.max(drawn_count(&duel, "/kunkka_ghostship_marker.vpcf"));
        ship = ship.max(drawn_count(&duel, "/kunkka_ghost_ship.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Ability.Ghostship.bell") > 0,
            duel.screen.heard("Ability.Ghostship.crash") > 0,
        ),
        Expected::contract(
            "Ghostship bell and crash are heard aloud",
            (true, true, true),
        ),
    );
    expect(
        marker,
        Expected::contract("one Ghostship crash marker is drawn", 1),
    );
    expect(
        ship,
        Expected::contract("one Ghostship is drawn under way", 1),
    );
}

#[test]
#[ignore = "red: GD-G10-005: no view tells of Tidal Wave rolling across the ground"]
fn a_tidal_wave_rolls_while_it_is_heard() {
    let mut duel = against_pudge(600);
    duel.give("item_aghanims_shard");
    duel.ticks(10);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(4);
    duel.screen.forget();
    duel.cast("kunkka_tidal_wave", Aim::UnderFoe);
    let mut waves = 0;
    for _ in 0..45 {
        duel.ticks(1);
        let live = duel
            .screen
            .effects("/kunkka_shard_tidal_wave.vpcf")
            .into_iter()
            .filter(|effect| effect.draws.iter().map(|draw| draw.count).sum::<u32>() > 0)
            .count();
        waves = waves.max(live);
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Kunkka.TidalWave") > 0,
        ),
        Expected::contract("Tidal Wave is heard aloud", (true, true)),
    );
    expect(waves, Expected::contract("one Tidal Wave is drawn", 1));
}

#[test]
fn spells_of_kunkka_are_seen_and_heard() {
    let mut duel = against_pudge(350);
    duel.cast("kunkka_torrent", Aim::UnderFoe);
    let (mut bubbles, mut splash, mut stun) = (0, 0, 0);
    for _ in 0..70 {
        duel.ticks(1);
        bubbles = bubbles.max(duel.screen.drawn("/kunkka_spell_torrent_bubbles.vpcf"));
        splash = splash.max(duel.screen.drawn("/kunkka_spell_torrent_splash.vpcf"));
        stun = stun.max(duel.screen.drawn("/generic_stunned.vpcf"));
    }
    expect(
        (bubbles > 0, splash > 0, stun > 0),
        Expected::contract(
            "Torrent bubbles, splash, and stun are drawn",
            (true, true, true),
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Ability.pre.Torrent") > 0,
            duel.screen.heard("Ability.Torrent") > 0,
        ),
        Expected::contract(
            "Torrent pre-cast and splash are heard aloud",
            (true, true, true),
        ),
    );

    duel.ticks(60);
    duel.screen.forget();
    duel.cast("kunkka_x_marks_the_spot", Aim::Foe);
    let mut mark = 0;
    for _ in 0..70 {
        duel.ticks(1);
        mark = mark.max(duel.screen.drawn("/kunkka_spell_x_spot.vpcf"));
    }
    expect(
        mark > 0,
        Expected::contract("X Marks the Spot is drawn", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Ability.XMarksTheSpot.Target") > 0,
        ),
        Expected::contract("X Marks the Spot is heard aloud", (true, true)),
    );
}

#[test]
#[ignore = "red: GD-G10-021: X Marks the Spot Return is silent and leaves the ground mark behind"]
fn a_return_is_heard_and_takes_the_mark_from_the_ground() {
    let mut duel = Duel::alone(HeroId::KUNKKA);
    duel.ticks(20);
    let marked = duel.read(duel.own(), |unit| unit.pos);
    duel.screen.forget();
    duel.cast("kunkka_x_marks_the_spot", Aim::Own);
    let mut mark_count = 0;
    for _ in 0..20 {
        duel.ticks(1);
        mark_count = mark_count.max(drawn_count(&duel, "/kunkka_spell_x_spot.vpcf"));
    }
    let away = marked + Vec2::from_ints(500, 0);
    duel.screen.order(Action::Move(away));
    duel.ticks(40);
    duel.expect_heard(&[("Ability.XMarksTheSpot.Target", 1)]);
    expect(
        mark_count,
        Expected::contract("one ground mark is drawn", 1),
    );
    expect(
        duel.read(duel.own(), |unit| unit.pos) != marked,
        Expected::contract("Kunkka walked away from the mark", true),
    );

    duel.screen.forget();
    duel.cast("kunkka_return", Aim::Nobody);
    duel.ticks(30);
    expect(
        duel.read(duel.own(), |unit| unit.pos),
        Expected::contract("Return brings Kunkka back to the mark", marked),
    );
    let heard = duel.screen.heard("Ability.XMarksTheSpot.Return");
    let marks_left = duel.screen.effects("/kunkka_spell_x_spot.vpcf").len();
    expect(
        [heard, marks_left],
        Expected::contract("Return is heard once and leaves no mark behind", [1, 0]),
    );
}
