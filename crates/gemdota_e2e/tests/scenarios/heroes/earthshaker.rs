//! What Earthshaker shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

const AFTERSHOCK: &str = "hero_earthshaker/earthshaker_aftershock.vpcf";

fn changed_world_pixels(before: &[u8], after: &[u8], [width, height]: [u32; 2]) -> usize {
    let (x0, x1) = (width / 6, width * 99 / 100);
    let (y0, y1) = (height / 18, height * 3 / 4);
    before
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
        .enumerate()
        .filter(|&(index, (a, b))| {
            let (x, y) = (index as u32 % width, index as u32 / width);
            (x0..x1).contains(&x)
                && (y0..y1).contains(&y)
                && (0..3).map(|c| u32::from(a[c].abs_diff(b[c]))).sum::<u32>() > 60
        })
        .count()
}

#[test]
fn a_fissure_rises_with_its_sounds_and_sinks_again() {
    let mut duel = Duel::alone(HeroId::EARTHSHAKER);
    duel.ticks(30);
    duel.screen.forget();
    let before = duel.screen.picture();

    duel.cast("earthshaker_fissure", Aim::Ground([700, 0]));
    let mut rises = false;
    for _ in 0..60 {
        duel.ticks(1);
        if duel.screen.drawn("earthshaker_fissure.vpcf") > 0 {
            rises = true;
            break;
        }
    }
    duel.ticks(10);
    let risen = duel.screen.picture();
    let changed = changed_world_pixels(&before, &risen, duel.screen.size);

    duel.expect_heard(&[
        ("Hero_EarthShaker.Fissure", 1),
        ("Hero_EarthShaker.Fissure.Cast", 1),
    ]);

    let mut sinks = false;
    for _ in 0..400 {
        duel.ticks(1);
        if duel.screen.drawn("earthshaker_fissure.vpcf") == 0 {
            sinks = true;
            break;
        }
    }

    expect(
        (rises, changed > 1_000, sinks),
        Expected::contract(
            "Fissure draws visibly on the ground and sinks after its duration",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-009: Scepter Enchant Totem draws Aftershock at takeoff instead of landing and misses leap impact"]
fn a_leap_shakes_the_ground_where_it_lands_and_not_where_it_began() {
    let mut duel = Duel::alone(HeroId::EARTHSHAKER);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(30);
    duel.screen.forget();
    let own = duel.own();
    let origin = duel.read(own, |unit| unit.pos);

    duel.cast("earthshaker_enchant_totem", Aim::Ground([700, 0]));
    let mut leaps = false;
    for _ in 0..60 {
        duel.ticks(1);
        if duel.read(own, |unit| unit.pos.x.to_int()) > origin.x.to_int() + 20 {
            leaps = true;
            break;
        }
    }
    expect(leaps, Expected::contract("Earthshaker leaps aloft", true));
    duel.ticks(2);
    let at_takeoff = duel.screen.drawn(AFTERSHOCK) > 0;

    let mut lands = false;
    for _ in 0..90 {
        duel.ticks(1);
        if duel.read(own, |unit| unit.pos.x.to_int()) >= origin.x.to_int() + 690 {
            lands = true;
            break;
        }
    }
    expect(
        lands,
        Expected::contract("Earthshaker lands where he aimed", true),
    );

    let mut at_landing = false;
    let mut leap_impact = false;
    for _ in 0..12 {
        duel.ticks(1);
        at_landing |= duel.screen.drawn(AFTERSHOCK) > 0;
        leap_impact |= duel.screen.drawn("earthshaker_totem_leap_impact.vpcf") > 0;
    }

    expect(
        (
            duel.screen.heard("Hero_EarthShaker.Totem") >= 1,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Enchant Totem leap sounds aloud", (true, true)),
    );
    expect(
        (at_takeoff, at_landing, leap_impact),
        Expected::contract(
            "Aftershock and leap impact draw at landing and Aftershock does not draw at takeoff",
            (false, true, true),
        ),
    );
}
