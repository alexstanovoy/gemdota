//! The gestures that the code of the game starts on top of what a body does.
use super::*;
use dotaoss_proto::ActionPhase;

/// Around whoever stands in the middle of the picture.
const BODY: [u32; 4] = [440, 120, 840, 560];

/// Centaur stomps where he stands, stomps as he walks, and leads a stampede.
fn centaur() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(|| {
        let heroes = [HeroId::CENTAUR, HeroId::AXE];
        Played::record(heroes, 300, |played| {
            played.mark("still");
            played.cast("centaur_hoof_stomp", Target::None);
            let is_winding_up = |unit: &_| wears(unit, "modifier_centaur_hoof_stomp_windup");
            played.until("a stomp", is_winding_up);
            played.step(8);
            played.mark("rears");
            played.step(60);
            played.cast("centaur_stampede", Target::None);
            played.until("a stampede", |unit| {
                wears(unit, "modifier_centaur_stampede")
            });
            played.step(12);
            played.mark("stampedes");
            played.step(30);
        })
    })
}

#[test]
fn centaur_rears_as_he_winds_up_for_a_stomp_and_raises_his_arms_for_a_stampede() {
    let recording = centaur();
    let frames = shoot(
        recording,
        &[
            recording.shot("centaur_still", "still", Some(4)),
            recording.shot("centaur_rears", "rears", Some(16)),
            recording.shot("centaur_stampedes", "stampedes", Some(20)),
        ],
    );
    let gesture = |name| {
        let own = unit(&frames[name], "npc_dota_hero_centaur");
        own.gesture.as_deref()
    };
    expect(
        ["centaur_still", "centaur_rears", "centaur_stampedes"].map(gesture),
        Expected::contract(
            "his code starts ACT_DOTA_CAST_ABILITY_1 and ACT_DOTA_CENTAUR_STAMPEDE",
            [None, Some("cast_hoofstomp_blend"), Some("ulti")],
        ),
    );
    for name in ["centaur_rears", "centaur_stampedes"] {
        let moved = changed(&frames["centaur_still"], &frames[name], BODY);
        hold("he moves", moved > 4_000, (name, moved));
    }
}

/// A recording that jumps into a gesture shows it as far along as one that is watched up to there.
#[test]
fn a_jump_into_a_gesture_shows_what_watching_it_does() {
    let recording = centaur();
    let frames = shoot(
        recording,
        &[
            recording.shot("rears_watched", "rears", Some(20)),
            recording.shot("rears_after_jump", "rears", None),
        ],
    );
    let [watched, jumped] = ["rears_watched", "rears_after_jump"].map(|name| &frames[name]);
    let gesture = |frame| unit(frame, "npc_dota_hero_centaur").gesture.clone();
    hold("he makes one", gesture(watched).is_some(), "no gesture");
    expect(
        gesture(jumped),
        Expected::self_check("a jump shows what watching does", gesture(watched)),
    );
    let moved = changed(watched, jumped, BODY);
    hold("as far along", moved < 400, moved);
}

/// Chemical Rage takes a third of a second, in which Alchemist draws his blades.
#[test]
fn alchemist_draws_his_blades_as_he_changes() {
    let recording = Played::record([HeroId::ALCHEMIST, HeroId::AXE], 300, |played| {
        played.mark("still");
        played.cast("alchemist_chemical_rage", Target::None);
        let is_held =
            |unit: &UnitView| unit.statuses.bits & dotaoss_proto::StatusFlags::STUNNED != 0;
        played.until("the change", is_held);
        played.step(5);
        played.mark("draws");
        played.step(60);
    });
    let shots = [
        recording.shot("alchemist_still", "still", Some(12)),
        recording.shot("alchemist_draws", "draws", Some(12)),
    ];
    let frames = shoot(&recording, &shots);
    let own = unit(&frames["alchemist_draws"], "npc_dota_hero_alchemist");
    expect(
        own.gesture.as_deref(),
        Expected::contract(
            "his code starts ACT_DOTA_ALCHEMIST_CHEMICAL_RAGE_START",
            Some("ability_4_pullout_anim"),
        ),
    );
    let moved = changed(&frames["alchemist_still"], &frames["alchemist_draws"], BODY);
    hold("he moves", moved > 4_000, moved);
}

