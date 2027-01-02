//! What Magnus shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

fn against_axe(away: i32) -> Duel {
    Duel::against(HeroId::MAGNATAUR, HeroId::AXE, [away, 0])
}

#[test]
#[ignore = "red: GD-G12-021: Shockwave linear missile is not told by the simulator so no wave is drawn"]
fn a_shockwave_is_seen_and_heard_to_run_along_the_ground() {
    let mut duel = against_axe(700);
    duel.cast("magnataur_shockwave", Aim::Ground([900, 0]));
    let (mut cast_whole, mut wave_whole) = (0, 0);
    for _ in 0..32 {
        duel.ticks(1);
        cast_whole = cast_whole.max(duel.screen.drawn_whole("/magnataur_shockwave_cast.vpcf"));
        wave_whole = wave_whole.max(duel.screen.drawn_whole("/magnataur_shockwave.vpcf"));
    }
    expect(
        cast_whole > 0,
        Expected::contract("Shockwave cast renders whole", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Magnataur.ShockWave.Cast") > 0,
            duel.screen.heard("Hero_Magnataur.ShockWave.Particle") > 0,
        ),
        Expected::contract(
            "Shockwave cast and wave sound are heard aloud",
            (true, true, true),
        ),
    );
    expect(
        wave_whole > 0,
        Expected::contract("Shockwave runs visibly whole along the ground", true),
    );
}

#[test]
#[ignore = "red: GD-G12-010: Horn Toss strikes twice and fails to break the ground on landing"]
fn whom_a_horn_toss_throws_is_struck_once_and_breaks_the_ground_as_it_lands() {
    let mut duel = against_axe(250);
    for scepter in [true, false] {
        duel.cheat(Cheat::ToggleUpgrade { scepter });
    }
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("magnataur_horn_toss", Aim::Nobody);
    let (mut toss_whole, mut land_whole, mut stun_whole) = (0, 0, 0);
    for _ in 0..40 {
        duel.ticks(1);
        toss_whole = toss_whole.max(duel.screen.drawn_whole("/magnataur_horn_toss.vpcf"));
        land_whole = land_whole.max(duel.screen.drawn_whole("/magnataur_horn_toss_land.vpcf"));
        stun_whole = stun_whole.max(duel.screen.drawn_whole("/generic_stunned.vpcf"));
    }
    expect(
        toss_whole > 0,
        Expected::contract("Horn Toss renders whole", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Magnataur.HornToss.Cast") > 0,
        ),
        Expected::contract("Horn Toss cast is heard aloud", (true, true)),
    );
    let struck = duel.screen.heard("Hero_Magnataur.HornToss.Target");
    expect(
        (struck, land_whole > 0, stun_whole > 0),
        Expected::contract(
            "Horn Toss strikes once and draws whole landing crack and stun",
            (1, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-015: Shockwave target hit and Reverse Polarity stun sounds are silent"]
fn whom_a_shockwave_and_a_reverse_polarity_strike_is_seen_and_heard_to_be_struck() {
    let mut duel = against_axe(300);
    duel.cast("magnataur_shockwave", Aim::Ground([700, 0]));
    let mut hit_whole = 0;
    for _ in 0..30 {
        duel.ticks(1);
        hit_whole = hit_whole.max(duel.screen.drawn_whole("/magnataur_shockwave_hit.vpcf"));
    }
    expect(
        hit_whole > 0,
        Expected::contract("Shockwave hit renders whole", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Magnataur.ShockWave.Cast") > 0,
        ),
        Expected::contract("Shockwave cast is heard aloud", (true, true)),
    );
    let wave_hit_heard = duel.screen.heard("Hero_Magnataur.ShockWave.Target") > 0;

    duel.ticks(30);
    duel.screen.forget();
    duel.cast("magnataur_reverse_polarity", Aim::Nobody);
    let (mut pull_whole, mut stun_whole) = (0, 0);
    for _ in 0..30 {
        duel.ticks(1);
        pull_whole = pull_whole.max(
            duel.screen
                .drawn_whole("/magnataur_reverse_polarity_pull.vpcf"),
        );
        stun_whole = stun_whole.max(duel.screen.drawn_whole("/generic_stunned.vpcf"));
    }
    expect(
        (pull_whole > 0, stun_whole > 0),
        Expected::contract("Reverse Polarity pull and stun render whole", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Magnataur.ReversePolarity.Cast") > 0,
        ),
        Expected::contract("Reverse Polarity cast is heard aloud", (true, true)),
    );
    let rp_stun_heard = duel.screen.heard("Hero_Magnataur.ReversePolarity.Stun") > 0;
    expect(
        (wave_hit_heard, rp_stun_heard),
        Expected::contract(
            "both Shockwave target hit and Reverse Polarity stun are heard",
            (true, true),
        ),
    );
}
