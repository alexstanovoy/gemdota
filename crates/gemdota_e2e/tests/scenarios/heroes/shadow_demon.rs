//! What Shadow Demon shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

fn against_pudge() -> Duel {
    Duel::against(HeroId::SHADOW_DEMON, HeroId::PUDGE, [400, 0])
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
#[ignore = "red: GD-G19-031: Demonic Purge ends without its finale burst"]
fn a_demonic_purge_ends_in_a_burst() {
    let mut duel = against_pudge();
    duel.cast("shadow_demon_demonic_purge", Aim::Foe);
    let mut purge = 0;
    let mut finale_tick = None;
    for _ in 0..250 {
        duel.ticks(1);
        purge = purge.max(exact_drawn(&duel, "shadow_demon_demonic_purge"));
        if finale_tick.is_none() && exact_drawn(&duel, "shadow_demon_demonic_purge_finale") > 0 {
            finale_tick = Some(duel.screen.tick());
        }
    }
    let ended = duel.screen.heard_at("Hero_ShadowDemon.DemonicPurge.Damage");
    expect(
        (purge > 0, duel.screen.peak() > 0.05, ended.len()),
        Expected::contract(
            "Demonic Purge is drawn and strikes aloud at its end",
            (true, true, 1),
        ),
    );
    let on_time = finale_tick.is_some_and(|tick| tick.abs_diff(ended[0]) <= 2);
    expect(
        (finale_tick, ended[0], on_time),
        Expected::contract(
            "the finale burst draws on the tick of DemonicPurge.Damage",
            (finale_tick, ended[0], true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G19-032: four stacks of Shadow Poison show no overhead mark"]
fn four_shadow_poisons_are_seen_on_their_bearer() {
    let mut duel = against_pudge();
    let (mut stack_ui, mut early_mark, mut four_mark) = (0, 0, 0);
    for cast in 0..5 {
        duel.cast("shadow_demon_shadow_poison", Aim::UnderFoe);
        for _ in 0..25 {
            duel.ticks(1);
            stack_ui = stack_ui.max(exact_drawn(&duel, "shadow_demon_shadow_poison_stackui"));
            let mark = exact_drawn(&duel, "shadow_demon_shadow_poison_4stack");
            if cast < 3 {
                early_mark = early_mark.max(mark);
            } else {
                four_mark = four_mark.max(mark);
            }
        }
    }
    expect(
        (stack_ui > 0, duel.screen.peak() > 0.05, early_mark),
        Expected::contract(
            "stack counter draws aloud and three poisons show no four-stack mark",
            (true, true, 0),
        ),
    );
    expect(
        four_mark > 0,
        Expected::contract("four stacks of Shadow Poison draw the mark", true),
    );
}
