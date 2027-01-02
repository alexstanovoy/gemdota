//! What Windranger shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

fn duel_two() -> Duel {
    let mut duel = Duel::against(HeroId::WINDRUNNER, HeroId::AXE, [400, 0]);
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

fn rope_spans(duel: &Duel, system: &str) -> Vec<f32> {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|effect| effect.root.ends_with(&suffix))
        .filter(|effect| effect.draws.iter().any(|draw| draw.count > 0))
        .map(|effect| {
            let [a, b] = [effect.points[0], effect.points[1]];
            let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
            (dx * dx + dy * dy).sqrt()
        })
        .collect()
}

#[test]
#[ignore = "red: GD-G25-003: Shackleshot rope reaches to the map origin instead of staying between bound targets"]
fn the_ropes_of_a_shackle_stay_with_those_they_bind() {
    let mut duel = duel_two();
    duel.cast("windrunner_shackleshot", Aim::Foe);
    let mut shot_drawn = 0u32;
    let mut spans = Vec::new();
    for tick in 1..=30 {
        duel.ticks(1);
        shot_drawn = shot_drawn.max(exact_drawn(&duel, "windrunner_shackleshot"));
        if tick >= 20 {
            for kind in [
                "windrunner_shackleshot_pair",
                "windrunner_shackleshot_pair_tree",
            ] {
                spans.extend(rope_spans(&duel, kind));
            }
        }
    }
    expect(
        (
            shot_drawn > 0,
            duel.screen.heard("Hero_Windrunner.ShackleshotBind") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Shackleshot flies and binds its targets audibly",
            (true, true, true),
        ),
    );
    expect(
        !spans.is_empty(),
        Expected::contract("a shackle rope is drawn between bound targets", true),
    );
    expect(
        spans.iter().all(|span| *span < 700.0),
        Expected::contract(
            "a shackle reaches 575 units past its target, so its rope stays between the two bound units",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-004: two shackled heroes draw the tree rope instead of windrunner_shackleshot_pair"]
fn two_units_that_are_shackled_together_have_the_bright_rope_of_a_pair() {
    let mut duel = duel_two();
    duel.cast("windrunner_shackleshot", Aim::Foe);
    let (mut shot_drawn, mut pair_drawn) = (0u32, 0u32);
    for _ in 0..45 {
        duel.ticks(1);
        shot_drawn = shot_drawn.max(exact_drawn(&duel, "windrunner_shackleshot"));
        pair_drawn = pair_drawn.max(exact_drawn(&duel, "windrunner_shackleshot_pair"));
    }
    expect(
        (
            shot_drawn > 0,
            duel.screen.heard("Hero_Windrunner.ShackleshotCast") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Shackleshot is cast visibly and audibly",
            (true, true, true),
        ),
    );
    expect(
        (
            pair_drawn > 0,
            duel.screen.heard("Hero_Windrunner.ShackleshotBind") > 0,
        ),
        Expected::contract(
            "two shackled heroes are tied with windrunner_shackleshot_pair and play ShackleshotBind",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-019: a lone Shackleshot target plays no ShackleshotStun sound"]
fn a_lone_target_of_a_shackle_is_seen_and_heard_to_be_held() {
    let mut duel = Duel::against(HeroId::WINDRUNNER, HeroId::AXE, [400, 0]);
    duel.cast("windrunner_shackleshot", Aim::Foe);
    let (mut shot_drawn, mut single_drawn) = (0u32, 0u32);
    for _ in 0..45 {
        duel.ticks(1);
        shot_drawn = shot_drawn.max(exact_drawn(&duel, "windrunner_shackleshot"));
        single_drawn = single_drawn.max(exact_drawn(&duel, "windrunner_shackleshot_single"));
    }
    expect(
        (
            shot_drawn > 0,
            duel.screen.heard("Hero_Windrunner.ShackleshotCast") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Shackleshot is cast visibly and audibly",
            (true, true, true),
        ),
    );
    expect(
        (
            single_drawn > 0,
            duel.screen.heard("Hero_Windrunner.ShackleshotStun") > 0,
        ),
        Expected::contract(
            "a lone Shackleshot target draws windrunner_shackleshot_single and plays ShackleshotStun",
            (true, true),
        ),
    );
}
