//! What Warlock shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_testkit::{Expected, expect};

const IMP: &str = "npc_dota_warlock_minor_imp";

fn warlock(upgraded: bool) -> Duel {
    let mut duel = Duel::against(HeroId::WARLOCK, HeroId::AXE, [450, 0]);
    if upgraded {
        for scepter in [false, true] {
            duel.cheat(Cheat::ToggleUpgrade { scepter });
            duel.ticks(2);
        }
        duel.cheat(Cheat::MaxAbilities);
        duel.ticks(20);
        duel.screen.forget();
    }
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

fn has_imp(duel: &Duel) -> bool {
    !duel
        .units(|unit| {
            let called = unit.template.and_then(|template| template.key()) == Some(IMP);
            called.then_some(unit.id)
        })
        .is_empty()
}

#[test]
#[ignore = "red: GD-G24-046: warlock_rain_of_chaos has refused InitFromCpSnapshot and is not drawn whole"]
fn every_spell_of_warlock_is_seen_and_heard() {
    let mut duel = warlock(false);
    let turns = [
        ("warlock_fatal_bonds", Aim::Foe, 20usize),
        ("warlock_shadow_word", Aim::Foe, 30),
        ("warlock_rain_of_chaos", Aim::Ground([300, 60]), 50),
    ];
    let (mut bonds_hit, mut bonds_icon, mut word_debuff, mut staff, mut start, mut golem) =
        (0, 0, 0, 0, 0, 0);
    let mut rain_whole = 0u32;
    for (spell, aim, ticks) in turns {
        duel.cast(spell, aim);
        for _ in 0..ticks {
            duel.ticks(1);
            bonds_hit = bonds_hit.max(exact_drawn(&duel, "warlock_fatal_bonds_hit_parent"));
            bonds_icon = bonds_icon.max(exact_drawn(&duel, "warlock_fatal_bonds_icon"));
            word_debuff = word_debuff.max(exact_drawn(&duel, "warlock_shadow_word_debuff"));
            staff = staff.max(exact_drawn(&duel, "warlock_rain_of_chaos_staff"));
            start = start.max(exact_drawn(&duel, "warlock_rain_of_chaos_start"));
            golem = golem.max(exact_drawn(&duel, "golem_ambient"));
            rain_whole = rain_whole.max(duel.screen.drawn_whole("/warlock_rain_of_chaos.vpcf"));
        }
    }
    duel.expect_heard(&[
        ("Hero_Warlock.FatalBonds", 1),
        ("Hero_Warlock.ShadowWordCastBad", 1),
        ("Hero_Warlock.RainOfChaos_buildup", 1),
        ("Hero_Warlock.RainOfChaos", 1),
    ]);
    expect(
        (
            bonds_hit > 0,
            bonds_icon > 0,
            word_debuff > 0,
            staff > 0,
            start > 0,
            golem > 0,
        ),
        Expected::contract(
            "Warlock's baseline spell and golem effects are drawn",
            (true, true, true, true, true, true),
        ),
    );
    expect(
        rain_whole > 0,
        Expected::contract("warlock_rain_of_chaos itself is drawn whole", true),
    );
}

#[test]
#[ignore = "red: GD-G24-016: Shadow Word on an enemy also draws the ally healing circle"]
fn shadow_word_on_an_enemy_shows_the_curse_alone() {
    let mut duel = warlock(false);
    duel.cast("warlock_shadow_word", Aim::Foe);
    let (mut debuff, mut buff) = (0u32, 0u32);
    for _ in 0..40 {
        duel.ticks(1);
        debuff = debuff.max(exact_drawn(&duel, "warlock_shadow_word_debuff"));
        buff = buff.max(exact_drawn(&duel, "warlock_shadow_word_buff"));
    }
    duel.expect_heard(&[
        ("Hero_Warlock.ShadowWordCastBad", 1),
        ("Hero_Warlock.ShadowWordCastGood", 0),
    ]);
    expect(
        [debuff > 0, buff > 0],
        Expected::contract(
            "Shadow Word on an enemy draws the curse alone, not the blessing",
            [true, false],
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-017: Upheaval on a hero also draws the creep debuff mark"]
fn upheaval_on_a_hero_does_not_show_the_mark_of_creeps() {
    let mut duel = warlock(false);
    duel.cast("warlock_upheaval", Aim::UnderFoe);
    let (mut ground, mut hero_mark, mut creep_mark) = (0u32, 0u32, 0u32);
    for _ in 0..45 {
        duel.ticks(1);
        ground = ground.max(exact_drawn(&duel, "warlock_upheaval"));
        hero_mark = hero_mark.max(exact_drawn(&duel, "warlock_upheaval_debuff"));
        creep_mark = creep_mark.max(exact_drawn(&duel, "warlock_upheaval_debuff_creep"));
    }
    duel.expect_heard(&[("Hero_Warlock.Upheaval", 1)]);
    expect(
        ground > 0,
        Expected::contract("Upheaval draws its ground effect", true),
    );
    expect(
        [hero_mark > 0, creep_mark > 0],
        Expected::contract(
            "Upheaval on a hero draws the hero debuff alone, not the creep mark",
            [true, false],
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-018: a Warlock imp disappears without its burst effect or explosion sound"]
fn an_imp_bursts_as_it_strikes() {
    let mut duel = warlock(true);
    duel.cast("warlock_upheaval", Aim::UnderFoe);
    let mut called = false;
    for _ in 0..150 {
        if has_imp(&duel) {
            called = true;
            break;
        }
        duel.ticks(1);
    }
    expect(
        called,
        Expected::contract("Upheaval with a Shard calls an imp", true),
    );
    let (mut gone, mut burst) = (false, 0u32);
    for _ in 0..90 {
        burst = burst.max(exact_drawn(&duel, "warlock_imp_explode"));
        if !has_imp(&duel) {
            gone = true;
            break;
        }
        duel.ticks(1);
    }
    expect(
        gone,
        Expected::contract("the imp disappears as it strikes", true),
    );
    for _ in 0..2 {
        duel.ticks(1);
        burst = burst.max(exact_drawn(&duel, "warlock_imp_explode"));
    }
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("the match audio is audible", true),
    );
    let heard = duel.screen.heard("Warlock_Imp.Explode");
    expect(
        (burst > 0, heard > 0),
        Expected::contract(
            "an imp bursts visibly and audibly as it strikes",
            (true, true),
        ),
    );
}

#[test]
fn upheaval_with_a_shard_calls_an_imp_out_of_a_flame() {
    let mut duel = warlock(true);
    duel.cast("warlock_upheaval", Aim::UnderFoe);
    let (mut hand_flame, mut imp_flame) = (0u32, 0u32);
    for _ in 0..120 {
        duel.ticks(1);
        hand_flame = hand_flame.max(duel.screen.drawn("warlock_shard_upheaval_hand_cast"));
        imp_flame = imp_flame.max(duel.screen.drawn("warlock_shard_imp_spawn"));
    }
    duel.expect_heard(&[("Hero_Warlock.Upheaval", 1)]);
    expect(
        [hand_flame > 0, imp_flame > 0],
        Expected::contract(
            "Upheaval with a Shard draws both Warlock's hand flame and the imp's spawn flame",
            [true, true],
        ),
    );
}
