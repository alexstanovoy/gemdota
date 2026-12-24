//! What becomes of the looks of units as a player sees it: forms, bodies that are gone for a while,
//! faces, and what the world shows of last hits and marks on the map, drawn from the assets of build
//! 7029 on native Vulkan and in headless Chromium WebGPU.
use super::{
    attack_projectiles::{pixel_of, summary},
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use gemdota2_cooker::{HeroSelection, options_from_replay};
use gemdota2_testkit::{
    Expected,
    capture::{
        CaptureBackend, EffectSnapshot, FrameCapture, FrameSpec, NativeHarness, ParityPolicy,
        UnitSnapshot, WebHarness, compare_captures,
        looks::{
            self, BODY_STAGES, FACE_STAGES, FORM_STAGES, GROUND_STAGES, LookMoment, LookStage,
            NEWS_STAGES, face_spec, ground_spec, news_spec,
        },
        save_comparison_artifacts, save_json, save_png,
    },
    expect, resolve_dota_dir,
};
use std::{collections::BTreeMap, fmt::Debug, path::PathBuf, sync::OnceLock};

/// Stages that are drawn together, once for every test that looks at them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Forms,
    Bodies,
    Faces,
    News,
    Ground,
}

impl Group {
    const ALL: [Self; 5] = [
        Self::Forms,
        Self::Bodies,
        Self::Faces,
        Self::News,
        Self::Ground,
    ];

    fn specs(self, native: &NativeHarness) -> Vec<FrameSpec> {
        let pack = looks_pack_dir(native);
        let changes = |stages: &[LookStage]| -> Vec<FrameSpec> {
            let moments =
                |stage| LookMoment::ALL.map(|moment| LookStage::spec(stage, moment, pack));
            stages.iter().flat_map(moments).collect()
        };
        match self {
            Self::Forms => changes(&FORM_STAGES),
            Self::Bodies => changes(&BODY_STAGES),
            Self::Faces => {
                let stages = FACE_STAGES.into_iter();
                stages
                    .map(|(id, portrait)| face_spec(id, portrait, pack))
                    .collect()
            }
            Self::News => {
                let stages = NEWS_STAGES.iter();
                stages.map(|(id, _)| news_spec(id, pack)).collect()
            }
            Self::Ground => {
                let stages = GROUND_STAGES.iter();
                stages.map(|(id, _)| ground_spec(id, pack)).collect()
            }
        }
    }

    /// The frames of the group on native Vulkan, by the names of their stages.
    fn frames(self) -> &'static BTreeMap<String, FrameCapture> {
        static FRAMES: [OnceLock<BTreeMap<String, FrameCapture>>; Group::ALL.len()] =
            [const { OnceLock::new() }; Group::ALL.len()];
        FRAMES[self as usize].get_or_init(|| {
            let native = native_harness();
            let specs = self.specs(native);
            let _gpu = super::gpu_permit();
            let frames = native.capture_batch(&specs).expect("capture the looks");
            let frames = specs.into_iter().map(|spec| spec.id).zip(frames).collect();
            save(&frames);
            frames
        })
    }
}

/// The pack of these stages. The random numbers of an effect start from its place in a pack, so what
/// is compared with the film of a spell must not share one that grows with them.
pub(super) fn looks_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let recorded = summary("looks", looks::replay());
        let mut options = options_from_replay(resolve_dota_dir(), &recorded);
        options.heroes = HeroSelection::List(looks::staged_heroes().into_iter().collect());
        options.include_audio = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

/// For whoever wants to look at the frames beside those of the game.
fn save(frames: &BTreeMap<String, FrameCapture>) {
    let Some(out) = capture_out_dir().map(|out| out.join("looks")) else {
        return;
    };
    std::fs::create_dir_all(&out).expect("make a directory");
    for (id, frame) in frames {
        let path = out.join(id).with_extension("png");
        let [width, height] = frame.meta.viewport;
        save_png(&path, width, height, &frame.rgba8).expect("write a frame");
        save_json(&path.with_extension("json"), frame).expect("write what is known of a frame");
    }
}

/// A part of the screen: the pixel at its top left, and its size.
type Area = [u32; 4];

/// The portrait of the HUD, clear of the numbers beside it.
const PORTRAIT: Area = [540, 940, 78, 100];
/// All around the body the camera is on, and those next to it.
const STAGE: Area = [760, 330, 480, 310];

