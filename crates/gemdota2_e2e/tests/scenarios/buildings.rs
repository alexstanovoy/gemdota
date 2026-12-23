//! The buildings of the map as a player sees them: at the height and in the pose build 7029 has
//! each in, drawn from its assets on native Vulkan and in headless Chromium WebGPU.
use super::{
    attack_projectiles::attack_pack_dir,
    deterministic_capture::{capture_out_dir, native_harness},
};
use gemdota2_testkit::{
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
