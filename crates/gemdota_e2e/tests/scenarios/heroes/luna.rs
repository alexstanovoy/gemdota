//! What Luna shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

#[test]
#[ignore = "red: GD-G12-001: Eclipse beams are credited to Lucent Beam so Eclipse.Target is silent"]
fn the_beams_of_an_eclipse_are_seen_and_heard_to_strike() {
    let mut duel = Duel::against(HeroId::LUNA, HeroId::AXE, [300, 0]);
    duel.cast("luna_eclipse", Aim::Nobody);
    let mut cast_drawn = 0;
    let mut beams: BTreeSet<i64> = BTreeSet::new();
    for _ in 0..110 {
        duel.ticks(1);
        cast_drawn = cast_drawn.max(duel.screen.drawn("/luna_eclipse_cast.vpcf"));
        for effect in duel.screen.effects("/luna_lucent_beam.vpcf") {
            let drawn: u32 = effect.draws.iter().map(|draw| draw.count).sum();
            if drawn > 0 {
                beams.insert(effect.started_micros);
            }
        }
    }
    expect(
        (cast_drawn > 0, !beams.is_empty()),
        Expected::contract("Eclipse field and beams are drawn", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Luna.Eclipse.Cast") > 0,
        ),
        Expected::contract("Eclipse cast is heard aloud", (true, true)),
    );
    let heard = duel.screen.heard("Hero_Luna.Eclipse.Target");
    expect(
        (heard, beams.len(), heard >= beams.len()),
        Expected::contract(
            "every Eclipse beam strike is heard as Hero_Luna.Eclipse.Target",
            (heard, beams.len(), true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-008: Eclipse over no targets draws and sounds no empty-ground beams"]
fn the_beams_of_an_eclipse_over_nobody_strike_the_ground() {
    let mut duel = Duel::alone(HeroId::LUNA);
    duel.screen.forget();
    duel.cast("luna_eclipse", Aim::Nobody);
    let (mut cast_drawn, mut ground_beams) = (0, 0);
    for _ in 0..110 {
        duel.ticks(1);
        cast_drawn = cast_drawn.max(duel.screen.drawn("/luna_eclipse_cast.vpcf"));
        ground_beams = ground_beams.max(duel.screen.drawn("/luna_eclipse_impact_notarget.vpcf"));
    }
    expect(
        cast_drawn > 0,
        Expected::contract("Eclipse cast field is drawn", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Luna.Eclipse.Cast") > 0,
        ),
        Expected::contract("Eclipse cast is heard aloud", (true, true)),
    );
    expect(
        (
            ground_beams > 0,
            duel.screen.heard("Hero_Luna.Eclipse.NoTarget") > 0,
        ),
        Expected::contract(
            "Eclipse beams strike empty ground in sight and hearing",
            (true, true),
        ),
    );
}
