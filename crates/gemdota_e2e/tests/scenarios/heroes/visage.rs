//! What Visage shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{AbilityId, AbilitySlot, EntityId, HeroId, Target};
use gemdota_engine::api::{Action, Input, InstanceKey};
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

#[test]
fn grave_chill_and_soul_assumption_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::VISAGE, HeroId::AXE, [450, 0]);
    let systems = [
        "visage_grave_chill_cast_beams",
        "visage_grave_chill_tgt",
        "visage_grave_chill_caster",
        "visage_soul_assumption_beams",
    ];
    let mut drawn = [0u32; 4];
    for spell in ["visage_grave_chill", "visage_soul_assumption"] {
        duel.cast(spell, Aim::Foe);
        for _ in 0..27 {
            duel.ticks(1);
            for (slot, name) in drawn.iter_mut().zip(systems) {
                *slot = (*slot).max(exact_drawn(&duel, name));
            }
        }
    }
    duel.expect_heard(&[
        ("Hero_Visage.GraveChill.Cast", 1),
        ("Hero_Visage.GraveChill.Target", 1),
        ("Hero_Visage.SoulAssumption.Cast", 1),
        ("Hero_Visage.SoulAssumption.Target", 1),
    ]);
    let missing: Vec<&str> = systems
        .into_iter()
        .zip(drawn)
        .filter_map(|(name, count)| (count == 0).then_some(name))
        .collect();
    expect(
        missing,
        Expected::contract(
            "Grave Chill and Soul Assumption draw all expected effects",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G23-016: the eyes of Visage's Familiars do not glow with their charge"]
fn the_eyes_of_familiars_glow_with_their_charge() {
    let mut duel = Duel::against(HeroId::VISAGE, HeroId::AXE, [700, 0]);
    duel.cast("visage_summon_familiars", Aim::Nobody);
    let mut eyes = 0;
    for _ in 0..60 {
        duel.ticks(1);
        eyes = eyes.max(duel.screen.drawn("familiar_dmg_charge_eye"));
    }
    duel.expect_heard(&[("Hero_Visage.SummonFamiliars.Cast", 1)]);
    let familiars = duel.units(|unit| {
        unit.template
            .and_then(|template| template.key())
            .is_some_and(|key| key.starts_with("npc_dota_visage_familiar"))
            .then_some(unit.id)
    });
    let all_drawn = !familiars.is_empty()
        && familiars.iter().all(|unit| {
            duel.screen.presenter.body_of(InstanceKey {
                slot: unit.index(),
                generation: unit.generation(),
            })[0]
        });
    expect(
        all_drawn,
        Expected::contract("summoned Familiars are drawn", true),
    );
    expect(
        eyes > 0,
        Expected::contract("Familiar eyes glow with their damage charge", true),
    );
}

#[test]
#[ignore = "red: GD-G24-009: Soul Assumption with zero souls throws the six-soul bolt instead of the plain bolt"]
fn soul_assumption_without_a_soul_throws_the_plain_bolt() {
    // Out of attack range so Visage gathers zero souls.
    let mut duel = Duel::against(HeroId::VISAGE, HeroId::AXE, [950, 0]);
    duel.cast("visage_soul_assumption", Aim::Foe);
    let (mut plain, mut full) = (0, 0);
    for _ in 0..18 {
        duel.ticks(1);
        plain = plain.max(exact_drawn(&duel, "visage_soul_assumption_bolt"));
        full = full.max(exact_drawn(&duel, "visage_soul_assumption_bolt6"));
    }
    duel.expect_heard(&[("Hero_Visage.SoulAssumption.Cast", 1)]);
    expect(
        (plain > 0, full > 0),
        Expected::contract(
            "zero-soul Soul Assumption throws the plain bolt alone",
            (true, false),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-010: Visage does not show his Soul Assumption charge count overhead"]
fn visage_shows_over_his_head_how_many_souls_he_has() {
    let mut duel = Duel::against(HeroId::VISAGE, HeroId::AXE, [450, 0]);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    duel.ticks(60);
    duel.screen.forget();
    duel.cast("visage_grave_chill", Aim::Foe);
    let (mut overhead, mut counter) = (0, 0);
    for _ in 0..20 {
        duel.ticks(1);
        overhead = overhead.max(exact_drawn(&duel, "visage_soul_overhead"));
        counter = counter.max(exact_drawn(&duel, "visage_soul_counter"));
    }
    duel.expect_heard(&[("Hero_Visage.GraveChill.Cast", 1)]);
    expect(
        (overhead > 0, counter > 0),
        Expected::contract(
            "Visage draws both the overhead soul counter and wing glow",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-035: a Familiar drops into Stone Form without its cast sound"]
fn a_familiar_is_heard_as_it_turns_to_stone() {
    let mut duel = Duel::alone(HeroId::VISAGE);
    duel.ticks(20);
    duel.cast("visage_summon_familiars", Aim::Nobody);
    duel.ticks(30);
    let familiar = duel
        .units(|unit| {
            (unit.template.and_then(|template| template.key()) == Some("npc_dota_visage_familiar3"))
                .then_some(unit.id)
        })
        .into_iter()
        .next()
        .expect("a Familiar stands by");
    let stone_form = AbilityId::from_key("visage_summon_familiars_stone_form").expect("stone form");
    let slot = duel
        .read(familiar, |unit| {
            unit.abilities.iter().position(|held| held.id == stone_form)
        })
        .expect("Stone Form slot");
    duel.screen.forget();
    select(&mut duel, familiar);
    duel.screen.order(Action::Cast(
        AbilitySlot::new(slot as u8).expect("slot"),
        Target::None,
    ));
    let mut drawn = 0;
    for _ in 0..30 {
        duel.ticks(1);
        drawn = drawn.max(exact_drawn(&duel, "visage_stone_form"));
    }
    expect(
        drawn > 0,
        Expected::contract("Stone Form impact is drawn", true),
    );
    expect(
        (
            duel.screen.heard("Visage_Familar.StoneForm.Cast"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Familiar Stone Form cast is heard aloud once", (1, true)),
    );
}
