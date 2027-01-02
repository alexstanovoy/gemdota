//! How modifiers make bodies larger, and the words by which they have them move.
use super::*;
use dotaoss_proto::ItemId;

const AXE: &str = "npc_dota_hero_axe";
const OGRE: &str = "npc_dota_hero_ogre_magi";
const CLINKZ: &str = "npc_dota_hero_clinkz";
const BAR: &str = "item_black_king_bar";
const BAR_EFFECT: &str = "modifier_black_king_bar_immune";
/// In the base of Radiant, where nobody of Dire can see.
const FAR: [i32; 2] = [-6600, -6200];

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
            let item = ItemId::from_key(BAR).expect("an item");
            setup(&mut played.first, Cheat::Item { item });
            played.step(10);
            played.mark("usual");
            let slot = item_slot_of(&played.first_hero(), BAR);
            order(&mut played.first, Action::Use(slot, Target::None));
            played.until("a bar in use", |unit| wears(unit, BAR_EFFECT));
            played.step(30);
            played.mark("one_second");
            played.step(45);
            played.mark("full");
            played.until("the end of it", |unit| !wears(unit, BAR_EFFECT));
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

/// Axe grows with a Black King Bar on, and is in and out of the sight of Dire meanwhile.
#[test]
fn a_hero_who_comes_out_of_the_fog_again_and_again_is_as_large_as_he_is() {
    let recording = Played::record([HeroId::AXE, HeroId::CENTAUR], 300, |played| {
        setup(&mut played.first, Cheat::AllVision { on: false });
        let item = ItemId::from_key(BAR).expect("an item");
        setup(&mut played.first, Cheat::Item { item });
        played.step(10);
        played.mark("usual");
        let slot = item_slot_of(&played.first_hero(), BAR);
        order(&mut played.first, Action::Use(slot, Target::None));
        played.until("a bar in use", |unit| wears(unit, BAR_EFFECT));
        for _ in 0..3 {
            for spot in [FAR, [STAGE[0] - 300, STAGE[1]]] {
                setup(&mut played.first, teleport(on_map(spot)));
                played.step(5);
            }
        }
        played.mark("back");
        played.step(10);
    });
    let seen_by = |name, mark, lead, viewer| Shot {
        viewer,
        ..recording.shot(name, mark, lead)
    };
    let (all, dire) = (CapturePerspective::Spectator, CapturePerspective::Dire);
    let shots = [
        seen_by("axe_in_sight_before", "usual", Some(4), dire),
        seen_by("axe_always_in_sight", "back", Some(45), all),
        seen_by("axe_out_of_the_fog", "back", Some(45), dire),
        seen_by("axe_out_of_the_fog_after_jump", "back", None, dire),
    ];
    let frames = shoot(&recording, &shots);
    let grown = |name| grown(&frames, "axe_in_sight_before", name, AXE);
    let known = grown("axe_always_in_sight");
    hold(
        "he has grown for a second",
        (1.15..1.28).contains(&known),
        known,
    );
    for name in ["axe_out_of_the_fog", "axe_out_of_the_fog_after_jump"] {
        let seen = grown(name);
        let is_same = (seen - known).abs() < 2e-3;
        hold(
            "Dire sees him as large as he is",
            is_same,
            (name, seen, known),
        );
    }
}