fn pixels(
    frame: &FrameCapture,
    [left, top, width, height]: Area,
) -> impl Iterator<Item = [i32; 3]> {
    let across = frame.meta.viewport[0];
    let rows = top..top + height;
    let places =
        rows.flat_map(move |y| (left..left + width).map(move |x| (y * across + x) as usize));
    places.map(|at| [0, 1, 2].map(|channel| i32::from(frame.rgba8[at * 4 + channel])))
}

fn count(frame: &FrameCapture, area: Area, is_it: impl Fn([i32; 3]) -> bool) -> usize {
    pixels(frame, area).filter(|&pixel| is_it(pixel)).count()
}

/// How many pixels of an area have a colour that is all but gone from it in another frame.
fn lost(from: &FrameCapture, to: &FrameCapture, area: Area) -> usize {
    let shades = |frame| {
        let mut shades = [0_usize; 512];
        for [r, g, b] in pixels(frame, area) {
            shades[(r / 32 * 64 + g / 32 * 8 + b / 32) as usize] += 1;
        }
        shades
    };
    let shades = shades(from).into_iter().zip(shades(to));
    let lost = shades.filter(|(before, after)| after * 8 < *before);
    lost.map(|(before, _)| before).sum()
}

/// Tells what was seen, where it is not as it should be.
pub(super) fn hold(rule: &'static str, holds: bool, seen: impl Debug) {
    let seen = (!holds).then(|| format!("{seen:?}"));
    expect(seen, Expected::contract(rule, None));
}

/// The frames of a stage before, during and after its spell.
fn moments(group: Group, stage: &LookStage) -> [&'static FrameCapture; 3] {
    let frames = group.frames();
    LookMoment::ALL.map(|moment| &frames[&stage.name(moment)])
}

/// Who the stage is about, as they are in a frame.
fn subject<'a>(stage: &LookStage, frame: &'a FrameCapture) -> &'a UnitSnapshot {
    let mut units = frame.world.units.iter();
    let unit = units.find(|unit| unit.template.as_deref() == Some(stage.subject()));
    unit.expect("the subject of the stage")
}

#[test]
fn a_form_is_as_large_as_in_the_game_and_gives_the_body_back() {
    let sizes = FORM_STAGES.each_ref().map(|stage| {
        let frames = moments(Group::Forms, stage);
        let sizes = frames.map(|frame| {
            let unit = subject(stage, frame);
            hold("the body is drawn", unit.drawn, stage.spell.id);
            (i64::from(unit.scale_q16) * 10_000 + 32_768) >> 16
        });
        (stage.spell.id, sizes)
    });
    expect(
        sizes,
        Expected::contract(
            "ten-thousandths of their models that the bodies of build 7029 were read to have",
            [
                ("dragon_knight_elder_dragon_form", [9408, 11290, 9408]),
                ("terrorblade_metamorphosis", [12320, 11088, 12320]),
                ("bex_howling_mass", [11200; 3]),
                ("lone_druid_true_form", [8848, 7963, 8848]),
                ("lion_voodoo", [11200; 3]),
            ],
        ),
    );
}

#[test]
fn a_form_takes_the_place_of_the_body_in_the_world_and_on_the_portrait_until_it_ends() {
    for stage in &FORM_STAGES {
        let [before, during, after] = moments(Group::Forms, stage);
        let id = stage.spell.id;
        let [taken, back] = [during, after].map(|frame| lost(before, frame, PORTRAIT));
        hold("the portrait changes", taken > 2000, (id, taken));
        hold("the portrait comes back", back < 40, (id, back));
        let shown = lost(during, before, STAGE);
        let taken = lost(before, during, STAGE);
        // Who rolls away comes to other ground.
        if before.camera.eye_q16 == after.camera.eye_q16 {
            let back = lost(before, after, STAGE);
            hold("the body comes back", taken > 2 * back, (id, taken, back));
        } else {
            hold("the form is there", shown > 5000, (id, shown));
        }
    }
}

/// Petals lie strewn over the edge of a path. The dirt over most of them has a later place in the
/// order of the map.
#[test]
fn what_lies_on_the_ground_lies_there_in_the_order_of_the_map() {
    const PATH: Area = [968, 44, 42, 42];
    let lane = &Group::Ground.frames()["ground_lane"];
    let petals = count(lane, PATH, |[red, _, blue]| blue > red);
    let faint = count(lane, PATH, |[red, _, blue]| blue > red - 20);
    hold("no petal lies over the dirt", petals < 12, petals);
    hold("petals show through it", faint > 80, faint);
}

