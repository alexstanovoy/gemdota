//! What Morphling shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, UnitView};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

fn apart(point: [f32; 3], unit: &UnitView) -> f32 {
    let dx = point[0] - unit.pos.x.to_f32();
    let dy = point[1] - unit.pos.y.to_f32();
    (dx * dx + dy * dy).sqrt()
}

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

#[test]
#[ignore = "red: GD-G14-012: Adaptive Strike splash is placed on Morphling instead of the struck target"]
fn adaptive_strike_is_heard_cast_and_splashes_over_its_target() {
    let mut duel = Duel::against(HeroId::MORPHLING, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("a foe");
    let enemy = duel.read(foe, |unit| unit.clone());
    duel.cast("morphling_adaptive_strike_agi", Aim::Foe);
    let mut splash: Option<EffectSnapshot> = None;
    let mut splash_whole = 0;
    for _ in 0..25 {
        duel.ticks(1);
        splash_whole = splash_whole.max(duel.screen.drawn_whole("/morphling_adaptive_strike.vpcf"));
        if let Some(fx) = duel
            .screen
            .effects("/morphling_adaptive_strike.vpcf")
            .into_iter()
            .find(|fx| drawn(fx) > 0)
        {
            splash = Some(fx);
        }
    }
    duel.expect_heard(&[("Hero_Morphling.AdaptiveStrikeAgi.Cast", 1)]);
    expect(
        splash_whole > 0,
        Expected::contract("Adaptive Strike splash renders whole", true),
    );
    let points = splash.expect("Adaptive Strike splash is drawn").points;
    let on_target = points.iter().any(|point| apart(*point, &enemy) < 150.0);
    expect(
        (points, on_target),
        Expected::contract(
            "Adaptive Strike splashes over the struck target",
            (points, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-006: Adaptive Strike target impact sound is missing"]
fn adaptive_strike_is_heard_where_its_splash_is_seen() {
    let mut duel = Duel::against(HeroId::MORPHLING, HeroId::AXE, [350, 0]);
    duel.cast("morphling_adaptive_strike_agi", Aim::Foe);
    let mut seen: BTreeMap<i64, u32> = BTreeMap::new();
    let mut splash_whole = 0;
    for _ in 0..30 {
        duel.ticks(1);
        splash_whole = splash_whole.max(duel.screen.drawn_whole("/morphling_adaptive_strike.vpcf"));
        for effect in duel.screen.effects("/morphling_adaptive_strike.vpcf") {
            let entry = seen.entry(effect.started_micros).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
    }
    let splashes = seen.values().filter(|&&count| count > 0).count();
    expect(
        (splashes, splash_whole > 0),
        Expected::contract("one Adaptive Strike splash renders whole", (1, true)),
    );
    duel.expect_heard(&[
        ("Hero_Morphling.AdaptiveStrikeAgi.Cast", 1),
        ("Hero_Morphling.AdaptiveStrikeAgi.Target", 1),
    ]);
}

#[test]
#[ignore = "red: GD-G14-008: Waveform missile is not projected so its wave is never drawn"]
fn waveform_is_heard_and_its_wave_is_seen() {
    let mut duel = Duel::alone(HeroId::MORPHLING);
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("morphling_waveform", Aim::Ground([-700, 0]));
    let mut seen: BTreeMap<(i64, usize), u32> = BTreeMap::new();
    let mut wave_whole = 0;
    for _ in 0..30 {
        duel.ticks(1);
        wave_whole = wave_whole.max(duel.screen.drawn_whole("/morphling_waveform.vpcf"));
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects("/morphling_waveform.vpcf") {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let entry = seen.entry((effect.started_micros, *turn)).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
    }
    let waves = seen.values().filter(|&&count| count > 0).count();
    duel.expect_heard(&[("Hero_Morphling.Waveform", 1)]);
    expect(
        (waves, wave_whole > 0),
        Expected::contract("one Waveform wave effect renders whole", (1, true)),
    );
}
