//! What Pugna shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{AbilityId, AbilitySlot, Cheat, EntityId, HeroId, Inflictor, Target};
use gemdota_engine::api::{Action, Input};
use gemdota_testkit::{Expected, expect};

fn against_axe() -> Duel {
    Duel::against(HeroId::PUGNA, HeroId::AXE, [350, 0])
}

fn select(duel: &mut Duel, unit: EntityId) {
    let now = at(duel.screen.now);
    let stamp = duel
        .screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("a match is on")
        .presented();
    duel.screen
        .presenter
        .input(now, Input::Select(stamp, unit))
        .expect("select a unit");
    duel.ticks(2);
}

fn refusal(duel: &mut Duel, action: Action) -> Option<String> {
    let now = at(duel.screen.now);
    let stamp = duel
        .screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("a match is on")
        .presented();
    duel.screen
        .presenter
        .input(now, Input::Play(stamp, action))
        .err()
        .map(|error| format!("{error:?}"))
}

fn ability_slot(duel: &Duel, unit: EntityId, key: &str) -> AbilitySlot {
    let ability = AbilityId::from_key(key).expect("a stock ability");
    let index = duel
        .read(unit, |seen| {
            seen.abilities.iter().position(|held| held.id == ability)
        })
        .expect("an ability that is known");
    AbilitySlot::new(index as u8).expect("a valid ability slot")
}

fn nether_ward(duel: &Duel) -> EntityId {
    let by = Some(Inflictor::Ability(AbilityId::NETHER_WARD));
    let wards = duel.units(|unit| (unit.summoned_by == by).then_some(unit.id));
    *wards.first().expect("the ward stands")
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
fn pugna_life_drain_is_heard_and_drawn() {
    let mut duel = against_axe();
    let before = duel.screen.picture();
    duel.cast("pugna_life_drain", Aim::Foe);
    let mut drawn = 0;
    for _ in 0..24 {
        duel.ticks(1);
        drawn = drawn.max(exact_drawn(&duel, "pugna_life_drain"));
    }
    let after = duel.screen.picture();
    let heard = duel.screen.heard("Hero_Pugna.LifeDrain.Loop");
    let aloud = duel.screen.peak() > 0.05;
    expect(
        (drawn > 0, heard > 0, aloud, before != after),
        Expected::contract("Life Drain is seen and heard", (true, true, true, true)),
    );
}

#[test]
#[ignore = "red: GD-G17-007: a Nether Ward strikes whoever casts without a sound"]
fn pugna_nether_ward_is_heard_as_it_strikes_a_caster() {
    let mut duel = against_axe();
    duel.cast("pugna_nether_ward", Aim::Ground([200, 100]));
    duel.ticks(45);
    // It strikes as hard as the spell costs, and one that costs nothing not at all.
    duel.cheat(Cheat::Wtf { on: false });
    duel.ticks(12);
    let foe = duel.foe.expect("a foe");
    let own = duel.own();
    let call = ability_slot(&duel, foe, "axe_berserkers_call");
    select(&mut duel, foe);
    duel.screen.order(Action::Cast(call, Target::None));
    duel.ticks(1);
    select(&mut duel, own);
    let (mut ambient, mut attack) = (0, 0);
    for _ in 0..45 {
        duel.ticks(1);
        ambient = ambient.max(exact_drawn(&duel, "pugna_ward_ambient"));
        attack = attack.max(exact_drawn(&duel, "pugna_ward_attack_medium"));
    }
    expect(
        (ambient > 0, attack > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "the ward stands, strikes, and sounds are played",
            (true, true, true),
        ),
    );
    let sounds = [
        "Hero_Pugna.NetherWard",
        "Hero_Pugna.NetherWard.Attack",
        "Hero_Pugna.NetherWard.Target",
    ];
    let missing: Vec<&str> = sounds
        .into_iter()
        .filter(|event| duel.screen.heard(event) == 0)
        .collect();
    expect(
        missing,
        Expected::contract("all Nether Ward sounds are heard", Vec::<&str>::new()),
    );
}

#[test]
#[ignore = "red: GD-G17-021: a charge of Oblivion Savant is spent without a sound"]
fn pugna_is_heard_as_he_spends_a_charge_of_oblivion_savant() {
    let mut duel = against_axe();
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(12);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(12);
    duel.cheat(Cheat::Wtf { on: false });
    duel.ticks(12);
    duel.screen.forget();
    let mut pre = 0;
    for _ in 0..2 {
        duel.cast("pugna_nether_blast", Aim::UnderFoe);
        for _ in 0..30 {
            duel.ticks(1);
            pre = pre.max(exact_drawn(&duel, "pugna_netherblast_pre"));
        }
    }
    let blasts = duel.screen.heard("Hero_Pugna.NetherBlastPreCast");
    expect(
        (blasts, pre > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "he casts Nether Blast twice in a row, seen and heard",
            (2, true, true),
        ),
    );
    let missing: Vec<&str> = ["Hero_Pugna.Oblivion.Charge"]
        .into_iter()
        .filter(|event| duel.screen.heard(event) == 0)
        .collect();
    expect(
        missing,
        Expected::contract("spending a charge is heard", Vec::<&str>::new()),
    );
}

#[test]
#[ignore = "red: GD-G17-029: the client refuses a Life Drain on one's own Nether Ward"]
fn pugna_drains_an_enemy_through_his_ward_with_a_beam_to_it() {
    let mut duel = against_axe();
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(12);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(12);
    duel.cast("pugna_nether_ward", Aim::Ground([-300, -200]));
    duel.ticks(30);
    let foe = duel.foe.expect("a foe");
    let before = duel.read(foe, |unit| unit.hp);
    duel.screen.forget();
    let ward = nether_ward(&duel);
    let drain = ability_slot(&duel, duel.own(), "pugna_life_drain");
    let refused = refusal(&mut duel, Action::Cast(drain, Target::Unit(ward)));
    let mut beam = 0;
    for _ in 0..60 {
        duel.ticks(1);
        beam = beam.max(exact_drawn(&duel, "pugna_shard_life_drain"));
    }
    expect(
        refused,
        Expected::contract("the Shard lets him drain through his ward", None),
    );
    let heard = duel.screen.heard("Hero_Pugna.LifeDrain.Loop");
    let drained = duel.read(foe, |unit| unit.hp) < before;
    expect(
        (duel.screen.peak() > 0.05, heard > 0, drained, beam > 0),
        Expected::contract(
            "the drain is heard, drains the enemy, and draws its beam",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-030: the client refuses a Decrepify on one's own Nether Ward"]
fn pugna_is_seen_and_heard_to_decrepify_his_own_ward() {
    let mut duel = against_axe();
    duel.cast("pugna_nether_ward", Aim::Ground([-300, -200]));
    duel.ticks(30);
    duel.screen.forget();
    let ward = nether_ward(&duel);
    let decrepify = ability_slot(&duel, duel.own(), "pugna_decrepify");
    let refused = refusal(&mut duel, Action::Cast(decrepify, Target::Unit(ward)));
    let mut drawn = 0;
    for _ in 0..30 {
        duel.ticks(1);
        drawn = drawn.max(exact_drawn(&duel, "pugna_decrepify"));
    }
    expect(
        refused,
        Expected::contract("the match lets him protect his ward so", None),
    );
    let heard = duel.screen.heard("Hero_Pugna.Decrepify");
    expect(
        (duel.screen.peak() > 0.05, heard, drawn > 0),
        Expected::contract("Decrepify on the ward is seen and heard", (true, 1, true)),
    );
}
