//! What Zeus shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

fn exact_drawn(duel: &Duel, system: &str) -> u32 {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|effect| effect.root.ends_with(&suffix))
        .flat_map(|effect| effect.draws)
        .map(|draw| draw.count)
        .sum()
}

#[test]
#[ignore = "red: GD-G25-011: Nimbus cloud bolts draw no zeus_cloud_strike and play no cloud bolt sound"]
fn the_bolts_of_a_cloud_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::ZEUS, HeroId::AXE, [400, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("zuus_cloud", Aim::Ground([350, 50]));
    let (mut cloud, mut strike) = (0u32, 0u32);
    for _ in 0..150 {
        duel.ticks(1);
        cloud = cloud.max(exact_drawn(&duel, "zeus_cloud"));
        strike = strike.max(exact_drawn(&duel, "zeus_cloud_strike"));
    }
    expect(
        (
            cloud > 0,
            duel.screen.heard("Hero_Zuus.Cloud.Cast") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Nimbus cloud appears visibly and audibly",
            (true, true, true),
        ),
    );
    expect(
        (
            strike > 0,
            duel.screen.heard("Hero_Zuus.LightningBolt.Cloud") > 0,
        ),
        Expected::contract(
            "Nimbus cloud bolts draw zeus_cloud_strike and play Hero_Zuus.LightningBolt.Cloud",
            (true, true),
        ),
    );
}
