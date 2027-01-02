//! The buildings of the map as a player sees them: at the height and in the pose build 7029 has
//! each in, drawn from its assets on native Vulkan and in headless Chromium WebGPU.
use super::{
    attack_projectiles::attack_pack_dir,
    deterministic_capture::{capture_out_dir, native_harness},
};
use gemdota_testkit::{
    Expected,
    capture::{
        CaptureBackend, CapturePerspective, FrameCapture, FrameSpec, NativeHarness, ParityPolicy,
        UnitSnapshot, WebHarness,
        buildings::{BUILDING_STAGES, BuildingMoment, BuildingStage},
        compare_captures, save_comparison_artifacts,
    },
    expect,
};
use std::{collections::BTreeSet, env, fs, path::PathBuf, sync::OnceLock};

fn specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let pack = attack_pack_dir(native);
    BUILDING_STAGES
        .iter()
        .map(|stage| stage.spec(pack))
        .collect()
}

/// The frames of all stages on native Vulkan, drawn once for every test that looks at them.
fn frames() -> &'static [FrameCapture] {
    static FRAMES: OnceLock<Vec<FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = specs(native);
        let _gpu = super::gpu_permit();
        native.capture_batch(&specs).expect("capture the buildings")
    })
}

/// The building a stage shows.
fn shown<'a>(stage: &BuildingStage, frame: &'a FrameCapture) -> &'a UnitSnapshot {
    let place = stage.place();
    let there = |unit: &&UnitSnapshot| {
        let axes = [0, 1];
        axes.iter()
            .all(|&axis| (unit.pos_q16[axis] >> 16).abs_diff(place[axis]) <= 1)
    };
    let units = frame.world.units.iter();
    let mut named = units.filter(|unit| unit.template.as_deref() == Some(stage.unit));
    named.find(there).expect("the building of a stage")
}

/// What `tell` says of every building that is drawn on its stage.
fn told<T>(tell: impl Fn(&UnitSnapshot) -> T) -> Vec<(&'static str, Option<T>)> {
    let stages = BUILDING_STAGES.iter().zip(frames());
    let rows = stages.map(|(stage, frame)| {
        let unit = shown(stage, frame);
        (stage.id, unit.drawn.then(|| tell(unit)))
    });
    rows.collect()
}

#[test]
fn a_building_stands_as_high_as_the_map_has_it_whatever_the_ground() {
    let heights = [
        ("radiant_ancient", 240),
        ("dire_ancient", 248),
        ("radiant_barracks_mid", 256),
        ("dire_barracks_mid", 264),
        ("tower_mid_45", 128),
        ("tower_top_90", 128),
        ("tower_bot_30", 128),
        ("dire_tower_mid_45", 128),
        ("dire_tower_bot_90", 128),
        ("outpost_left", 256),
        ("gate_top", 248),
        ("shrine_left", 39),
        ("shrine_ready", 39),
        ("watcher_before_horn", 256),
        ("watcher_ready", 256),
        ("watcher_ready_night", 256),
        ("watcher_lit_radiant", 256),
        ("watcher_lit_radiant_night", 256),
        ("watcher_lit_dire", 256),
        ("watcher_lit_dire_night", 256),
        ("watcher_out", 256),
    ];
    expect(
        told(|unit| (unit.ground_q16 + (1 << 15)) >> 16),
        Expected::contract(
            "build 7029 while it runs: GetAbsOrigin of these buildings, in whole units. The Ancient \
             of Radiant stands 16 below the ground around it and the Shrine 23 above",
            heights.map(|(id, height)| (id, Some(height))).to_vec(),
        ),
    );
}

#[test]
fn an_objective_rests_as_the_state_it_is_in_has_it() {
    let sequences = [
        ("outpost_left", "outpost_captured_idle"),
        ("gate_top", ""),
        ("shrine_left", "xp_shrine_idle_dead"),
        ("shrine_ready", "xp_shrine_idle_active_loop"),
        ("watcher_before_horn", "lantern_idle_dead_not_ready"),
        ("watcher_ready", "lantern_idle_ready_to_be_captured"),
        ("watcher_ready_night", "lantern_idle_ready_to_be_captured"),
        ("watcher_lit_radiant", "lantern_idle_open"),
        ("watcher_lit_radiant_night", "lantern_idle_open_night"),
        ("watcher_lit_dire", "lantern_idle_open"),
        ("watcher_lit_dire_night", "lantern_idle_open_night"),
        ("watcher_out", "lantern_idle_dead_not_ready"),
    ];
    let mut told = told(|unit| unit.sequence.clone().unwrap_or_default());
    told.retain(|(id, _)| sequences.iter().any(|(known, _)| known == id));
    expect(
        told,
        Expected::contract(
            "build 7029 while it runs: cl_sequence_debug of the client names these sequences, and none \
             for a Twin Gate, which looks the same in every picture",
            sequences
                .map(|(id, sequence)| (id, Some(sequence.to_owned())))
                .to_vec(),
        ),
    );
}

