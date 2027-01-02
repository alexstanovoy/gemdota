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
    let mut cast_whole = 0;
    let mut beam_whole = 0;
    let mut beams: BTreeSet<i64> = BTreeSet::new();
    for _ in 0..110 {
        duel.ticks(1);
        cast_whole = cast_whole.max(duel.screen.drawn_whole("/luna_eclipse_cast.vpcf"));
        beam_whole = beam_whole.max(duel.screen.drawn_whole("/luna_eclipse_impact.vpcf"));
        for effect in duel.screen.effects("/luna_eclipse_impact.vpcf") {
            let drawn: u32 = effect.draws.iter().map(|draw| draw.count).sum();
            if drawn > 0 {
                beams.insert(effect.started_micros);
            }
        }
    }
    expect(
        (cast_whole > 0, beam_whole > 0, !beams.is_empty()),
        Expected::contract("Eclipse field and beams render whole", (true, true, true)),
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
        heard,
        Expected::contract(
            "one Hero_Luna.Eclipse.Target sound is heard for each Eclipse beam",
            beams.len(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-008: Eclipse over no targets draws and sounds no empty-ground beams"]
fn the_beams_of_an_eclipse_over_nobody_strike_the_ground() {
    let mut duel = Duel::alone(HeroId::LUNA);
    duel.screen.forget();
    duel.cast("luna_eclipse", Aim::Nobody);
    let (mut cast_whole, mut ground_whole) = (0, 0);
    for _ in 0..110 {
        duel.ticks(1);
        cast_whole = cast_whole.max(duel.screen.drawn_whole("/luna_eclipse_cast.vpcf"));
        ground_whole = ground_whole.max(
            duel.screen
                .drawn_whole("/luna_eclipse_impact_notarget.vpcf"),
        );
    }
    expect(
        cast_whole > 0,
        Expected::contract("Eclipse cast field renders whole", true),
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
            ground_whole > 0,
            duel.screen.heard("Hero_Luna.Eclipse.NoTarget") > 0,
        ),
        Expected::contract(
            "Eclipse beams strike empty ground whole in sight and hearing",
            (true, true),
        ),
    );
}
