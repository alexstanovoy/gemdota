//! What Queen of Pain shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

fn against_axe() -> Duel {
    Duel::against(HeroId::QUEEN_OF_PAIN, HeroId::AXE, [350, 0])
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
fn queen_of_pain_scream_is_heard_and_drawn() {
    let mut duel = against_axe();
    let before = duel.screen.picture();
    duel.cast("queenofpain_scream_of_pain", Aim::Nobody);
    let mut drawn = 0;
    for _ in 0..24 {
        duel.ticks(1);
        drawn = drawn.max(exact_drawn(&duel, "queen_scream_of_pain_owner"));
    }
    let after = duel.screen.picture();
    duel.expect_heard(&[("Hero_QueenOfPain.ScreamOfPain", 1)]);
    expect(
        (drawn > 0, before != after),
        Expected::contract(
            "Scream of Pain is drawn and changes the screen",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-002: Blink without the Shard draws both shockwaves of the Shard"]
fn queen_of_pain_blinks_without_the_shockwaves_of_the_shard() {
    let mut duel = against_axe();
    duel.cast("queenofpain_blink", Aim::Ground([-300, -200]));
    let (mut start, mut shard_start, mut shard_end) = (0, 0, 0);
    for _ in 0..40 {
        duel.ticks(1);
        start = start.max(exact_drawn(&duel, "queen_blink_start"));
        shard_start = shard_start.max(exact_drawn(&duel, "queen_blink_shard_start"));
        shard_end = shard_end.max(exact_drawn(&duel, "queen_blink_shard_end"));
    }
    duel.expect_heard(&[
        ("Hero_QueenOfPain.Blink_in", 1),
        ("Hero_QueenOfPain.Blink_out", 1),
        ("Hero_QueenOfPain.Blink_out.Shard", 0),
    ]);
    expect(start > 0, Expected::contract("she leaves in a burst", true));
    expect(
        [shard_start, shard_end],
        Expected::contract("no Shard shockwaves without the Shard", [0, 0]),
    );
}

#[test]
#[ignore = "red: GD-G17-019: a hero under Shadow Strike wears the creep effect as well"]
fn queen_of_pain_shadow_strike_hangs_one_effect_on_a_hero() {
    let mut duel = against_axe();
    duel.cast("queenofpain_shadow_strike", Aim::Foe);
    let (mut hero_debuff, mut creep_debuff) = (0, 0);
    for _ in 0..60 {
        duel.ticks(1);
        hero_debuff = hero_debuff.max(exact_drawn(&duel, "queen_shadow_strike_debuff"));
        creep_debuff = creep_debuff.max(exact_drawn(&duel, "queen_shadow_strike_debuff_creep"));
    }
    duel.expect_heard(&[("Hero_QueenOfPain.ShadowStrike", 1)]);
    expect(
        hero_debuff > 0,
        Expected::contract("the hero debuff is drawn", true),
    );
    expect(
        creep_debuff,
        Expected::contract("the creep debuff is not drawn on a hero", 0),
    );
}

#[test]
#[ignore = "red: GD-G17-042: the scream torn from a victim by Scepter Shadow Strike is silent"]
fn queen_of_pain_makes_a_victim_scream_with_the_scepter() {
    let mut duel = against_axe();
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(12);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(12);
    duel.summon(HeroId::LION, true, [350, 200]);
    duel.ticks(12);
    duel.cast("queenofpain_shadow_strike", Aim::UnderFoe);
    duel.ticks(60);
    duel.screen.forget();
    duel.cast("queenofpain_shadow_strike", Aim::UnderFoe);
    let mut scream = 0;
    for _ in 0..60 {
        duel.ticks(1);
        scream = scream.max(exact_drawn(&duel, "queen_scream_of_pain"));
    }
    duel.expect_heard(&[("Hero_QueenOfPain.ShadowStrike", 1)]);
    expect(scream > 0, Expected::contract("the scream is drawn", true));
    let missing: Vec<&str> = ["Hero_QueenOfPain.ScreamOfPain"]
        .into_iter()
        .filter(|event| duel.screen.heard(event) == 0)
        .collect();
    expect(
        missing,
        Expected::contract("the victim's scream is heard", Vec::<&str>::new()),
    );
}