#[test]
fn an_objective_out_of_sight_rests_as_far_as_its_side_can_know() {
    let native = native_harness();
    let pack = attack_pack_dir(native);
    let hidden = ["watcher_before_horn", "watcher_ready", "shrine_left"].map(|id| {
        let stage = BUILDING_STAGES.iter().find(|stage| stage.id == id);
        stage.expect("a known stage")
    });
    let specs = hidden.map(|stage| FrameSpec {
        perspective: CapturePerspective::Radiant,
        ..stage.spec(pack)
    });
    let frames = {
        let _gpu = super::gpu_permit();
        native
            .capture_batch(&specs)
            .expect("capture one side's view")
    };
    let told = hidden.iter().zip(&frames).map(|(stage, frame)| {
        let sequence = shown(stage, frame).sequence.clone();
        (stage.id, sequence.unwrap_or_default())
    });
    expect(
        told.collect::<Vec<_>>(),
        Expected::contract(
            "build 7029: every Watcher is folded until the horn and stands from then on, also where \
             nobody sees it, and a Shrine is a ruin until it first wakes",
            [
                ("watcher_before_horn", "lantern_idle_dead_not_ready"),
                ("watcher_ready", "lantern_idle_ready_to_be_captured"),
                ("shrine_left", "xp_shrine_idle_dead"),
            ]
            .map(|(id, sequence)| (id, sequence.to_owned()))
            .to_vec(),
        ),
    );
}

/// Where the pictures of build 7029 are, if they are at hand.
fn game_pictures() -> Option<PathBuf> {
    env::var_os("GEMDOTA_BUILDING_PICTURES").map(PathBuf::from)
}

/// They are looked at beside ours and never compared by machine: leaves, flames and water differ
/// in every picture of the game.
#[test]
fn every_building_stage_has_a_picture_of_the_game() {
    let pictures: BTreeSet<_> = BUILDING_STAGES.iter().map(BuildingStage::picture).collect();
    let missing: Vec<_> = game_pictures()
        .into_iter()
        .flat_map(|at| pictures.iter().map(move |picture| at.join(picture)))
        .filter(|picture| !picture.is_file() || !picture.with_extension("json").is_file())
        .collect();
    expect(
        (pictures.len(), missing),
        Expected::contract(
            "each building filmed in build 7029 under the name of its stage, with a record of \
             where the camera looked",
            (BUILDING_STAGES.len(), Vec::new()),
        ),
    );
}

/// How alike the two backends draw a stage. Shaders multiply the clock of the match, so the later it
/// is, the more pixels of moving shadows and leaves either rounds its own way, by one step of 255.
fn policy(stage: &BuildingStage) -> ParityPolicy {
    let strict = ParityPolicy::native_vs_web();
    match stage.moment {
        // Seven minutes past the horn, when all others are within one.
        BuildingMoment::ShrinesReady => ParityPolicy {
            min_equal_ratio: 0.9999,
            ..strict
        },
        _ => strict,
    }
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn buildings_look_alike_on_native_vulkan_and_chromium_webgpu() {
        let native = native_harness();
        let specs = specs(native);
        let frames = frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web
            .capture_batch(&specs)
            .expect("capture the buildings in the browser");
        let mut failures = Vec::new();
        for ((stage, native), web) in BUILDING_STAGES.iter().zip(frames).zip(&web) {
            let compared = compare_captures(native, web, &policy(stage));
            if let Some(out) = &out {
                let id = format!("building_{}", stage.id);
                let folder = save_comparison_artifacts(out, &id, native, web, &compared)
                    .expect("write the comparison");
                if let Some(game) = game_pictures() {
                    fs::copy(game.join(stage.picture()), folder.join("game.png"))
                        .expect("put the game's picture beside them");
                }
            }
            let told = compared.failures.iter();
            failures.extend(told.map(|why| format!("{}: {why}", stage.id)));
        }
        expect(
            failures,
            Expected::contract(
                "the browser draws the same buildings, poses and pixels as the desktop",
                Vec::<String>::new(),
            ),
        );
    }
}

