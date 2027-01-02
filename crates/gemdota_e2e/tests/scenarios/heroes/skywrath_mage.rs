//! What Skywrath Mage shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, HeroId, Target};
use gemdota_particles::{CpuParticleSim, GameTime, SystemInstance};
use gemdota_testkit::{Expected, expect};

fn against_axe() -> Duel {
    Duel::against(HeroId::SKYWRATH_MAGE, HeroId::AXE, [450, 0])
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

fn stem(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.split('.').next().unwrap_or(file).to_owned()
}

fn has_active_part(system: &SystemInstance, name: &str) -> bool {
    if stem(&system.definition().path) == name && !system.particles().is_empty() {
        return true;
    }
    system
        .children()
        .iter()
        .any(|child| has_active_part(child, name))
}

#[test]
fn skywrath_mage_casts_all_four_spells_with_their_effects_and_sounds() {
    let mut duel = against_axe();
    let spells = [
        (
            "skywrath_mage_arcane_bolt",
            Aim::Foe,
            "skywrath_mage_arcane_bolt",
            "Hero_SkywrathMage.ArcaneBolt.Cast",
        ),
        (
            "skywrath_mage_concussive_shot",
            Aim::Nobody,
            "skywrath_mage_concussive_shot_cast",
            "Hero_SkywrathMage.ConcussiveShot.Cast",
        ),
        (
            "skywrath_mage_ancient_seal",
            Aim::Foe,
            "skywrath_mage_ancient_seal_debuff",
            "Hero_SkywrathMage.AncientSeal.Target",
        ),
        (
            "skywrath_mage_mystic_flare",
            Aim::UnderFoe,
            "skywrath_mage_mystic_flare_ambient",
            "Hero_SkywrathMage.MysticFlare.Cast",
        ),
    ];
    for (spell, aim, effect, sound) in spells {
        mend_foe(&mut duel);
        duel.screen.forget();
        duel.cast(spell, aim);
        let (mut seen, mut heard) = (false, false);
        for _ in 0..60 {
            duel.ticks(1);
            seen |= duel.screen.drawn(effect) > 0;
            heard |= duel.screen.heard(sound) > 0;
            if seen && heard {
                break;
            }
        }
        duel.ticks(4);
        expect(
            (spell, seen, heard, duel.screen.peak() > 0.05),
            Expected::contract(
                "each Skywrath Mage spell is drawn and heard aloud",
                (spell, true, true, true),
            ),
        );
        duel.ticks(75);
    }
}

#[test]
#[ignore = "red: GD-G20-009: Mystic Flare neither lights up nor sounds on each blow against its victim"]
fn mystic_flare_lights_and_sounds_on_whom_it_burns() {
    let data =
        dotaoss_core::ability_data("skywrath_mage_mystic_flare").expect("mystic flare script");
    let duration_ticks = data.value("duration").at(3).secs().ticks() as usize;
    let interval_ticks = data.value("damage_interval").at(3).secs().ticks() as usize;
    let expected_blows = duration_ticks / interval_ticks;
    let mut duel = against_axe();
    let foe = duel.foe.expect("a foe");
    let before_hp = duel.read(foe, |unit| unit.hp);
    duel.cast("skywrath_mage_mystic_flare", Aim::UnderFoe);
    let mut cast_heard = false;
    for _ in 0..30 {
        duel.ticks(1);
        if duel.screen.heard("Hero_SkywrathMage.MysticFlare.Cast") > 0 {
            cast_heard = true;
            break;
        }
    }
    let mut glows = false;
    for _ in 0..duration_ticks + 10 {
        duel.ticks(1);
        glows |= duel.screen.drawn("skywrath_mage_mystic_flare_hit_ambient") > 0;
    }
    let burnt = before_hp - duel.read(foe, |unit| unit.hp);
    expect(
        (cast_heard, burnt > 200, duel.screen.peak() > 0.05),
        Expected::contract(
            "Mystic Flare casts aloud and burns the foe",
            (true, true, true),
        ),
    );
    let target_sounds = duel.screen.heard("Hero_SkywrathMage.MysticFlare.Target");
    expect(
        (glows, target_sounds),
        Expected::contract(
            "Mystic Flare lights up and sounds at each blow on the victim",
            (true, expected_blows),
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-020: the beams of Mystic Flare strike once and never repeat"]
fn a_mystic_flare_strikes_again_and_again() {
    let data =
        dotaoss_core::ability_data("skywrath_mage_mystic_flare").expect("mystic flare script");
    let duration_ticks = i64::from(data.value("duration").at(3).secs().ticks());
    let interval_ticks = i64::from(data.value("damage_interval").at(3).secs().ticks());
    let intervals = duration_ticks / interval_ticks;
    let mut duel = against_axe();
    duel.cast("skywrath_mage_mystic_flare", Aim::UnderFoe);
    let mut seen = false;
    for _ in 0..30 {
        duel.ticks(1);
        if duel.screen.drawn("skywrath_mage_mystic_flare_ambient") > 0 {
            seen = true;
            break;
        }
    }
    duel.ticks(30);
    expect(
        seen,
        Expected::contract("Mystic Flare ambient is drawn", true),
    );
    duel.expect_heard(&[("Hero_SkywrathMage.MysticFlare.Cast", 1)]);
    let mut struck = Vec::new();
    for effect in duel
        .screen
        .presenter
        .client()
        .live_effects()
        .filter(|effect| stem(&effect.tree.definition.path) == "skywrath_mage_mystic_flare_ambient")
    {
        let mut replay =
            CpuParticleSim::new(effect.tree.definition.clone(), effect.start, &effect.points);
        for frame in 1..=duration_ticks {
            let to = GameTime(effect.start.at.micros() + frame * 33_333);
            replay.advance(to, &effect.points).expect("time goes on");
            if has_active_part(replay.root(), "skywrath_mage_mystic_flare_beam") {
                struck.push(frame);
            }
        }
    }
    let quiet_intervals: Vec<i64> = (0..intervals)
        .filter(|&slot| {
            let start = slot * interval_ticks + 1;
            let end = (slot + 1) * interval_ticks;
            !struck.iter().any(|&frame| (start..=end).contains(&frame))
        })
        .collect();
    expect(
        quiet_intervals,
        Expected::contract(
            "Mystic Flare draws a beam in every damage interval across its two-second duration",
            Vec::<i64>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-022: a Concussive Shot that finds nobody casts and sounds as if it found a target"]
fn a_concussive_shot_that_finds_nobody_fails_in_silence() {
    let mut duel = Duel::alone(HeroId::SKYWRATH_MAGE);
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("skywrath_mage_concussive_shot", Aim::Nobody);
    let (mut cast_drawn, mut failure_drawn) = (false, false);
    for _ in 0..8 {
        duel.ticks(1);
        cast_drawn |= duel.screen.drawn("skywrath_mage_concussive_shot_cast") > 0;
        failure_drawn |= duel.screen.drawn("skywrath_mage_concussive_shot_failure") > 0;
    }
    let heard = duel.screen.heard("Hero_SkywrathMage.ConcussiveShot.Cast");
    expect(
        (cast_drawn, failure_drawn, heard),
        Expected::contract(
            "a targetless Concussive Shot draws its failure bolts in silence",
            (false, true, 0),
        ),
    );
}
