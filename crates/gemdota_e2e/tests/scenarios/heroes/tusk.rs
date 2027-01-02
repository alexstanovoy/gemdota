//! What Tusk shows and sounds like.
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
#[ignore = "red: GD-G23-002: Ice Shards projectile is not drawn in flight"]
fn ice_shards_are_seen_in_flight() {
    let mut duel = Duel::against(HeroId::TUSK, HeroId::AXE, [700, 0]);
    let before = duel.screen.picture();
    duel.cast("tusk_ice_shards", Aim::Ground([1000, 0]));
    let mut missile = 0;
    for _ in 0..40 {
        duel.ticks(1);
        missile = missile.max(duel.screen.drawn("tusk_ice_shards_projectile"));
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Tusk.IceShards.Cast") > 0,
            duel.screen.heard("Hero_Tusk.IceShards.Projectile") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Ice Shards cast and travel sounds play aloud",
            (true, true, true, true),
        ),
    );
    expect(
        missile > 0,
        Expected::contract("Ice Shards projectile is drawn in flight", true),
    );
}

#[test]
#[ignore = "red: GD-G23-011: Snowball rolls away while Tusk is still winding up"]
fn a_snowball_waits_for_tusk_to_wind_up() {
    let mut duel = Duel::against(HeroId::TUSK, HeroId::AXE, [700, 0]);
    let before = duel.screen.picture();
    duel.cast("tusk_snowball", Aim::Foe);
    duel.ticks(45);
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Tusk.Snowball.Cast") > 0,
            duel.screen.heard("Hero_Tusk.Snowball.Loop") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Snowball casts and loops aloud", (true, true, true, true)),
    );
    let tusk = duel.read(duel.own(), |unit| unit.pos);
    let tx = tusk.x.to_f32();
    let ty = tusk.y.to_f32();
    let balls = duel
        .screen
        .presenter
        .drawn_particle_model_positions("tusk_snowball.vpcf");
    expect(
        !balls.is_empty(),
        Expected::contract("a snowball model is drawn", true),
    );
    let farthest = balls
        .iter()
        .map(|(_, [x, y, _])| {
            let dx = x - tx;
            let dy = y - ty;
            (dx * dx + dy * dy).sqrt()
        })
        .fold(0.0f32, f32::max);
    expect(
        (farthest, farthest < 200.0),
        Expected::contract(
            "the snowball stays within 200 units of Tusk during wind-up",
            (farthest, true),
        ),
    );
}
