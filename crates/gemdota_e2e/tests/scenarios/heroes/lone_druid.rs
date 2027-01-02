//! What Lone Druid shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

#[test]
#[ignore = "red: GD-G12-026: Entangle buildup counter over the enemy is neither told nor drawn"]
fn how_far_an_enemy_is_entangled_is_seen_over_it_as_it_is_heard() {
    let mut duel = Duel::against(HeroId::LONE_DRUID, HeroId::AXE, [400, 0]);
    duel.cast("lone_druid_entangle", Aim::UnderFoe);
    let (mut ring_drawn, mut counter_whole) = (0, 0);
    let mut values: BTreeSet<[i32; 3]> = BTreeSet::new();
    for _ in 0..75 {
        duel.ticks(1);
        ring_drawn = ring_drawn.max(duel.screen.drawn_whole("lone_druid_entangle"));
        counter_whole =
            counter_whole.max(duel.screen.drawn_whole("/lone_druid_entagle_counter.vpcf"));
        for effect in duel.screen.effects("/lone_druid_entagle_counter.vpcf") {
            values.insert(effect.points[1].map(|axis| axis.round() as i32));
        }
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_LoneDruid.Entangle.Cast") > 0,
        ),
        Expected::contract("Entangle cast is heard aloud", (true, true)),
    );
    expect(
        ring_drawn > 0,
        Expected::contract("Entangle ring renders whole", true),
    );
    expect(
        (counter_whole > 0, values.len() > 1),
        Expected::contract(
            "the Entangle counter renders whole over the enemy and updates as it builds",
            (true, true),
        ),
    );
}
