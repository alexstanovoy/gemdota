//! Bex as a ball: how high it lies, how it rolls and what its mouths do.
use super::*;
use std::f64::consts::{PI, TAU};

const BEX: &str = "npc_dota_hero_bex";
/// `dota_hero_blob_ball_radius`, in world units.
const RADIUS: f64 = 130.0;

/// She becomes a ball and rolls more than once around, away from the other hero.
fn rolling() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(|| {
        Played::record([HeroId::BEX, HeroId::AXE], 300, |played| {
            played.cast("bex_howling_mass", Target::None);
            played.until("a ball", |unit| wears(unit, "modifier_bex_howling_mass"));
            played.step(7);
            played.mark("rises");
            played.step(23);
            played.mark("rests");
            let from = played.first_hero().pos;
            let away = dotaoss_proto::Vec2::from_ints((from.x.raw >> 16) - 1_600, from.y.raw >> 16);
            order(&mut played.first, Action::Move(away));
            // It still goes on a little the way it went before.
            played.until("the way back", |unit| {
                unit.pos.x.raw < from.x.raw - (40 << 16)
            });
            played.mark("sets_out");
            let from = played.first_hero().pos;
            for (name, turns) in [("quarter", 0.25), ("half", 0.5), ("whole", 1.0)] {
                let far = TAU * RADIUS * turns;
                played.until(name, |unit| {
                    let way = [unit.pos.x.raw - from.x.raw, unit.pos.y.raw - from.y.raw];
                    let [x, y] = way.map(|v| f64::from(v) / 65536.0);
                    x.hypot(y) >= far
                });
                played.mark(name);
            }
            played.step(10);
        })
    })
}

/// How far the first hero went between these moments, in world units.
fn way(recording: &Recording, from: u32, to: u32) -> f64 {
    let spots: Vec<_> = recording.path.range(from..=to).map(|(_, at)| *at).collect();
    let steps = spots.windows(2);
    steps
        .map(|pair| (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]))
        .sum()
}

fn turn(frame: &FrameCapture) -> [f64; 4] {
    let turn = unit(frame, BEX).turn_q16.expect("a ball that rolls");
    turn.map(|part| f64::from(part) / 65536.0)
}

/// By how much one turn differs from another, from none to half a turn.
fn between(one: [f64; 4], other: [f64; 4]) -> f64 {
    let dot: f64 = one.iter().zip(other).map(|(one, other)| one * other).sum();
    2.0 * dot.abs().min(1.0).acos()
}

/// How a ball that went this far is turned against how it set out, from none to half a turn.
fn turned_by(way: f64) -> f64 {
    let turned = (way / RADIUS).rem_euclid(TAU);
    turned.min(TAU - turned)
}

#[test]
fn a_ball_goes_once_around_on_a_way_as_long_as_its_girth() {
    let recording = rolling();
    let shots = [
        recording.shot("ball_sets_out", "sets_out", None),
        recording.shot("ball_quarter", "quarter", Some(20)),
        recording.shot("ball_half", "half", Some(20)),
        recording.shot("ball_whole", "whole", Some(20)),
    ];
    let frames = shoot(recording, &shots);
    let first = turn(&frames["ball_sets_out"]);
    let set_out = recording.marks["sets_out"].tick;
    for (name, mark, wanted) in [
        ("ball_quarter", "quarter", PI / 2.0),
        ("ball_half", "half", PI),
        ("ball_whole", "whole", 0.0),
    ] {
        let way = way(recording, set_out, recording.marks[mark].tick);
        let turned = between(first, turn(&frames[name]));
        let is_right = (turned - turned_by(way)).abs() < 0.06;
        hold("by its way over its radius", is_right, (name, turned, way));
        // It goes on for less than two ticks past each mark.
        let is_there = (turned - wanted).abs() < 0.3;
        hold("817 units are one turn", is_there, (name, turned));
    }
}