/// With his death all is gone from him, and he goes back to his size as with any other end of it.
#[test]
fn a_hero_who_falls_while_he_is_large_shrinks_as_he_lies_there() {
    let recording = Played::record([HeroId::CENTAUR, HeroId::AXE], 150, |played| {
        let item = ItemId::from_key(BAR).expect("an item");
        setup(&mut played.second, Cheat::Item { item });
        played.step(10);
        let frame = played.second.frame();
        let axe = frame.hero(SlotId::of::<1>()).expect("Axe");
        let axe = axe.observation().clone();
        let slot = item_slot_of(&axe, BAR);
        order(&mut played.second, Action::Use(slot, Target::None));
        played.step(95);
        played.mark("stands");
        // Every player knows him by an id of their own.
        let seen = played.first.frame();
        let target = seen.hero(SlotId::of::<1>()).expect("Axe").observation();
        let target = Target::Unit(target.id);
        setup(&mut played.first, Cheat::Destroy { target });
        let falls = (0..30).find(|_| {
            played.step(1);
            played.first.frame().hero(SlotId::of::<1>()).is_none()
        });
        falls.expect("he falls");
        played.step(4);
        played.mark("falls");
        played.step(76);
        played.mark("lies");
        played.step(10);
    });
    let there = on_map([STAGE[0] + 150, STAGE[1]]);
    let shot = |name, mark, lead| Shot {
        focus: there,
        ..recording.shot(name, mark, lead)
    };
    let shots = [
        shot("axe_stands_large", "stands", Some(4)),
        shot("axe_falls", "falls", Some(20)),
        shot("axe_lies", "lies", Some(90)),
    ];
    let frames = shoot(&recording, &shots);
    let stood = f64::from(unit(&frames["axe_stands_large"], AXE).scale_q16) / 1.3;
    let lies = |name: &str| match frames[name].world.corpse_scale_q16[..] {
        [scale] => f64::from(scale) / stood,
        ref corpses => panic!("{name}: {} corpses", corpses.len()),
    };
    let [falls, later] = ["axe_falls", "axe_lies"].map(lies);
    hold("he is still large", (1.2..1.3).contains(&falls), falls);
    hold("and then as usual", (later - 1.0).abs() < 1e-3, later);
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

/// Darkness has him in the air, and there his wings are heard.
#[test]
#[ignore = "red: GD-G14-019: bodies.tsv has no word hunter_night for modifier_night_stalker_darkness"]
fn night_stalker_flies_in_darkness_and_is_heard_to_beat_his_wings() {
    let mut stage = super::stage::Stage::alone(HeroId::NIGHT_STALKER);
    let own = stage.own().id;
    stage.cast("night_stalker_darkness", Target::None);
    let film = stage.film_ticks(120);
    stage.expect_heard(&[("Hero_Nightstalker.Darkness", 1)]);
    let seqs = film.sequences_of(own);
    let beats = stage.heard("Hero_Nightstalker.Wings");
    expect(
        (seqs.iter().any(|name| name.contains("flying")), beats > 0),
        Expected::contract(
            "Darkness plays a flying sequence and wing beats are heard",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-028: Clockwerk is as small after a Chainmail as before it"]
fn rattletrap_grows_with_a_chainmail() {
    use dotaoss_proto::{EffectId, ItemSlot};

    let mut stage = super::stage::Stage::alone(HeroId::RATTLETRAP);
    stage.give("item_chainmail");
    stage.forget();
    let own = stage.own().id;
    let size =
        |stage: &super::stage::Stage| stage.screen.presenter.client().cast().drawn_scale(own);
    let before = size(&stage).expect("he is drawn");
    let first = ItemSlot::new(0).expect("a slot");
    stage.order(Action::Use(first, Target::Unit(own)));
    stage.ticks(150);
    let eaten = stage
        .own()
        .effects
        .iter()
        .any(|effect| effect.id == EffectId::ARMOR_POWER_CHAINMAIL);
    expect(eaten, Expected::contract("the Chainmail is eaten", true));
    let grown = size(&stage).expect("he is drawn") / before;
    expect(
        (grown, (grown - 1.05).abs() < 0.01),
        Expected::contract(
            "eating Chainmail grows Clockwerk by five percent",
            (grown, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-011: no row gives the charging hero the word by which its model has a charge"]
fn spirit_breaker_charges_with_his_head_down() {
    let mut stage = super::stage::Stage::against(HeroId::SPIRIT_BREAKER, HeroId::AXE, [1000, 0]);
    let own = stage.own().id;
    let foe = Target::Unit(stage.foe().id);
    stage.cast("spirit_breaker_charge_of_darkness", foe);
    stage.ticks(20);
    let film = stage.film_ticks(15);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Spirit_Breaker.ChargeOfDarkness") > 0,
        Expected::contract("Charge of Darkness is heard", true),
    );
    let played = film.sequences_of(own);
    expect(
        (played.contains("charge_anim"), &played),
        Expected::contract(
            "Spirit Breaker plays charge_anim while charging",
            (true, &played),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-012: the server keeps the modifier of the illusion to itself, for which its run is chosen"]
fn shadow_step_illusion_glides_as_its_model_has_it() {
    let mut stage = super::stage::Stage::against(HeroId::SPECTRE, HeroId::AXE, [900, 0]);
    let own = stage.own().id;
    let foe = Target::Unit(stage.foe().id);
    stage.cast("spectre_shadow_step", foe);
    stage.ticks(15);
    let copy = stage
        .units()
        .into_iter()
        .find(|unit| unit.hero == Some(HeroId::SPECTRE) && unit.id != own)
        .expect("the Shadow Step illusion")
        .id;
    let film = stage.film_ticks(10);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Spectre.ShadowStep") > 0,
            stage.heard("Hero_Spectre.ShadowStep.Cast") > 0,
        ),
        Expected::contract("Shadow Step sounds are heard", (true, true)),
    );
    let played = film.sequences_of(copy);
    expect(
        (played.contains("spct_run_illusion_shadow_step"), &played),
        Expected::contract(
            "the Shadow Step illusion glides with spct_run_illusion_shadow_step",
            (true, &played),
        ),
    );
}

#[test]
#[ignore = "red: GD-G23-005: a troll in melee keeps the stance and the blows of a ranged one"]
fn a_troll_in_melee_moves_as_one() {
    let mut stage = super::stage::Stage::against(HeroId::TROLL_WARLORD, HeroId::AXE, [700, 0]);
    let own = stage.own().id;
    stage.cast("troll_warlord_switch_stance", Target::None);
    stage.ticks(40);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_TrollWarlord.BerserkersRage.Toggle") > 0,
        Expected::contract("stance switch is heard", true),
    );
    let in_melee = stage
        .own()
        .effects
        .iter()
        .any(|effect| effect.id.key() == Some("modifier_troll_warlord_berserkers_rage"));
    expect(
        in_melee,
        Expected::contract("Troll Warlord is in melee stance", true),
    );
    let film = stage.film_ticks(20);
    let stood = film.sequences_of(own);
    let is_ranged = stood.iter().any(|name| name.contains("ranged"));
    expect(
        (is_ranged, &stood),
        Expected::contract(
            "in melee stance Troll Warlord does not play ranged animations",
            (false, &stood),
        ),
    );
}