fn lanes_stage() -> super::bodies::stage::Stage {
    use dotaoss_proto::{Cheat, HeroId};

    let mut stage = super::bodies::stage::Stage::on_map(HeroId::LINA);
    stage.cheat(Cheat::StartGame);
    stage.cheat(Cheat::AllVision { on: true });
    stage.cheat(Cheat::Invulnerable { on: true });
    stage.ticks(10);
    stage.forget();
    stage
}

fn objective_stage(seconds: u32) -> super::bodies::stage::Stage {
    use dotaoss_proto::{Cheat, CheatGameTime, HeroId};

    let mut stage = super::bodies::stage::Stage::on_map(HeroId::MARS);
    stage.cheat(Cheat::AllVision { on: true });
    stage.cheat(Cheat::StartGame);
    let time = CheatGameTime::new(seconds).expect("valid game time");
    stage.cheat(Cheat::SetGameTime { seconds: time });
    stage.cheat(Cheat::TimeOfDay { night: false });
    stage.ticks(30);
    stage.forget();
    stage
}

fn visit_spot(stage: &mut super::bodies::stage::Stage, pos: dotaoss_proto::Vec2, offset: [i32; 2]) {
    use dotaoss_proto::{Cheat, Vec2};

    let at = pos + Vec2::from_ints(offset[0], offset[1]);
    stage.cheat(Cheat::Teleport { at });
    stage.ticks(5);
    stage.focus(pos);
    stage.ticks(15);
    stage.forget();
}

fn is_radiant_cyan([r, g, b]: [u8; 3]) -> bool {
    r < 110 && g > 140 && b > 150
}

fn is_dire_red([r, g, b]: [u8; 3]) -> bool {
    r > 190 && g < 110 && b < 90
}

struct BuildingFall {
    building: &'static str,
    system: &'static str,
    sound: &'static str,
}