/// It is held as high over the ground as it is wide, but for what sinks into it, in world units.
#[test]
fn a_ball_rises_to_where_it_lies_in_half_a_second() {
    let recording = rolling();
    let shots = [
        recording.shot("ball_rises", "rises", Some(7)),
        recording.shot("ball_rests", "rests", Some(30)),
        recording.shot("ball_rises_after_jump", "rises", None),
    ];
    let frames = shoot(recording, &shots);
    let height = |name: &str| f64::from(unit(&frames[name], BEX).lift_q16) / 65536.0;
    let rising = height("ball_rises");
    hold(
        "220 units a second for seven or eight ticks",
        (50.0..60.0).contains(&rising),
        rising,
    );
    expect(
        height("ball_rises_after_jump"),
        Expected::self_check("a jump shows what watching does", rising),
    );
    expect(
        height("ball_rests"),
        Expected::contract(
            "dota_hero_blob_ball_radius and dota_hero_blob_ball_vertical_offset",
            110.0,
        ),
    );
}

/// How the ball is turned follows from all of its way, so it is no matter from where a viewer comes to
/// a moment of it.
#[test]
fn a_ball_is_turned_the_same_after_any_jump_and_when_watched_all_the_way() {
    let recording = rolling();
    let from_start = recording.marks["whole"].tick - recording.marks["rests"].tick;
    let shots = [
        recording.shot("ball_watched", "whole", Some(from_start)),
        recording.shot("ball_jumped", "whole", None),
        recording.shot("ball_jumped_back", "quarter", None),
        recording.shot("ball_rolled_on", "whole", Some(10)),
        recording.shot("ball_jumped_again", "whole", None),
    ];
    let frames = shoot(recording, &shots);
    let watched = turn(&frames["ball_watched"]);
    for name in ["ball_jumped", "ball_rolled_on", "ball_jumped_again"] {
        expect(
            turn(&frames[name]),
            Expected::self_check("a jump shows what watching does", watched),
        );
    }
    let is_elsewhere = between(watched, turn(&frames["ball_jumped_back"])) > 1.0;
    hold("a quarter is not a whole", is_elsewhere, watched);
    let [jumped, again] = ["ball_jumped", "ball_jumped_again"].map(|name| &frames[name]);
    let picture = [0, 0, VIEWPORT[0], VIEWPORT[1]];
    expect(
        changed(jumped, again, picture),
        Expected::self_check("the same moment is the same picture", 0),
    );
}

/// Its mouths gape as it shrieks and snap as it swallows, and else its own animation moves them.
#[test]
fn a_ball_opens_its_mouths_to_shriek_and_to_swallow() {
    let recording = Played::record([HeroId::BEX, HeroId::AXE], 100, |played| {
        played.cast("bex_howling_mass", Target::None);
        played.until("a ball", |unit| wears(unit, "modifier_bex_howling_mass"));
        played.step(30);
        played.mark("quiet");
        let ahead = played.first_hero().pos;
        let ahead = dotaoss_proto::Vec2::from_ints((ahead.x.raw >> 16) + 300, ahead.y.raw >> 16);
        played.cast("bex_shriek", Target::Pos(ahead));
        played.until("a shriek", |unit| wears(unit, "modifier_bex_shriek_radial"));
        played.step(15);
        played.mark("shrieks");
        played.until("silence", |unit| !wears(unit, "modifier_bex_shriek_radial"));
        played.cast("bex_engorge", Target::None);
        played.until("a meal", |unit| wears(unit, "modifier_bex_engorge"));
        played.step(15);
        played.mark("swallows");
        played.step(10);
    });
    let shots = [
        recording.shot("ball_quiet", "quiet", Some(10)),
        recording.shot("ball_shrieks", "shrieks", Some(20)),
        recording.shot("ball_swallows", "swallows", Some(20)),
        recording.shot("ball_swallows_after_jump", "swallows", None),
    ];
    let frames = shoot(&recording, &shots);
    let mouths = |name: &str| {
        let poses = &unit(&frames[name], BEX).poses_q16;
        ["biting", "shriek"].map(|pose| poses.get(pose).map(|value| value >> 16))
    };
    let shown = [
        "ball_quiet",
        "ball_shrieks",
        "ball_swallows",
        "ball_swallows_after_jump",
    ];
    let bites = [Some(-1), Some(0)];
    expect(
        shown.map(mouths),
        Expected::contract(
            "the code of the ball sets the pose parameters biting and shriek by its modifiers",
            [[Some(0), Some(0)], [Some(0), Some(1)], bites, bites],
        ),
    );
}