/// The blow of an attack falls where the unit's own attack point does, whatever its speed.
#[test]
fn a_swing_goes_as_fast_as_its_hero_attacks() {
    /// `AttackAnimationPoint` of Centaur, in milliseconds.
    const AUTHORED: u32 = 300;
    let mut points = BTreeMap::new();
    let recording = Played::record([HeroId::CENTAUR, HeroId::AXE], 70, |played| {
        for (name, gloves) in [("slow", 0), ("fast", 3)] {
            let item = dotaoss_proto::ItemId::from_key("item_hyperstone").expect("an item");
            for _ in 0..gloves {
                setup(&mut played.first, Cheat::Item { item });
            }
            played.step(10);
            let target = played.first.frame();
            let target = target.hero(SlotId::of::<1>()).expect("the other hero");
            let target = Target::Unit(target.observation().id);
            order(&mut played.first, Action::Attack(target));
            played.until("a swing", |unit| {
                let phase = unit.action.map(|action| action.phase);
                phase == Some(ActionPhase::AttackWindup)
            });
            played.step(2);
            played.mark(name);
            points.insert(name, played.first_hero().attack_point.millis());
            played.step(60);
        }
    });
    let shots = [
        recording.shot("centaur_swings", "slow", Some(8)),
        recording.shot("centaur_swings_fast", "fast", Some(8)),
    ];
    let frames = shoot(&recording, &shots);
    let rates =
        [("centaur_swings", "slow"), ("centaur_swings_fast", "fast")].map(|(shot, tick)| {
            let own = unit(&frames[shot], "npc_dota_hero_centaur");
            let rate = own.sequence_rate_bp.expect("he swings");
            let wanted = AUTHORED * 10_000 / points[tick];
            let is_right = rate.abs_diff(wanted) <= wanted / 25;
            hold("as his attack point", is_right, (shot, rate, wanted));
            rate
        });
    hold("faster with gloves", rates[1] > rates[0] * 5 / 4, rates);
}

