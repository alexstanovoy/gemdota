//! What Sand King shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, EntityId, HeroId, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

fn against_axe() -> Duel {
    Duel::against(HeroId::SAND_KING, HeroId::AXE, [300, 0])
}

fn mend_foe(duel: &mut Duel) {
    let foe = duel.foe.expect("a foe");
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    if let Some(hp) = CheatHp::new(max_hp) {
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(hp),
        });
        duel.ticks(4);
    }
}

fn changed(before: &[u8], after: &[u8]) -> usize {
    let [before, after] = [before, after].map(|picture| picture.as_chunks::<4>().0);
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| (0..3).any(|channel| a[channel].abs_diff(b[channel]) > 48))
        .count()
}

fn bears(duel: &Duel, unit: EntityId, effect: &str) -> bool {
    duel.read(unit, |seen| {
        seen.effects
            .iter()
            .any(|worn| worn.id.key() == Some(effect))
    })
}

/// A lone enemy stung by Caustic Finale falls with nobody beside it.
fn stung_foe_falls() -> Duel {
    let mut duel = against_axe();
    let foe = duel.foe.expect("a foe");
    let before = duel.screen.picture();
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut struck = false;
    for _ in 0..90 {
        duel.ticks(1);
        if duel.screen.heard("hero_sandking.attack") > 0 {
            struck = true;
            break;
        }
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (struck, diff > 200, duel.screen.peak() > 0.05),
        Expected::contract("Sand King's blow is seen and heard", (true, true, true)),
    );
    let stung = "modifier_sand_king_caustic_finale_orb";
    let mut applied = bears(&duel, foe, stung);
    for _ in 0..10 {
        if applied {
            break;
        }
        duel.ticks(1);
        applied = bears(&duel, foe, stung);
    }
    expect(applied, Expected::contract("the blow stings the foe", true));
    duel.cheat(Cheat::Destroy {
        target: Target::Unit(foe),
    });
    duel
}

#[test]
fn sand_king_spells_draw_their_effects_and_start_their_cast_sounds() {
    let mut duel = against_axe();
    let spells = [
        (
            "sandking_burrowstrike",
            Aim::Ground([250, 0]),
            "sandking_burrowstrike",
            "Ability.SandKing_BurrowStrike",
        ),
        (
            "sandking_sand_storm",
            Aim::Nobody,
            "sandking_sandstorm",
            "Ability.SandKing_SandStorm.start",
        ),
    ];
    for (spell, aim, effect, sound) in spells {
        mend_foe(&mut duel);
        duel.screen.forget();
        let before = duel.screen.picture();
        duel.cast(spell, aim);
        let mut drawn = false;
        for _ in 0..60 {
            duel.ticks(1);
            if duel.screen.drawn(effect) > 0 {
                drawn = true;
                break;
            }
        }
        duel.ticks(8);
        let diff = changed(&before, &duel.screen.picture());
        let heard = duel.screen.heard(sound);
        let aloud = duel.screen.peak() > 0.05;
        expect(
            (spell, drawn, diff > 200, heard > 0, aloud),
            Expected::contract(
                "each spell draws its effect, changes the frame, and sounds aloud",
                (spell, true, true, true, true),
            ),
        );
        duel.ticks(120);
        duel.screen.forget();
    }
}

#[test]
#[ignore = "red: GD-G18-011: a victim of Caustic Finale bursts without a sound"]
fn sand_king_caustic_finale_is_heard_to_burst() {
    let mut duel = stung_foe_falls();
    duel.ticks(12);
    expect(
        duel.screen.heard("Ability.SandKing_CausticFinale") > 0,
        Expected::contract("the Caustic Finale burst is heard", true),
    );
}