const SKIN_UNIT: f32 = 65536.0;

fn skinned_vertex(
    place: [f32; 3],
    skin: &gemdota_assets::model::Weights,
    pose: &[gemdota_render::Bone],
) -> [f32; 3] {
    let mut sum = [0.0_f32; 3];
    for (joint, weight) in skin.joints.iter().zip(skin.weights) {
        let Some(bone) = pose.get(usize::from(*joint)) else {
            continue;
        };
        let weight = f32::from(weight) / 32768.0;
        for (row, axis) in bone.0.iter().zip(&mut sum) {
            let [x, y, z, w] = row.map(|part| part as f32 / SKIN_UNIT);
            *axis += weight * (x * place[0] + y * place[1] + z * place[2] + w);
        }
    }
    sum
}

/// How many times as far from the middle the farthest twentieth of a skin is as its half.
fn skin_stretch(skin: &[[f32; 3]]) -> f32 {
    let count = skin.len() as f32;
    let middle = [0, 1, 2].map(|axis| skin.iter().map(|at| at[axis]).sum::<f32>() / count);
    let far = |at: &[f32; 3]| {
        (0..3)
            .map(|axis| (at[axis] - middle[axis]).powi(2))
            .sum::<f32>()
    };
    let mut distances: Vec<f32> = skin.iter().map(|at| far(at).sqrt()).collect();
    distances.sort_by(f32::total_cmp);
    distances[distances.len() * 19 / 20] / distances[distances.len() / 2]
}

fn ball_stretches(stage: &super::stage::Stage, id: dotaoss_proto::EntityId) -> [f32; 2] {
    let client = stage.screen.presenter.client();
    let pose = client.actor_pose_palette(id).expect("a pose");
    let actor = client
        .live_animated_actors()
        .find(|actor| actor.rig.roll.is_some())
        .expect("a rolling ball");
    let model = client.model(actor.rig.model).expect("its model");
    let (mut made, mut posed) = (Vec::new(), Vec::new());
    for buffer in model.meshes.iter().flat_map(|mesh| &mesh.buffers) {
        for index in 0..buffer.positions.len() {
            let (Some(place), Some(skin)) = (buffer.positions.get(index), buffer.skin.get(index))
            else {
                continue;
            };
            let place = place.map(|axis| axis as f32 / SKIN_UNIT);
            made.push(place);
            posed.push(skinned_vertex(place, skin, &pose));
        }
    }
    [skin_stretch(&made), skin_stretch(&posed)]
}

#[test]
#[ignore = "red: GD-G03-005: the ball of Bex sags as if it always stood upright, however it has rolled"]
fn the_howling_mass_stays_round_as_it_rolls() {
    let mut stage = super::stage::Stage::against(HeroId::BEX, HeroId::AXE, [500, 0]);
    stage.cast("bex_howling_mass", Target::None);
    stage.ticks(50);
    let heard = stage.heard("Hero_Bex.HowlingMass.Loop") > 0;
    expect(heard, Expected::contract("the rolling loop is heard", true));
    stage.expect_aloud(0.05);
    let me = stage.own().id;
    let mut worst = 0.0_f32;
    let mut made = 0.0_f32;
    for offset in [[300, -60], [-300, 200], [200, 200]] {
        let place = stage.spot(offset);
        stage.order(Action::Move(place));
        stage.ticks(18);
        let [authored, posed] = ball_stretches(&stage, me);
        made = authored;
        worst = worst.max(posed);
    }
    expect(
        (worst, made, worst < made * 1.1),
        Expected::contract(
            "rolling stretches the ball no more than ten percent beyond its authored shape",
            (worst, made, true),
        ),
    );
}