/// The ears of tall grass are light, and nothing else there is.
#[test]
fn tall_stalks_stand_before_the_blades_around_them() {
    const TUFT: Area = [1400, 830, 50, 50];
    let radiant = &Group::Ground.frames()["ground_radiant"];
    let ears = count(radiant, TUFT, |[red, _, _]| red > 120);
    hold("the ears of the grass are seen", ears > 60, ears);
}

/// Nobody can touch who slashes about, but all can see them, in the game as here.
#[test]
fn a_banished_body_is_gone_until_it_returns_while_its_portrait_stays() {
    let drawn = BODY_STAGES.each_ref().map(|stage| {
        let frames = moments(Group::Bodies, stage);
        let drawn = frames.map(|frame| subject(stage, frame).drawn);
        let [before, during, after] = frames;
        let id = stage.spell.id;
        let [away, back] = [during, after].map(|frame| lost(before, frame, PORTRAIT));
        hold("the portrait stays", away < 300, (id, away));
        hold("the portrait is as before", back < 40, (id, back));
        let gone = lost(before, during, STAGE);
        if drawn[1] {
            hold("the body stays", gone < 300, (id, gone));
        } else {
            let missing = lost(before, after, STAGE);
            hold("the body is gone", gone > 2500, (id, gone));
            hold("the body is back", missing < 100, (id, missing));
        }
        (id, drawn)
    });
    expect(
        drawn,
        Expected::contract(
            "whose bodies build 7029 was filmed to show before, during and after a spell",
            [
                ("riki_tricks_of_the_trade", [true, false, true]),
                (
                    "obsidian_destroyer_astral_imprisonment",
                    [true, false, true],
                ),
                ("juggernaut_omni_slash", [true; 3]),
            ],
        ),
    );
}

fn is_white([r, g, b]: [i32; 3]) -> bool {
    r.min(g).min(b) > 150
}

fn face(name: &str) -> &'static FrameCapture {
    &Group::Faces.frames()[&format!("face_{name}")]
}

/// Their eyes lie under a card that shades them from the lid down, and is clear below.
#[test]
fn eyes_under_a_shade_show_their_iris_and_their_white() {
    let is_amber = |[r, g, b]: [i32; 3]| r > 130 && r - b > 90 && (70..190).contains(&g);
    let marci = [[564, 993, 13, 8], [588, 992, 10, 8]];
    for eye in marci {
        let white = count(face("marci"), eye, is_white);
        hold("the eye has its white", white > 15, (eye, white));
    }
    let amber = count(face("marci"), marci[0], is_amber);
    hold("the eye has its iris", amber > 30, amber);
    let white = count(face("bex"), [595, 966, 10, 6], is_white);
    hold("the eye has its white", white > 5, white);
}

/// Of heroes whose eyes have no such card.
#[test]
fn eyes_without_a_shade_are_not_black_either() {
    let eyes = [
        ("windrunner", [583, 972, 9, 3]),
        ("vengefulspirit", [589, 981, 8, 3]),
        ("templar_assassin", [576, 972, 6, 3]),
    ];
    for (name, eye) in eyes {
        let lit = count(face(name), eye, |[r, g, b]| 30 * r + 59 * g + 11 * b > 5500);
        let all = (eye[2] * eye[3]) as usize;
        hold("the eye is lit", lit * 2 > all, (name, lit, all));
    }
}

/// By the scenes of their own that build 7029 plays on portraits.
#[test]
fn portraits_blink_and_open_their_eyes_again() {
    // What is between the lids is as blue as it is red, unlike the skin and the lashes.
    let is_eye = |[r, g, b]: [i32; 3]| b + 8 >= r && 30 * r + 59 * g + 11 * b > 6000;
    let open = |name| count(face(name), [562, 979, 10, 4], is_eye);
    let seen = [
        "monkey_king",
        "monkey_king_blinks",
        "monkey_king_looks_again",
    ]
    .map(open);
    let [before, shut, after] = seen;
    let blinks = before >= 3 && shut == 0 && after >= 3;
    hold("the eye shuts and opens again", blinks, seen);
    let white = |name| count(face(name), [595, 966, 10, 6], is_white);
    let seen = ["bex", "bex_blinks"].map(white);
    hold("the eye shuts", seen[0] > 5 && seen[1] == 0, seen);
}

fn news(name: &str) -> &'static FrameCapture {
    &Group::News.frames()[&format!("news_{name}")]
}

