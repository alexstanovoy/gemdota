//! How modifiers make bodies larger, and the words by which they have them move.
use super::*;
use dotaoss_proto::ItemId;

const AXE: &str = "npc_dota_hero_axe";
const OGRE: &str = "npc_dota_hero_ogre_magi";
const CLINKZ: &str = "npc_dota_hero_clinkz";

/// How many times as large a unit is drawn as in the first of these pictures.
fn grown(frames: &BTreeMap<&str, FrameCapture>, usual: &str, name: &str, template: &str) -> f64 {
    let size = |name| f64::from(unit(&frames[name], template).scale_q16);
    size(name) / size(usual)
}

/// Axe eats up spells with a Black King Bar for nine seconds.
fn black_king_bar() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(|| {
        Played::record([HeroId::AXE, HeroId::CENTAUR], 300, |played| {
            const ITEM: &str = "item_black_king_bar";
            const EFFECT: &str = "modifier_black_king_bar_immune";
            let item = ItemId::from_key(ITEM).expect("an item");
            setup(&mut played.first, Cheat::Item { item });
            played.step(10);
            played.mark("usual");
            let slot = item_slot_of(&played.first_hero(), ITEM);
            order(&mut played.first, Action::Use(slot, Target::None));
            played.until("a bar in use", |unit| wears(unit, EFFECT));
            played.step(30);
            played.mark("one_second");
            played.step(45);
            played.mark("full");
            played.until("the end of it", |unit| !wears(unit, EFFECT));
            played.step(80);
            played.mark("over");
            played.step(10);
        })
    })
}

/// In the game he is 1.191 times as large after a second, and 1.295 after two and a half.
#[test]
fn black_king_bar_makes_a_hero_larger_by_three_tenths_in_two_and_a_half_seconds() {
    let recording = black_king_bar();
    let shots = [
        recording.shot("axe_usual", "usual", Some(4)),
        recording.shot("axe_one_second", "one_second", Some(34)),
        recording.shot("axe_full", "full", Some(79)),
        recording.shot("axe_over", "over", Some(84)),
    ];
    let frames = shoot(recording, &shots);
    let grown = |name| grown(&frames, "axe_usual", name, AXE);
    let one_second = grown("axe_one_second");
    let is_right = (one_second - 1.191).abs() < 0.012;
    hold("GetModelScale after a second", is_right, one_second);
    let full = grown("axe_full");
    hold("model_scale", (full - 1.3).abs() < 0.003, full);
    let over = grown("axe_over");
    hold("as before", (over - 1.0).abs() < 1e-3, over);
}

/// Of what happened before the moment it jumps to, a viewer has seen nothing.
#[test]
fn after_a_jump_a_hero_is_as_large_as_one_who_was_watched_growing() {
    let recording = black_king_bar();
    let shots = [
        recording.shot("axe_full_watched", "full", Some(79)),
        recording.shot("axe_one_second_watched", "one_second", Some(34)),
        recording.shot("axe_full_jumped", "full", None),
        recording.shot("axe_one_second_jumped_back", "one_second", None),
        recording.shot("axe_usual_jumped_back", "usual", None),
    ];
    let frames = shoot(recording, &shots);
    let grown = |name| grown(&frames, "axe_usual_jumped_back", name, AXE);
    for [watched, jumped] in [
        ["axe_full_watched", "axe_full_jumped"],
        ["axe_one_second_watched", "axe_one_second_jumped_back"],
    ] {
        let [watched, jumped] = [watched, jumped].map(grown);
        let is_same = (watched - jumped).abs() < 1e-3;
        hold(
            "a jump shows what watching does",
            is_same,
            (watched, jumped),
        );
        hold("he has grown", jumped > 1.15, jumped);
    }
}

/// Bloodlust makes others larger by a quarter. He grows by 22 hundredths at the most.
#[test]
fn ogre_magi_grows_no_larger_than_his_kind_does() {
    let recording = Played::record([HeroId::OGRE_MAGI, HeroId::AXE], 300, |played| {
        played.mark("usual");
        let own = Target::Unit(played.first_hero().id);
        played.cast("ogre_magi_bloodlust", own);
        played.until("a lust for blood", |unit| {
            wears(unit, "modifier_ogre_magi_bloodlust")
        });
        played.step(90);
        played.mark("lusts");
        played.step(10);
    });
    let shots = [
        recording.shot("ogre_usual", "usual", Some(4)),
        recording.shot("ogre_lusts", "lusts", Some(100)),
    ];
    let frames = shoot(&recording, &shots);
    let grown = grown(&frames, "ogre_usual", "ogre_lusts", OGRE);
    let is_right = (1.215..=1.2201).contains(&grown);
    hold("MaxModelScaleMultiplier", is_right, grown);
}

/// No name of his ability is in the word that the game has him run by.
#[test]
fn clinkz_steals_along_while_nobody_sees_him() {
    let recording = Played::record([HeroId::CLINKZ, HeroId::AXE], 300, |played| {
        let from = played.first_hero().pos;
        let away = |by: i32| {
            Action::Move(dotaoss_proto::Vec2::from_ints(
                (from.x.raw >> 16) - by,
                from.y.raw >> 16,
            ))
        };
        order(&mut played.first, away(1_500));
        played.step(20);
        played.mark("runs");
        played.cast("clinkz_wind_walk", Target::None);
        played.until("his shadows", |unit| {
            wears(unit, "modifier_clinkz_wind_walk")
        });
        order(&mut played.first, away(2_500));
        played.step(20);
        played.mark("steals");
        played.step(10);
    });
    let shots = [
        recording.shot("clinkz_runs", "runs", Some(12)),
        recording.shot("clinkz_steals", "steals", Some(16)),
    ];
    let frames = shoot(&recording, &shots);
    let sequence = |name: &str| unit(&frames[name], CLINKZ).sequence.clone();
    expect(
        ["clinkz_runs", "clinkz_steals"].map(sequence),
        Expected::contract(
            "the code of his modifier has him run by the word windwalk",
            ["run_anim", "windwalk_anim"].map(|name| Some(name.to_owned())),
        ),
    );
}
