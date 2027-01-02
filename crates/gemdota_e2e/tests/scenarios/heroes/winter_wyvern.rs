//! What Winter Wyvern shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

fn duel_two() -> Duel {
    let mut duel = Duel::against(HeroId::WINTER_WYVERN, HeroId::AXE, [400, 0]);
    duel.summon(HeroId::LION, true, [620, 60]);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.ticks(20);
    duel.screen.forget();
    duel
}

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
fn a_curse_of_the_wyvern_is_seen_and_heard_on_all_whom_it_takes() {
    let mut duel = duel_two();
    duel.cast("winter_wyvern_winters_curse", Aim::Foe);
    let names = [
        "wyvern_winters_curse_start",
        "wyvern_winters_curse_ground",
        "wyvern_winters_curse",
        "wyvern_winters_curse_overhead",
        "wyvern_winters_curse_buff",
    ];
    let mut drawn = [0u32; 5];
    for _ in 0..45 {
        duel.ticks(1);
        for (slot, name) in drawn.iter_mut().zip(names) {
            *slot = (*slot).max(exact_drawn(&duel, name));
        }
    }
    let missing_effects: Vec<_> = names
        .into_iter()
        .zip(drawn)
        .filter_map(|(name, count)| (count == 0).then_some(name))
        .collect();
    let events = [
        "Hero_Winter_Wyvern.WintersCurse.Cast",
        "Hero_Winter_Wyvern.WintersCurse.Target",
    ];
    let missing_sounds: Vec<_> = events
        .into_iter()
        .filter(|event| duel.screen.heard(event) == 0)
        .collect();
    expect(
        (duel.screen.peak() > 0.05, missing_effects, missing_sounds),
        Expected::contract(
            "Winter's Curse draws all five effects and plays both Cast and Target sounds",
            (true, Vec::new(), Vec::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-005: Splinter Blast secondary splinters draw no wyvern_splinter_blast and play no Splinter sound"]
fn a_splinter_blast_flies_as_a_ball_and_bursts_into_splinters() {
    let mut duel = duel_two();
    duel.cast("winter_wyvern_splinter_blast", Aim::Foe);
    let (mut ball, mut splinters) = (0u32, 0u32);
    for _ in 0..60 {
        duel.ticks(1);
        ball = ball.max(exact_drawn(&duel, "wyvern_splinter"));
        splinters = splinters.max(exact_drawn(&duel, "wyvern_splinter_blast"));
    }
    expect(
        (
            ball > 0,
            duel.screen.heard("Hero_Winter_Wyvern.SplinterBlast.Cast") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Splinter Blast launches its ball visibly and audibly",
            (true, true, true),
        ),
    );
    let missing_effects: Vec<_> = [
        ("wyvern_splinter_blast", splinters),
        ("wyvern_splinter", ball),
    ]
    .into_iter()
    .filter_map(|(name, count)| (count == 0).then_some(name))
    .collect();
    let missing_sounds: Vec<_> = [
        "Hero_Winter_Wyvern.SplinterBlast.Target",
        "Hero_Winter_Wyvern.SplinterBlast.Splinter",
    ]
    .into_iter()
    .filter(|event| duel.screen.heard(event) == 0)
    .collect();
    expect(
        (missing_effects, missing_sounds),
        Expected::contract(
            "Splinter Blast bursts into wyvern_splinter_blast splinters with Target and Splinter sounds",
            (Vec::new(), Vec::new()),
        ),
    );
}