#[test]
#[ignore = "red: GD-G18-018: a lone victim of Caustic Finale is not seen to burst"]
fn sand_king_caustic_finale_is_seen_to_burst() {
    let mut duel = stung_foe_falls();
    let mut burst = false;
    for _ in 0..20 {
        duel.ticks(1);
        if duel.screen.drawn("caustic_finale_explode") > 0 {
            burst = true;
            break;
        }
    }
    expect(
        burst,
        Expected::contract(
            "the Caustic Finale burst is drawn at the dying victim",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-014: the sting of Scorpion Strike is not drawn on whom it hits"]
fn sand_king_sting_is_seen_on_whom_it_hits() {
    let mut duel = against_axe();
    let foe = duel.foe.expect("a foe");
    let before = duel.screen.picture();
    duel.cast("sandking_scorpion_strike", Aim::Ground([300, 0]));
    let slowed = "modifier_sand_king_scorpion_strike_slow";
    let mut hit = false;
    for _ in 0..60 {
        duel.ticks(1);
        if bears(&duel, foe, slowed) {
            hit = true;
            break;
        }
    }
    let mut drawn = duel.screen.drawn("sandking_scorpion_strike") > 0;
    for _ in 0..8 {
        duel.ticks(1);
        drawn |= duel.screen.drawn("sandking_scorpion_strike") > 0;
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            hit,
            diff > 200,
            duel.screen.heard("Hero_Sandking.Stinger") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Stinger hits and is heard", (true, true, true, true)),
    );
    expect(
        drawn,
        Expected::contract("the sting effect is drawn on the target", true),
    );
}

#[test]
#[ignore = "red: GD-G18-025: the quakes of Epicenter have no radius"]
fn sand_king_epicenter_quakes_as_far_as_it_reaches() {
    let base_radius = dotaoss_core::ability_data("sandking_epicenter")
        .expect("epicenter script")
        .value("epicenter_radius_base")
        .at(3)
        .int() as f32;
    let mut duel = against_axe();
    let before = duel.screen.picture();
    duel.cast("sandking_epicenter", Aim::Nobody);
    let quake = "sandking_epicenter.vpcf";
    let mut radius = None;
    for _ in 0..120 {
        duel.ticks(1);
        if duel.screen.drawn(quake) > 0 {
            let effects = duel.screen.effects(quake);
            radius = effects.first().map(|fx| fx.points[1][0]);
            break;
        }
    }
    duel.ticks(8);
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Ability.SandKing_Epicenter.spell") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Epicenter is seen and heard", (true, true, true)),
    );
    let reach = radius.expect("the ground quakes");
    expect(
        (reach, base_radius, reach >= base_radius),
        Expected::contract(
            "the Epicenter quake reaches at least its base script radius",
            (reach, base_radius, true),
        ),
    );
}

fn drawn_quake_ids(duel: &Duel) -> Vec<u64> {
    let now = duel
        .screen
        .presenter
        .last_capture_meta()
        .map_or(0, |last| last.game_micros);
    let live = duel
        .screen
        .presenter
        .client()
        .live_effects()
        .filter(|effect| effect.start.at.micros() <= now);
    let snapshots = duel.screen.presenter.effect_snapshots();
    live.zip(snapshots)
        .filter(|(_, fx)| {
            fx.root.contains("sandking_epicenter.vpcf")
                && fx.draws.iter().any(|draw| draw.count > 0)
        })
        .map(|(effect, _)| effect.start.id.get())
        .collect()
}

#[test]
#[ignore = "red: GD-G18-033: an Epicenter that strikes nobody draws no quakes"]
fn sand_king_epicenter_is_seen_where_nobody_stands() {
    let pulses = dotaoss_core::ability_data("sandking_epicenter")
        .expect("epicenter script")
        .value("epicenter_pulses")
        .at(3)
        .int() as usize;
    let mut duel = Duel::alone(HeroId::SAND_KING);
    duel.ticks(150);
    duel.screen.forget();
    let before = duel.screen.picture();
    duel.cast("sandking_epicenter", Aim::Nobody);
    let mut alone_quakes = BTreeSet::new();
    for _ in 0..270 {
        duel.ticks(1);
        alone_quakes.extend(drawn_quake_ids(&duel));
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Ability.SandKing_Epicenter.spell") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Epicenter cast alone is seen and heard", (true, true, true)),
    );
    duel.summon(HeroId::AXE, true, [300, 0]);
    duel.summon(HeroId::AXE, true, [-300, 0]);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.ticks(60);
    duel.screen.forget();
    let before_crowded = duel.screen.picture();
    duel.cast("sandking_epicenter", Aim::Nobody);
    let mut crowded_quakes = BTreeSet::new();
    for _ in 0..270 {
        duel.ticks(1);
        for id in drawn_quake_ids(&duel) {
            if !alone_quakes.contains(&id) {
                crowded_quakes.insert(id);
            }
        }
    }
    let diff_crowded = changed(&before_crowded, &duel.screen.picture());
    expect(
        (
            diff_crowded > 200,
            duel.screen.heard("Ability.SandKing_Epicenter.spell") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Epicenter cast with two enemies is seen and heard",
            (true, true, true),
        ),
    );
    expect(
        (alone_quakes.len(), crowded_quakes.len()),
        Expected::contract(
            "every script pulse draws one quake, whether alone or with two enemies in range",
            (pulses, pulses),
        ),
    );
}