/// Infernal Blade: a swing of its own that sets his sword on fire, and a whoosh before the blow.
#[test]
#[ignore = "red: GD-G06-017: Infernal Blade is swung as any attack is, without its fire and its sound"]
fn an_infernal_blade_is_swung_burning_and_heard() {
    let mut stage = super::stage::Stage::against(HeroId::DOOM_BRINGER, HeroId::AXE, [150, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.order(Action::Hold);
    stage.ticks(10);
    stage.forget();
    stage.cast("doom_bringer_infernal_blade", Target::Unit(foe));
    let film = stage.film_ticks(20);
    stage.expect_aloud(0.05);
    expect(
        (
            film.played(own, "attack_infernal_blade"),
            film.saw("doom_infernal_blade.vpcf"),
            stage.heard("Hero_DoomBringer.InfernalBlade.PreAttack"),
            stage.heard("Hero_DoomBringer.InfernalBlade.Target"),
        ),
        Expected::contract(
            "Infernal Blade plays its own swing, flame effect, pre-attack whoosh, and target hit",
            (true, true, 1, 1),
        ),
    );
}

/// He swings his staff at the stone, and rubble bursts where the stone stood.
#[test]
#[ignore = "red: GD-G07-023: he does not stir as he smashes a stone, and no rubble is seen at the stone"]
fn he_swings_at_a_stone_and_leaves_rubble() {
    let mut stage = super::stage::Stage::alone(HeroId::EARTH_SPIRIT);
    let stone_pos = stage.spot([150, 0]);
    stage.cast("earth_spirit_stone_caller", Target::Pos(stone_pos));
    stage.ticks(30);
    stage.forget();
    let own = stage.own().id;
    let smash_to = stage.spot([900, 0]);
    stage.cast("earth_spirit_boulder_smash", Target::Pos(smash_to));
    let film = stage.film_ticks(25);
    stage.expect_aloud(0.05);
    let gestures = film.gestures_of(own);
    let swings = gestures.iter().any(|name| {
        name.contains("boulder_smash") || name.contains("smash") || name.contains("cast1")
    });
    let rubble_near_stone = film
        .points_of("espirit_bouldersmash_caster")
        .iter()
        .any(|pts| {
            let [x, y, _] = pts[0];
            let sx = stone_pos.x.raw as f32 / 65536.0;
            let sy = stone_pos.y.raw as f32 / 65536.0;
            (x - sx).hypot(y - sy) < 120.0
        });
    expect(
        (swings, rubble_near_stone, &gestures),
        Expected::contract(
            "Earth Spirit plays his Boulder Smash gesture and spawns smash rubble at the stone",
            (true, true, &gestures),
        ),
    );
}

/// The spirit does whatever its titan does, and both are heard where each stands.
#[test]
#[ignore = "red: GD-G07-006: the spirit stands idle while it stomps, and neither stomp is heard"]
fn the_ancestral_spirit_stomps_along_with_its_titan() {
    let mut stage = super::stage::Stage::against(HeroId::ELDER_TITAN, HeroId::AXE, [330, 0]);
    let cast_at = stage.spot([600, 0]);
    stage.cast("elder_titan_ancestral_spirit", Target::Pos(cast_at));
    let mut spirit_id = None;
    for _ in 0..60 {
        stage.ticks(1);
        if let Some(unit) = stage.unit_by_key("npc_dota_elder_titan_ancestral_spirit") {
            spirit_id = Some(unit.id);
            break;
        }
    }
    let spirit_id = spirit_id.expect("the Ancestral Spirit comes out");
    stage.ticks(40);
    let spirit_pos = stage.unit(spirit_id).pos;
    expect(
        stage.heard("Hero_ElderTitan.AncestralSpirit.Cast"),
        Expected::contract("Ancestral Spirit cast is heard once", 1),
    );
    stage.cast("elder_titan_echo_stomp", Target::None);
    let film = stage.film_ticks(65);
    stage.expect_aloud(0.05);
    let stomp_drawn = film.saw("hero_elder_titan/elder_titan_echo_stomp_physical.vpcf");
    expect(stomp_drawn, Expected::contract("Echo Stomp is drawn", true));
    let gestures = film.gestures_of(spirit_id);
    let moves = gestures.iter().any(|name| name.contains("stomp"));
    let heard_at_spirit = stage.heard_near("Hero_ElderTitan.EchoStomp", spirit_pos, 150.0);
    expect(
        (moves, heard_at_spirit, &gestures),
        Expected::contract(
            "the Ancestral Spirit plays its stomp gesture by name and Echo Stomp is heard where the spirit stands",
            (true, true, &gestures),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-016: Lifestealer stands there at once and does not leap out of his host"]
fn lifestealer_leaps_out_of_his_host() {
    let mut stage = super::stage::Stage::alone(HeroId::LIFE_STEALER);
    let at = stage.spot([200, 0]);
    stage.cheat(Cheat::CreateCreeps { enemy: true, at });
    stage.ticks(20);
    let creep = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == dotaoss_proto::UnitKind::CreepMelee)
        .expect("an enemy creep")
        .id;
    stage.cast("life_stealer_infest", Target::Unit(creep));
    stage.ticks(45);
    stage.forget();
    let own = stage.own().id;
    stage.cast("life_stealer_consume", Target::None);
    let film = stage.film_ticks(15);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_LifeStealer.Consume") > 0,
        Expected::contract("Consume is heard", true),
    );
    let gestures = film.gestures_of(own);
    let leaps = gestures.iter().any(|name| name.contains("infest_end"));
    expect(
        (leaps, &gestures),
        Expected::contract(
            "Lifestealer plays his infest_end leap gesture when bursting out",
            (true, &gestures),
        ),
    );
}

fn run_magnus_skewer() -> (
    super::stage::Stage,
    super::stage::Film,
    dotaoss_proto::EntityId,
) {
    let mut stage = super::stage::Stage::against(HeroId::MAGNATAUR, HeroId::AXE, [300, 0]);
    let own = stage.own().id;
    let dest = stage.spot([900, 0]);
    stage.cast("magnataur_skewer", Target::Pos(dest));
    let film = stage.film_ticks(36);
    stage.expect_aloud(0.05);
    expect(
        (
            film.drawn_whole("magnataur_skewer.vpcf") > 0,
            stage.heard("Hero_Magnataur.Skewer.Cast") > 0,
        ),
        Expected::contract("Skewer is drawn whole and heard", (true, true)),
    );
    (stage, film, own)
}

/// Client half: Magnus's Skewer does not repeat PreAttack whooshes on every tick.
#[test]
#[ignore = "red: GD-G12-009a: client repeats Hero_Magnataur.PreAttack on every tick while Magnus skewers"]
fn magnus_charges_in_the_pose_of_a_skewer_and_is_not_heard_to_swing() {
    let (stage, _film, _own) = run_magnus_skewer();
    let whooshes = stage.heard("Hero_Magnataur.PreAttack");
    expect(
        (whooshes <= 1, whooshes),
        Expected::contract(
            "client sound scene does not repeat PreAttack whooshes during Skewer",
            (true, whooshes),
        ),
    );
}

/// Server half: Magnus cancels any attack and holds his Skewer pose for the entire charge.
#[test]
#[ignore = "red: GD-G12-009b: server leaves attack action on during Skewer instead of clearing it for the Skewer pose"]
fn magnus_holds_the_skewer_pose_with_no_attack_during_charge() {
    let (stage, film, own) = run_magnus_skewer();
    let whooshes = stage.heard("Hero_Magnataur.PreAttack");
    let swings = film.played(own, "attack");
    let skewered = film.played(own, "skewer")
        || film
            .gestures_of(own)
            .iter()
            .any(|name| name.contains("skewer"));
    expect(
        (whooshes, swings, skewered),
        Expected::contract(
            "Magnus plays zero PreAttack sounds, does not attack, and holds his Skewer pose",
            (0, false, true),
        ),
    );
}

/// His model has a sequence of its own for it, and a crimson ring stands around him at 0.9 s.
#[test]
#[ignore = "red: GD-G12-006: Lycan stands stunned while he becomes a wolf and has no crimson ring at 0.9 s"]
fn lycan_becomes_a_wolf_by_his_own_gesture() {
    let mut stage = super::stage::Stage::against(HeroId::LYCAN, HeroId::AXE, [500, 0]);
    let own = stage.own().id;
    stage.cast("lycan_shapeshift", Target::None);
    let mut film = stage.film_ticks(4);
    let zero_width_at_0_9s: Vec<String> = stage
        .evaluate_live_particles("lycan_shapeshift_cast.vpcf", 54)
        .into_iter()
        .filter(|(_, _, radii)| !radii.is_empty() && radii.iter().all(|&r| r.abs() <= 0.5))
        .map(|(path, _, _)| path)
        .collect();
    stage.record_ticks(111, &mut film);
    stage.expect_aloud(0.05);
    expect(
        (
            film.drawn_whole("lycan_shapeshift_cast.vpcf") > 0,
            stage.heard("Hero_Lycan.Shapeshift.Cast") > 0,
            film.played(own, "lycan_wolf_idle"),
        ),
        Expected::contract(
            "Shapeshift is drawn whole, heard, and reaches wolf idle",
            (true, true, true),
        ),
    );
    let seqs = film.sequences_of(own);
    expect(
        (
            film.played(own, "cast4_transformation"),
            zero_width_at_0_9s.is_empty(),
            &zero_width_at_0_9s,
            &seqs,
        ),
        Expected::contract(
            "Lycan plays cast4_transformation and his crimson ring at 0.9 s has non-zero width",
            (true, true, &zero_width_at_0_9s, &seqs),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-005: animation events that turn body groups on and off are not followed"]
fn mars_holds_his_spear_at_rest_and_is_heard_to_strike_with_it() {
    let mut stage = super::stage::Stage::alone(HeroId::MARS);
    let home = stage.own().pos;
    let away = stage.spot([0, 1400]);
    stage.focus(home);
    stage.cheat(Cheat::Teleport { at: away });
    stage.ticks(40);
    let empty = stage.screen.picture();
    stage.cheat(Cheat::Teleport { at: home });
    let toward = home + dotaoss_proto::Vec2::from_ints(500, 0);
    stage.cheat(Cheat::SetFacing {
        target: Target::None,
        toward,
    });
    let changed_above = |stage: &super::stage::Stage, off: [i32; 2], above: i64, reach: u32| {
        let [cx, cy] = stage.pixel_of(home + dotaoss_proto::Vec2::from_ints(off[0], off[1]), above);
        let [width, height] = stage.screen.size;
        let x0 = cx.saturating_sub(reach);
        let y0 = cy.saturating_sub(reach);
        let x1 = (cx + reach).min(width);
        let y1 = (cy + reach).min(height);
        let now = stage.screen.picture();
        let mut diff = 0_usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let idx = ((y * width + x) * 4) as usize;
                if (0..3).any(|c| now[idx + c].abs_diff(empty[idx + c]) > 24) {
                    diff += 1;
                }
            }
        }
        diff
    };
    let (mut most_shaft, mut most_body) = (0_usize, 0_usize);
    for _ in 0..12 {
        stage.ticks(10);
        most_shaft = most_shaft.max(changed_above(&stage, [-170, 0], 110, 22));
        most_body = most_body.max(changed_above(&stage, [0, 0], 110, 22));
    }
    let foe = stage.summon(HeroId::AXE, true, [200, 0]);
    stage.forget();
    stage.order(Action::Attack(Target::Unit(foe)));
    stage.ticks(45);
    stage.expect_aloud(0.05);
    expect(
        (stage.heard("Hero_Mars.Attack") > 0, most_body > 500),
        Expected::contract("Mars attacks aloud and his body is drawn", (true, true)),
    );
    expect(
        (most_shaft, most_shaft > 60),
        Expected::contract(
            "Mars holds his spear visible behind his hand at rest",
            (most_shaft, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-015: no row gives the leap of Blast Off its gesture, so the wind-up is held in the air"]
fn techies_fly_apart_as_they_leap() {
    let mut stage = super::stage::Stage::alone(HeroId::TECHIES);
    let own = stage.own().id;
    let dest = stage.spot([600, 0]);
    stage.cast("techies_suicide", Target::Pos(dest));
    stage.ticks(36);
    let film = stage.film_ticks(12);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Techies.BlastOff.Cast") > 0,
        Expected::contract("Blast Off cast is heard", true),
    );
    let played = film.sequences_of(own);
    expect(
        (played.contains("blast_off_suicide_leap"), &played),
        Expected::contract(
            "Techies play blast_off_suicide_leap while flying through the air",
            (true, &played),
        ),
    );
}