fn assert_building_falls(stage: &mut super::bodies::stage::Stage, fall: &BuildingFall) {
    use dotaoss_proto::{Cheat, Target};

    let unit = stage
        .unit_by_key(fall.building)
        .unwrap_or_else(|| panic!("building in view: {}", fall.building));
    visit_spot(stage, unit.pos, [-420, -420]);
    stage.cheat(Cheat::Destroy {
        target: Target::Unit(unit.id),
    });
    let film = stage.film_ticks(52);
    stage.expect_heard(&[(fall.sound, 1)]);
    let drawn_whole = film.drawn_whole(fall.system) > 0;
    let copies = film.copies(fall.system);
    let near = film.points_of(fall.system).iter().any(|pts| {
        let [x, y, _] = pts[0];
        let bx = unit.pos.x.raw as f32 / 65536.0;
        let by = unit.pos.y.raw as f32 / 65536.0;
        (x - bx).hypot(y - by) < 150.0
    });
    expect(
        (fall.building, drawn_whole, copies, near),
        Expected::contract(
            "destruction effect draws whole once where the building stood",
            (fall.building, true, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-010a: a barracks is gone at once as it falls, with a sound and with none of its stones"]
fn a_barracks_falls_apart_where_it_is_heard_to_fall() {
    let mut stage = lanes_stage();
    let falls = [
        BuildingFall {
            building: "npc_dota_badguys_melee_rax_mid",
            system: "dire_barracks_melee001_destruction",
            sound: "Building_Generic.Destruction",
        },
        BuildingFall {
            building: "npc_dota_badguys_range_rax_mid",
            system: "dire_barracks_ranged001_destruction",
            sound: "Building_Generic.Destruction",
        },
        BuildingFall {
            building: "npc_dota_goodguys_melee_rax_mid",
            system: "radiant_melee_barracks001_destruction_a",
            sound: "Building_Generic.Destruction",
        },
        BuildingFall {
            building: "npc_dota_goodguys_range_rax_mid",
            system: "radiant_ranged_barracks001_destruction",
            sound: "Building_Generic.Destruction",
        },
    ];
    for fall in &falls {
        assert_building_falls(&mut stage, fall);
    }
}

#[test]
#[ignore = "red: GD-G11-029: glyph effect is incomplete because ClampScalar and Ropes parts are unsupported"]
fn a_glyph_is_seen_on_every_building_and_called_out() {
    use gemdota_engine::api::Action;

    let mut stage = lanes_stage();
    let tower = stage
        .unit_by_key("npc_dota_goodguys_tower1_mid")
        .expect("Radiant tier-1 mid tower");
    visit_spot(&mut stage, tower.pos, [-420, -420]);
    stage.order(Action::Glyph);
    let film = stage.film_ticks(25);
    stage.expect_heard(&[("announcer_announcer_fort_rad", 1)]);
    let near = stage.effects("glyph").iter().any(|fx| {
        let [x, y, _] = fx.points[0];
        let tx = tower.pos.x.raw as f32 / 65536.0;
        let ty = tower.pos.y.raw as f32 / 65536.0;
        (x - tx).hypot(y - ty) < 150.0
    });
    expect(
        (near, film.drawn_whole("glyph") > 0),
        Expected::contract(
            "Glyph dome stands over the tower and draws whole without refused renderers",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-012: a tower looks whole and makes no sound until the last of its health is gone"]
fn a_tower_breaks_twice_before_it_falls() {
    use dotaoss_proto::{Cheat, CheatHp, CheatVitals, Target};

    let mut stage = lanes_stage();
    let tower = stage
        .unit_by_key("npc_dota_badguys_tower1_mid")
        .expect("Dire tier-1 mid tower");
    visit_spot(&mut stage, tower.pos, [-420, -420]);
    let intact_model = stage
        .actor_model(tower.id)
        .expect("intact tower model is staged");
    let mut prev_model = intact_model;
    let steps = [
        (
            60,
            "dire_tower002_dest_lvl1",
            "Building_Generic.PartialDestruction",
        ),
        (
            30,
            "dire_tower002_dest_lvl2",
            "Building_Generic.Destruction",
        ),
    ];
    for (percent, system, sound) in steps {
        stage.forget();
        let hp = CheatHp::new(tower.max_hp * percent / 100).expect("tower hp");
        stage.cheat(Cheat::SetVitals {
            target: Target::Unit(tower.id),
            vitals: CheatVitals::Hp(hp),
        });
        let film = stage.film_ticks(25);
        let stage_model = stage.actor_model(tower.id);
        let model_changed = stage_model.is_some_and(|m| m != intact_model && m != prev_model);
        if let Some(m) = stage_model {
            prev_model = m;
        }
        expect(
            (
                percent,
                stage.heard(sound),
                film.drawn_whole(system) > 0,
                model_changed,
            ),
            Expected::contract(
                "tower partial destruction plays its sound, draws its effect whole, and switches to its damaged model",
                (percent, 1, true, true),
            ),
        );
    }
}

#[test]
#[ignore = "red: GD-G11-010b: a tower is gone at once as it falls, with a sound and with none of its stones"]
fn a_tower_falls_apart_where_it_is_heard_to_fall() {
    let mut stage = lanes_stage();
    let falls = [
        BuildingFall {
            building: "npc_dota_badguys_tower1_mid",
            system: "dire_tower002_destruction",
            sound: "Building_DireTower.Destruction",
        },
        BuildingFall {
            building: "npc_dota_goodguys_tower1_mid",
            system: "radiant_tower002_destruction",
            sound: "Building_RadiantTower.Destruction",
        },
    ];
    for fall in &falls {
        assert_building_falls(&mut stage, fall);
    }
}

#[test]
#[ignore = "red: GD-G11-011: an Ancient falls with the sound of a barracks and with nothing to be seen of it"]
fn an_ancient_falls_apart_with_a_sound_of_its_own() {
    let falls = [
        BuildingFall {
            building: "npc_dota_badguys_fort",
            system: "dire_ancient_base001_destruction",
            sound: "Dire.ancient.Destruction",
        },
        BuildingFall {
            building: "npc_dota_goodguys_fort",
            system: "radiant_fx2/radiant_ancient001_destruction.vpcf",
            sound: "Radiant.ancient.Destruction",
        },
    ];
    // Destroying the first Ancient ends the match, so each Ancient uses its own stage.
    for fall in &falls {
        let mut stage = lanes_stage();
        assert_building_falls(&mut stage, fall);
    }
}

#[test]
#[ignore = "red: GD-G13-011: no system with a noise input runs, and all the water of a Lotus Pool has one"]
fn a_lotus_pool_holds_water_and_a_lotus_taken_from_it_is_heard() {
    use dotaoss_proto::UnitKind;

    let mut stage = objective_stage(176);
    let pool = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::LotusPool)
        .expect("a Lotus Pool on the map");
    visit_spot(&mut stage, pool.pos, [-260, 0]);
    let mut is_taken = false;
    let mut fountain = false;
    let mut water_pool = false;
    let mut water_flow = false;
    for _ in 0..60 {
        let film = stage.film_ticks(10);
        fountain |= film.saw_any_part_whole("fol_ambient_lrg_rings");
        water_pool |= film.saw_any_part_whole("fol_ambient_pool");
        water_flow |= film.saw_any_part_whole("fol_ambient_flow");
        if stage.heard("LotusPool.Target") > 0 {
            is_taken = true;
            break;
        }
    }
    stage.expect_aloud(0.05);
    expect(
        (is_taken, fountain),
        Expected::contract(
            "a lotus is heard taken and the fountain draws whole",
            (true, true),
        ),
    );
    expect(
        [water_pool, water_flow],
        Expected::contract(
            "water fills the Lotus Pool beds and flows down it whole",
            [true, true],
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-022a: the splash of a lotus that is taken plays on while one hangs untouched"]
fn a_lotus_pool_splashes_as_a_lotus_is_heard_to_be_taken_and_not_before() {
    use dotaoss_proto::{Cheat, UnitKind, Vec2};

    let mut stage = objective_stage(170);
    let pool = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::LotusPool)
        .expect("a Lotus Pool on the map");
    visit_spot(&mut stage, pool.pos, [-900, 0]);
    let mut grew = false;
    for _ in 0..600 {
        stage.ticks(1);
        if stage
            .world_view()
            .pools
            .iter()
            .any(|of| of.id == pool.id && of.lotuses > 0)
        {
            grew = true;
            break;
        }
    }
    expect(grew, Expected::contract("a lotus grows in the pool", true));
    let before_film = stage.film_ticks(60);
    let splashes_early = before_film.saw("fol_active");
    stage.forget();
    let beside = Vec2::from_ints((pool.pos.x.raw >> 16) - 260, pool.pos.y.raw >> 16);
    stage.cheat(Cheat::Teleport { at: beside });
    let mut is_taken = false;
    let mut splashed = false;
    for _ in 0..300 {
        let film = stage.film_ticks(1);
        splashed |= film.drawn_whole("fol_active") > 0;
        if stage.heard("LotusPool.Target") > 0 {
            is_taken = true;
            break;
        }
    }
    let tail = stage.film_ticks(5);
    splashed |= tail.drawn_whole("fol_active") > 0;
    stage.expect_aloud(0.05);
    expect(
        (is_taken, splashed, splashes_early),
        Expected::contract(
            "the lotus is taken with a whole splash and does not splash while untouched",
            (true, true, false),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-022b: waiting at a Lotus Pool draws no whole progress ring because Ropes strength is unsupported"]
fn a_lotus_pool_shows_a_progress_ring_while_waiting() {
    use dotaoss_proto::{Cheat, UnitKind, Vec2};

    let mut stage = objective_stage(170);
    let pool = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::LotusPool)
        .expect("a Lotus Pool on the map");
    visit_spot(&mut stage, pool.pos, [-900, 0]);
    let mut grew = false;
    for _ in 0..600 {
        stage.ticks(1);
        if stage
            .world_view()
            .pools
            .iter()
            .any(|of| of.id == pool.id && of.lotuses > 0)
        {
            grew = true;
            break;
        }
    }
    expect(grew, Expected::contract("a lotus grows in the pool", true));
    stage.forget();
    let beside = Vec2::from_ints((pool.pos.x.raw >> 16) - 260, pool.pos.y.raw >> 16);
    stage.cheat(Cheat::Teleport { at: beside });
    let mut is_taken = false;
    let mut ring = false;
    for _ in 0..300 {
        let film = stage.film_ticks(1);
        ring |= film.drawn_whole("launchpad_progress_ring") > 0;
        if stage.heard("LotusPool.Target") > 0 {
            is_taken = true;
            break;
        }
    }
    let tail = stage.film_ticks(5);
    ring |= tail.drawn_whole("launchpad_progress_ring") > 0;
    stage.expect_aloud(0.05);
    expect(
        (is_taken, ring),
        Expected::contract(
            "a Lotus Pool draws its progress ring whole while a hero waits to collect a lotus",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-012a: a model of the map wears its first skin whichever side it belongs to"]
fn a_watcher_that_dire_is_heard_to_light_has_red_eyes() {
    use dotaoss_proto::{Cheat, Team, UnitKind};
    use gemdota_engine::api::Action;

    let mut stage = objective_stage(960);
    stage.cheat(Cheat::DemoSwapTeam);
    stage.ticks(60);
    expect(
        stage.own().team,
        Expected::contract("the hero swapped to Dire", Team::Dire),
    );
    let watcher = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::Watcher && unit.lit_for.is_none())
        .expect("an unlit Watcher");
    visit_spot(&mut stage, watcher.pos, [-200, 0]);
    let before = stage.colored_above(watcher.pos, 0, 70, is_dire_red);
    stage.order(Action::Follow(watcher.id));
    let mut is_lit = false;
    for _ in 0..200 {
        stage.ticks(1);
        if stage
            .world_view()
            .unit(watcher.id)
            .is_some_and(|unit| unit.lit_for == Some(Team::Dire))
        {
            is_lit = true;
            break;
        }
    }
    stage.ticks(45);
    let red = stage.colored_above(watcher.pos, 0, 70, is_dire_red);
    let cyan = stage.colored_above(watcher.pos, 0, 70, is_radiant_cyan);
    stage.expect_heard(&[("Lantern.Channel", 1), ("Lantern.On", 1)]);
    expect(is_lit, Expected::contract("Watcher is lit for Dire", true));
    expect(
        (red > before + 20, cyan == 0, red, before, cyan),
        Expected::contract(
            "Dire-captured Watcher glows red with no Radiant cyan",
            (true, true, red, before, cyan),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-014: Wisdom Shrine ambient flame is not drawn whole because child systems lack C_OP_CylindricalDistanceToTransform and C_OP_RenderTrails support"]
fn a_wisdom_shrine_burns_while_it_is_ready_and_goes_out_as_it_is_heard_to_be_taken() {
    use dotaoss_proto::UnitKind;

    let mut stage = objective_stage(417);
    let shrine = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::Shrine)
        .expect("a Wisdom Shrine");
    visit_spot(&mut stage, shrine.pos, [-900, 0]);
    let is_ready = |stage: &super::bodies::stage::Stage| {
        stage
            .world_view()
            .unit(shrine.id)
            .and_then(|unit| unit.objective_ready)
            .is_some_and(|ready| ready.radiant)
    };
    let mut ready = false;
    for _ in 0..300 {
        stage.ticks(1);
        if is_ready(&stage) {
            ready = true;
            break;
        }
    }
    expect(
        ready,
        Expected::contract("the Wisdom Shrine becomes ready", true),
    );
    let ready_film = stage.film_ticks(60);
    let burns = ready_film.drawn_whole("experience_shrine_ambient.vpcf") > 0;
    visit_spot(&mut stage, shrine.pos, [-100, 0]);
    let mut taken = false;
    for _ in 0..400 {
        stage.ticks(1);
        if !is_ready(&stage) {
            taken = true;
            break;
        }
    }
    stage.ticks(60);
    let after_film = stage.film_ticks(20);
    let still_burns = after_film.saw("experience_shrine_ambient.vpcf");
    expect(
        taken,
        Expected::contract("the hero collects the Shrine", true),
    );
    expect(
        (burns, still_burns),
        Expected::contract(
            "the Wisdom Shrine ambient effect draws whole while ready and extinguishes once taken",
            (true, false),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-012b: a model of the map wears its first skin whichever side it belongs to"]
fn an_outpost_glows_for_the_side_that_is_heard_to_take_it() {
    use dotaoss_proto::{Cheat, Target, Team, UnitKind};
    use gemdota_engine::api::Action;

    let mut stage = objective_stage(960);
    let second_towers: Vec<_> = stage
        .units()
        .into_iter()
        .filter(|unit| {
            unit.kind == UnitKind::Tower
                && unit
                    .template
                    .and_then(|template| template.key())
                    .is_some_and(|key| key.starts_with("npc_dota_badguys_tower2"))
        })
        .collect();
    expect(
        second_towers.len(),
        Expected::contract("all three Dire tier-2 towers stand", 3),
    );
    for tower in second_towers {
        stage.cheat(Cheat::Destroy {
            target: Target::Unit(tower.id),
        });
    }
    stage.ticks(30);
    let outpost = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::Outpost && unit.team == Team::Dire)
        .expect("a Dire Outpost");
    visit_spot(&mut stage, outpost.pos, [-260, 0]);
    let red = stage.colored_above(outpost.pos, 0, 170, is_dire_red);
    stage.order(Action::Follow(outpost.id));
    let mut is_taken = false;
    for _ in 0..460 {
        stage.ticks(1);
        if stage
            .world_view()
            .unit(outpost.id)
            .is_some_and(|unit| unit.team == Team::Radiant)
        {
            is_taken = true;
            break;
        }
    }
    stage.ticks(40);
    let cyan = stage.colored_above(outpost.pos, 0, 170, is_radiant_cyan);
    stage.expect_heard(&[("Outpost.Channel", 1), ("Outpost.Captured", 1)]);
    expect(
        is_taken,
        Expected::contract("Outpost changes side to Radiant", true),
    );
    expect(
        (red > 1_000, cyan > 1_000, red, cyan),
        Expected::contract(
            "Outpost glows red for Dire before capture and cyan for Radiant afterward",
            (true, true, red, cyan),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-021: the pedestal of a Tormentor is scenery that never opens"]
fn the_ground_under_a_tormentor_is_open_and_alight_until_it_is_heard_to_fall() {
    use dotaoss_proto::{Cheat, CheatGameTime, HeroId, Target, UnitKind, Vec2};

    let mut stage = super::bodies::stage::Stage::in_practice(HeroId::MARS);
    stage.cheat(Cheat::StartGame);
    stage.cheat(Cheat::AllVision { on: true });
    let time = CheatGameTime::new(1_200).expect("20:00 game time");
    stage.cheat(Cheat::SetGameTime { seconds: time });
    for night in [true, false] {
        stage.cheat(Cheat::TimeOfDay { night });
    }
    visit_spot(&mut stage, dotaoss_core::TORMENTOR_DAY_CHASM, [-350, 0]);
    stage.ticks(150);
    let cube = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::Tormentor)
        .expect("Tormentor spawns");
    visit_spot(&mut stage, cube.pos, [-350, 0]);
    let ring = Vec2::from_ints(cube.pos.x.raw >> 16, (cube.pos.y.raw >> 16) - 230);
    let open = stage.colored_above(ring, 0, 45, is_radiant_cyan);
    stage.cheat(Cheat::Destroy {
        target: Target::Unit(cube.id),
    });
    stage.ticks(90);
    let shut = stage.colored_above(ring, 0, 45, is_radiant_cyan);
    stage.expect_heard(&[("Miniboss.Tormenter.Death", 1)]);
    expect(
        (shut < 100, open > 900, open, shut),
        Expected::contract(
            "Tormentor pedestal runes glow cyan while Tormentor lives and go dark when slain",
            (true, true, open, shut),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-012c: a model of the map wears its first skin whichever side it belongs to"]
fn the_twin_gate_of_dire_ground_burns_red_and_is_heard_to_carry_a_hero() {
    use dotaoss_proto::UnitKind;
    use gemdota_engine::api::Action;

    let mut stage = objective_stage(960);
    let gate = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::TwinGate && (unit.pos.y.raw >> 16) > 9_000)
        .expect("Dire Twin Gate");
    visit_spot(&mut stage, gate.pos, [-260, 0]);
    let red = stage.colored_above(gate.pos, 0, 110, is_dire_red);
    let cyan = stage.colored_above(gate.pos, 0, 110, is_radiant_cyan);
    stage.order(Action::Follow(gate.id));
    let mut is_through = false;
    for _ in 0..260 {
        stage.ticks(1);
        if stage.heard("TwinGate.Teleport.Appear") > 0 {
            is_through = true;
            break;
        }
    }
    stage.expect_heard(&[("TwinGate.Channel", 1)]);
    expect(
        is_through,
        Expected::contract("Twin Gate teleport completion is heard", true),
    );
    expect(
        (red + cyan > 300, red > cyan, red, cyan),
        Expected::contract(
            "the Dire Twin Gate burns red rather than Radiant cyan",
            (true, true, red, cyan),
        ),
    );
}