/// The one effect of a system in a frame.
fn effect<'a>(frame: &'a FrameCapture, system: &str) -> &'a EffectSnapshot {
    let mut effects = frame.effects.iter().filter(|effect| effect.root == system);
    let effect = effects
        .next()
        .unwrap_or_else(|| panic!("{system} in {}", frame.meta.id));
    hold(
        "no more than one of a system",
        effects.next().is_none(),
        system,
    );
    effect
}

/// So many pixels around where a frame shows a point of the world, `above` it.
fn around(frame: &FrameCapture, point: [f32; 3], above: i32, reach: i32) -> Area {
    let [x, y] = pixel_of(point, frame);
    let side = reach as u32 * 2;
    [(x - reach) as u32, (y - above - reach) as u32, side, side]
}

#[test]
fn coins_fly_from_a_creep_that_falls_to_a_last_hit() {
    let fell = news("coins");
    let coins = effect(fell, "particles/generic_gameplay/lasthit_coins.vpcf");
    let thrown = coins.draws.iter().map(|draw| draw.count).max();
    expect(
        thrown,
        Expected::contract("coins that build 7029 throws", Some(5)),
    );
    let is_gold = |[r, g, b]: [i32; 3]| r > 170 && g > 110 && b < 110 && r - b > 90;
    let area = around(fell, coins.points[0], 40, 70);
    let [before, now] = ["before_coins", "coins"].map(|name| count(news(name), area, is_gold));
    hold("gold flies up", now > before + 200, (before, now));
}

#[test]
fn a_mark_on_the_map_stands_where_it_was_set_with_the_sign_of_its_kind() {
    let gone = news("ping_gone");
    let marks = gone
        .effects
        .iter()
        .filter(|effect| effect.root.contains("/ping_"));
    expect(
        marks.count(),
        Expected::contract("no mark whose time is over", 0),
    );
    let is_blue = |[r, _, b]: [i32; 3]| b - r > 90;
    let is_bright = |[r, g, b]: [i32; 3]| r.min(g).min(b) > 200;
    let is_red = |[r, g, _]: [i32; 3]| r - g > 120;
    // At least so many pixels on the ground, white ones in the sign over it, and red ones there.
    let kinds = [
        ("ping", "ping_world", [2500, 150, 0]),
        ("ping_danger", "ping_danger_x", [1200, 0, 0]),
        ("ping_on_my_way", "ping_waypoint", [0, 0, 250]),
    ];
    for (name, system, least) in kinds {
        let frame = news(name);
        let mark = effect(frame, &format!("particles/ui_mouseactions/{system}.vpcf"));
        let [ground, over] = [mark.points[0], mark.points[1]];
        let [ground, over] = [around(frame, ground, 0, 45), around(frame, over, 0, 18)];
        let seen = [
            count(frame, ground, is_blue),
            count(frame, over, is_bright),
            count(frame, over, is_red),
        ];
        let is_shown = seen
            .iter()
            .zip(least)
            .all(|(&seen, least)| seen >= least && (least > 0 || seen < 100));
        hold(
            "the mark has the look of its kind",
            is_shown,
            (name, seen, least),
        );
        let before = count(gone, ground, is_blue) + count(gone, over, is_red);
        hold("nothing is left of the mark", before == 0, (name, before));
    }
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn looks_are_alike_on_native_vulkan_and_chromium_webgpu() {
        let native = native_harness();
        let out = capture_out_dir();
        let frames: Vec<_> = Group::ALL
            .map(Group::frames)
            .into_iter()
            .flatten()
            .collect();
        let mut specs: Vec<_> = Group::ALL
            .map(|group| group.specs(native))
            .into_iter()
            .flatten()
            .collect();
        specs.sort_by(|a, b| a.id.cmp(&b.id));
        let mut frames = frames;
        frames.sort_by_key(|(id, _)| *id);
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web
            .capture_batch(&specs)
            .expect("capture the looks in the browser");
        let mut failures = Vec::new();
        for ((id, native), web) in frames.iter().zip(&web) {
            let compared = compare_captures(native, web, &ParityPolicy::native_vs_web());
            if let Some(out) = &out {
                save_comparison_artifacts(out, id, native, web, &compared)
                    .expect("write the comparison");
            }
            failures.extend(compared.failures.iter().map(|why| format!("{id}: {why}")));
        }
        expect(
            failures,
            Expected::contract(
                "the browser draws the same units, faces, effects and pixels as the desktop",
                Vec::<String>::new(),
            ),
        );
    }
}
