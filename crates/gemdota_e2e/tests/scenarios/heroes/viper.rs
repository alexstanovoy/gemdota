//! What Viper shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{AbilityId, AbilitySlot, Cheat, HeroId, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn upgraded_against_axe() -> Duel {
    let mut duel = Duel::against(HeroId::VIPER, HeroId::AXE, [450, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(4);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(4);
    duel.cheat(Cheat::MaxAbilities);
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
fn nethertoxin_and_viper_strike_are_seen_and_heard() {
    let mut duel = upgraded_against_axe();
    let systems = [
        "viper_nethertoxin_proj",
        "viper_nethertoxin",
        "viper_nethertoxin_debuff",
        "viper_viper_strike_warmup",
        "viper_viper_strike_beam",
        "viper_viper_strike_debuff",
    ];
    let mut drawn = [0u32; 6];
    duel.cast("viper_nethertoxin", Aim::Ground([450, 100]));
    for _ in 0..30 {
        duel.ticks(1);
        for (slot, name) in drawn.iter_mut().zip(systems) {
            *slot = (*slot).max(exact_drawn(&duel, name));
        }
    }
    duel.cast("viper_viper_strike", Aim::Foe);
    for _ in 0..30 {
        duel.ticks(1);
        for (slot, name) in drawn.iter_mut().zip(systems) {
            *slot = (*slot).max(exact_drawn(&duel, name));
        }
    }
    duel.expect_heard(&[
        ("Hero_Viper.Nethertoxin.Cast", 1),
        ("hero_viper.viperStrike", 1),
    ]);
    let missing: Vec<&str> = systems
        .into_iter()
        .zip(drawn)
        .filter_map(|(name, count)| (count == 0).then_some(name))
        .collect();
    expect(
        missing,
        Expected::contract(
            "all Nethertoxin and Viper Strike effects draw",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-034: Shard Poison Attack draws no armor-reduction mark over the target"]
fn a_poison_attack_with_a_shard_shows_the_loss_of_armour() {
    let mut duel = upgraded_against_axe();
    let poison_id = AbilityId::from_key("viper_poison_attack").expect("poison attack");
    let slot = duel
        .read(duel.own(), |own| {
            own.abilities.iter().position(|held| held.id == poison_id)
        })
        .expect("poison attack slot");
    duel.screen.order(Action::ToggleAuto(
        AbilitySlot::new(slot as u8).expect("slot"),
    ));
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let (mut attack, mut debuff, mut armor_mark) = (0, 0, 0);
    for _ in 0..60 {
        duel.ticks(1);
        attack = attack.max(exact_drawn(&duel, "viper_poison_attack"));
        debuff = debuff.max(exact_drawn(&duel, "viper_poison_debuff"));
        armor_mark = armor_mark.max(exact_drawn(&duel, "medallion_of_courage"));
    }
    let attack_heard =
        duel.screen.heard("hero_viper.attack") > 0 || duel.screen.heard("Hero_Viper.Attack") > 0;
    expect(
        (
            attack > 0,
            debuff > 0,
            attack_heard,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Poison Attack flies, debuffs, and is heard aloud",
            (true, true, true, true),
        ),
    );
    expect(
        armor_mark > 0,
        Expected::contract(
            "the Shard armor-reduction mark is drawn over the enemy",
            true,
        ),
    );
}
