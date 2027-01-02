//! What Phoenix shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, UnitView};
use gemdota_testkit::{Expected, expect};

fn apart(point: [f32; 3], unit: &UnitView) -> f32 {
    let dx = point[0] - unit.pos.x.to_f32();
    let dy = point[1] - unit.pos.y.to_f32();
    (dx * dx + dy * dy).sqrt()
}

#[test]
#[ignore = "red: GD-G16-001: Sun Ray beam stays drawn after phoenix_sun_ray_stop"]
fn sun_ray_goes_out_when_it_is_stopped() {
    let mut duel = Duel::against(HeroId::PHOENIX, HeroId::AXE, [700, 0]);
    duel.cast("phoenix_sun_ray", Aim::UnderFoe);
    let mut burning = 0;
    for _ in 0..45 {
        duel.ticks(1);
        burning = burning.max(duel.screen.drawn("/phoenix_sunray.vpcf"));
    }
    expect(
        burning > 0,
        Expected::contract("Sun Ray beam is drawn while active", true),
    );
    expect(
        (
            duel.screen.heard("Hero_Phoenix.SunRay.Cast") > 0,
            duel.screen.heard("Hero_Phoenix.SunRay.Loop") > 0,
            duel.screen.heard("Hero_Phoenix.SunRay.Beam") > 0,
        ),
        Expected::contract("Sun Ray cast, loop, and beam are heard", (true, true, true)),
    );

    duel.cast("phoenix_sun_ray_stop", Aim::Nobody);
    duel.ticks(60);
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Phoenix.SunRay.Stop"),
        ),
        Expected::contract("Sun Ray stop is heard once aloud", (true, 1)),
    );
    let left_drawn = duel.screen.drawn("/phoenix_sunray.vpcf");
    let left_live = duel.screen.effects("/phoenix_sunray.vpcf").len();
    expect(
        (left_drawn, left_live),
        Expected::contract("Sun Ray beam is gone two seconds after stopping", (0, 0)),
    );
}

#[test]
#[ignore = "red: GD-G16-013: Sun Ray control point 1 ends at the aim spot instead of full ray length"]
fn sun_ray_goes_on_past_where_it_was_aimed() {
    let mut duel = Duel::against(HeroId::PHOENIX, HeroId::AXE, [400, 0]);
    let own = duel.own();
    let caster = duel.read(own, |unit| unit.clone());
    duel.cast("phoenix_sun_ray", Aim::UnderFoe);
    let mut ray_drawn = 0;
    let mut max_length = 0.0_f32;
    for _ in 0..30 {
        duel.ticks(1);
        ray_drawn = ray_drawn.max(duel.screen.drawn("/phoenix_sunray.vpcf"));
        for fx in duel.screen.effects("/phoenix_sunray.vpcf") {
            max_length = max_length.max(apart(fx.points[1], &caster));
        }
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Phoenix.SunRay.Beam") > 0,
            ray_drawn > 0,
        ),
        Expected::contract("Sun Ray beam is drawn and heard aloud", (true, true, true)),
    );
    let full_length = dotaoss_core::heroes::phoenix::data::PHOENIX_SUN_RAY
        .cast_range
        .first()
        .copied()
        .unwrap_or(1200) as f32;
    expect(
        (max_length, max_length >= full_length - 50.0),
        Expected::contract(
            "Sun Ray control point 1 extends to the full beam length past the aim spot",
            (max_length, true),
        ),
    );
}

#[test]
fn fire_spirits_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::PHOENIX, HeroId::AXE, [700, 0]);
    duel.cast("phoenix_fire_spirits", Aim::Nobody);
    duel.ticks(20);
    duel.cast("phoenix_launch_fire_spirit", Aim::UnderFoe);
    let mut launch_drawn = 0;
    for _ in 0..45 {
        duel.ticks(1);
        launch_drawn = launch_drawn.max(duel.screen.drawn("/phoenix_fire_spirit_launch.vpcf"));
    }
    let heard = duel.screen.heard("Hero_Phoenix.FireSpirits.Cast")
        + duel.screen.heard("Hero_Phoenix.FireSpirits.Launch")
        + duel.screen.heard("Hero_Phoenix.FireSpirits.ProjectileHit");
    expect(
        (launch_drawn > 0, duel.screen.peak() > 0.05, heard >= 2),
        Expected::contract(
            "Fire Spirits launch is drawn and its sounds are heard aloud",
            (true, true, true),
        ),
    );
}
