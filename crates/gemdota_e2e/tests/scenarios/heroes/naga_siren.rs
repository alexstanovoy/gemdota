//! What Naga Siren shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Target};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

#[test]
#[ignore = "red: GD-G14-014: General.Illusion.Create sound is not played when illusions appear"]
fn an_illusion_is_heard_as_it_is_seen_to_appear() {
    let mut duel = Duel::alone(HeroId::NAGA_SIREN);
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("naga_siren_mirror_image", Aim::Nobody);
    let mut flashes: BTreeMap<(i64, usize), u32> = BTreeMap::new();
    let mut flash_whole = 0;
    for _ in 0..40 {
        duel.ticks(1);
        flash_whole = flash_whole.max(duel.screen.drawn_whole("/illusion_created.vpcf"));
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects("/illusion_created.vpcf") {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let entry = flashes.entry((effect.started_micros, *turn)).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
    }
    let illusions = duel
        .units(|unit| (unit.is_illusion && unit.hp > 0).then_some(unit.id))
        .len();
    let flash_count = flashes.values().filter(|&&count| count > 0).count();
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("Mirror Image is heard aloud", true),
    );
    expect(
        (illusions > 0, flash_count > 0, flash_whole > 0),
        Expected::contract(
            "illusions and their creation flashes render whole",
            (true, true, true),
        ),
    );
    expect(
        duel.screen.heard("General.Illusion.Create"),
        Expected::contract(
            "one illusion creation sound is heard for each illusion",
            illusions,
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-013: Mirror Image splash particle is unbound and never drawn"]
fn mirror_image_is_heard_and_splashes_about_its_caster() {
    let mut duel = Duel::alone(HeroId::NAGA_SIREN);
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("naga_siren_mirror_image", Aim::Nobody);
    let mut splashes: BTreeMap<(i64, usize), u32> = BTreeMap::new();
    let mut splash_whole = 0;
    for _ in 0..40 {
        duel.ticks(1);
        splash_whole = splash_whole.max(duel.screen.drawn_whole("/naga_siren_mirror_image.vpcf"));
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects("/naga_siren_mirror_image.vpcf") {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let entry = splashes.entry((effect.started_micros, *turn)).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
    }
    let splash_count = splashes.values().filter(|&&count| count > 0).count();
    duel.expect_heard(&[("Hero_NagaSiren.MirrorImage", 1)]);
    expect(
        (splash_count, splash_whole > 0),
        Expected::contract(
            "one Mirror Image splash renders whole around Naga Siren",
            (1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-005: Rip Tide proc sound Hero_NagaSiren.Riptide.Cast is missing"]
fn rip_tide_is_heard_with_each_wave_that_is_seen() {
    let mut duel = Duel::against(HeroId::NAGA_SIREN, HeroId::AXE, [150, 0]);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut seen: BTreeMap<i64, u32> = BTreeMap::new();
    let mut wave_whole = 0;
    for _ in 0..120 {
        duel.ticks(1);
        wave_whole = wave_whole.max(duel.screen.drawn_whole("/naga_siren_riptide.vpcf"));
        for effect in duel.screen.effects("/naga_siren_riptide.vpcf") {
            let entry = seen.entry(effect.started_micros).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
    }
    let waves = seen.values().filter(|&&count| count > 0).count();
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_NagaSiren.Attack") > 2,
        ),
        Expected::contract("Naga Siren's attacks are heard aloud", (true, true)),
    );
    expect(
        (waves > 0, wave_whole > 0),
        Expected::contract("at least one Rip Tide wave renders whole", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_NagaSiren.Riptide.Cast"),
        Expected::contract("Rip Tide is heard with every wave that is drawn", waves),
    );
}

#[test]
#[ignore = "red: GD-G14-017: Cancelling Song of the Siren plays neither its cancel sound nor end effect"]
fn the_song_is_heard_and_seen_to_be_called_off() {
    let mut duel = Duel::alone(HeroId::NAGA_SIREN);
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("naga_siren_song_of_the_siren", Aim::Nobody);
    duel.ticks(60);
    duel.expect_heard(&[("Hero_NagaSiren.SongOfTheSiren", 1)]);

    duel.cast("naga_siren_song_of_the_siren_cancel", Aim::Nobody);
    let mut ends: BTreeMap<(i64, usize), u32> = BTreeMap::new();
    let mut end_whole = 0;
    for _ in 0..15 {
        duel.ticks(1);
        end_whole = end_whole.max(duel.screen.drawn_whole("/naga_siren_siren_song_end.vpcf"));
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects("/naga_siren_siren_song_end.vpcf") {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let entry = ends.entry((effect.started_micros, *turn)).or_default();
            *entry = (*entry).max(drawn(&effect));
        }
    }
    let end_count = ends.values().filter(|&&count| count > 0).count();
    expect(
        (
            duel.screen.heard("Hero_NagaSiren.SongOfTheSiren.Cancel"),
            end_count,
            end_whole > 0,
        ),
        Expected::contract(
            "cancelling Song of the Siren plays its cancel sound once and renders one whole end effect",
            (1, 1, true),
        ),
    );
}
