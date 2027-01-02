//! What becomes of the looks of units as a player sees it: forms, bodies that are gone for a while,
//! faces, and what the world shows of last hits and marks on the map, drawn from the assets of build
//! 7029 on native Vulkan and in headless Chromium WebGPU.
use super::{
    attack_projectiles::{pixel_of, summary},
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
};
use gemdota_cooker::{HeroSelection, options_from_replay};
use gemdota_testkit::{
    Expected,
    capture::{
        CaptureBackend, EffectSnapshot, FrameCapture, FrameSpec, NativeHarness, ParityPolicy,
        UnitSnapshot, WebHarness, compare_captures,
        looks::{
            self, BODY_STAGES, FACE_STAGES, FORM_STAGES, GROUND_STAGES, LookMoment, LookStage,
            NEWS_STAGES,
            copies::{COAT_STAGES, COPY_STAGES, SIDES, copy_spec},
            face_spec, ground_spec, news_spec,
            rows::{CORPSE_STAGES, ROW_STAGES},
            worn::{WORN_STAGES, worn_spec},
        },
        save_comparison_artifacts, save_json, save_png,
    },
    expect, resolve_dota_dir,
};
use std::{collections::BTreeMap, fmt::Debug, path::PathBuf, sync::OnceLock};

mod copies;
mod rows;
mod worn;

/// Stages that are drawn together, once for every test that looks at them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Forms,
    Rows,
    Corpses,
    Bodies,
    Faces,
    News,
    Ground,
    Copies,
    Worn,
}

impl Group {
    const ALL: [Self; 9] = [
        Self::Forms,
        Self::Rows,
        Self::Corpses,
        Self::Bodies,
        Self::Faces,
        Self::News,
        Self::Ground,
        Self::Copies,
        Self::Worn,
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
            Self::Rows => {
                let moments = [LookMoment::Before, LookMoment::During];
                let stages = ROW_STAGES.iter().map(|row| row.look);
                stages
                    .flat_map(|look| moments.map(|moment| look.spec(moment, pack)))
                    .collect()
            }
            Self::Corpses => CORPSE_STAGES
                .iter()
                .flat_map(|stage| {
                    let [id, plain] = stage.names();
                    let of = |look: LookStage, id| FrameSpec {
                        id,
                        ..look.spec(LookMoment::After, pack)
                    };
                    [of(stage.look, id), of(stage.plain(), plain)]
                })
                .collect(),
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
            Self::Copies => {
                let sides = |(stage, moment)| {
                    (0..SIDES.len()).map(move |side| copy_spec(stage, moment, side, pack))
                };
                let moments = [LookMoment::Before, LookMoment::During];
                let stages = COPY_STAGES.iter();
                let stages = stages.flat_map(|stage| moments.map(|moment| (stage, moment)));
                let coats = COAT_STAGES.iter();
                let coats = coats.flat_map(|stage| moments.map(|moment| stage.spec(moment, pack)));
                stages.flat_map(sides).chain(coats).collect()
            }
            Self::Worn => {
                let stages = WORN_STAGES.iter();
                stages.map(|stage| worn_spec(stage, pack)).collect()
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

/// The material of the form has the colour of its shine and of its detail from expressions, not as
/// numbers.
#[test]
fn the_shoulders_of_terrorblades_form_are_as_blue_on_the_portrait_as_in_the_game() {
    const SHOULDERS: Area = [540, 1015, 75, 23];
    const FILMED: f64 = 0.38;
    let stage = FORM_STAGES
        .iter()
        .find(|stage| stage.spell.id == "terrorblade_metamorphosis");
    let [_, during, _] = moments(Group::Forms, stage.expect("the form"));
    let sums = pixels(during, SHOULDERS).fold([0; 2], |[red, blue], [r, _, b]| [red + r, blue + b]);
    let share = f64::from(sums[0]) / f64::from(sums[1]);
    hold("red to blue", (share - FILMED).abs() < 0.1, (share, FILMED));
}

/// The bare ground behind each form, by its spell.
fn grounds() -> &'static BTreeMap<String, FrameCapture> {
    static GROUNDS: OnceLock<BTreeMap<String, FrameCapture>> = OnceLock::new();
    GROUNDS.get_or_init(|| {
        let native = native_harness();
        let ground = |stage: &LookStage| {
            let [_, during, _] = moments(Group::Forms, stage);
            let at = subject(stage, during)
                .pos_q16
                .map(|part| (part + (1 << 15)) >> 16);
            LookStage::ground(stage.spell.id, at, looks_pack_dir(native))
        };
        let specs = FORM_STAGES.each_ref().map(ground);
        let _gpu = super::gpu_permit();
        let frames = native.capture_batch(&specs).expect("capture the ground");
        let grounds = specs.into_iter().map(|spec| spec.id).zip(frames).collect();
        save(&grounds);
        grounds
    })
}

/// The longest run of what is there, over gaps of up to four pixels.
fn longest_run(is_there: impl Iterator<Item = bool>) -> usize {
    let (mut longest, mut began, mut last) = (0, None, 0);
    for (at, _) in is_there.enumerate().filter(|(_, is_there)| *is_there) {
        if at > last + 5 {
            began = None;
        }
        last = at;
        longest = longest.max(at + 1 - *began.get_or_insert(at));
    }
    longest
}

/// Whether each pixel of an area is covered by something that is not there in another frame.
fn covered(frame: &FrameCapture, ground: &FrameCapture, area: Area) -> Vec<bool> {
    let pairs = pixels(frame, area).zip(pixels(ground, area));
    pairs
        .map(|(with, without)| (0..3).any(|part| (with[part] - without[part]).abs() > 48))
        .collect()
}

/// A mask of so many columns with everything within so many pixels of what is in it.
fn spread(mask: &[bool], columns: usize, by: usize) -> Vec<bool> {
    let reach = |at: usize, end: usize| at.saturating_sub(by)..(at + by + 1).min(end);
    let along = mask.chunks(columns).flat_map(|row| {
        (0..columns).map(move |column| reach(column, columns).any(|column| row[column]))
    });
    let along: Vec<_> = along.collect();
    let rows = mask.len() / columns;
    let places = (0..rows).flat_map(|row| (0..columns).map(move |column| (row, column)));
    places
        .map(|(row, column)| reach(row, rows).any(|row| along[row * columns + column]))
        .collect()
}

/// What of a mask is thick: not limbs, blades or what flies about, whichever way they point. Small
/// holes count as filled.
fn solid(mask: &[bool], columns: usize) -> Vec<bool> {
    const HOLE: usize = 3;
    const THIN: usize = 7;
    let not = |mask: Vec<bool>| -> Vec<bool> { mask.into_iter().map(|is_in| !is_in).collect() };
    let shrunk = |mask, by| not(spread(&not(mask), columns, by));
    let filled = shrunk(spread(mask, columns, HOLE), HOLE);
    spread(&shrunk(filled, THIN), columns, THIN)
}

/// How wide the thick part of the ball is on the screen below its health bar.
fn width_of_ball(frame: &FrameCapture, ground: &FrameCapture) -> usize {
    const BELOW: Area = [700, 300, 520, 460];
    let columns = BELOW[2] as usize;
    let body = solid(&covered(frame, ground, BELOW), columns);
    let rows = body.chunks(columns).skip(200);
    let widths = rows.map(|row| longest_run(row.iter().copied()));
    widths.max().unwrap_or(0)
}

/// How wide a body is on the screen below its health bar, and how high to the right of that.
fn size_on_screen(frame: &FrameCapture, ground: &FrameCapture, left: u32) -> [usize; 2] {
    const BAR: [u32; 2] = [1030, 500];
    let changed = |area: Area| covered(frame, ground, area);
    let below = changed([left, BAR[1], 1220 - left, 260]);
    let rows = below.chunks((1220 - left) as usize);
    let beside = changed([BAR[0], 300, 190, 460]);
    let columns = (0..190).map(|column| longest_run(beside.chunks(190).map(|row| row[column])));
    [
        rows.map(|row| longest_run(row.iter().copied()))
            .max()
            .unwrap_or(0),
        columns.max().unwrap_or(0),
    ]
}

/// The ball that lies on its flesh is far larger than its model at rest, which is 145 pixels wide.
#[test]
fn a_form_takes_as_much_of_the_screen_as_in_the_game() {
    // Measured the same way on film of build 7029. What another hero covers there is left out.
    let known = [
        ("dragon_knight_elder_dragon_form", 915, 166..203),
        ("terrorblade_metamorphosis", 915, 140..141),
        ("bex_howling_mass", 700, 258..259),
        ("lone_druid_true_form", 915, 134..137),
        ("lion_voodoo", 915, 67..113),
    ];
    for (stage, (id, left, width)) in FORM_STAGES.iter().zip(known) {
        let [_, during, _] = moments(Group::Forms, stage);
        let ground = &grounds()[&format!("look_ground_{id}")];
        let eyes = during.camera.eye.iter().zip(ground.camera.eye);
        let moved = eyes
            .map(|(one, other)| (one - other).abs())
            .fold(0., f32::max);
        let is_same_place = moved < 1.;
        hold("seen from the same place", is_same_place, (id, moved));
        let seen = size_on_screen(during, ground, left);
        // Limbs, wings and what flies about are not where they are on the film.
        let widths = width.start * 3 / 4..width.end * 5 / 4;
        hold("as wide", widths.contains(&seen[0]), (id, seen, widths));
        if stage.subject() == BALL {
            // 276 on film.
            let width = width_of_ball(during, ground);
            hold(
                "as wide without its limbs",
                (225..=325).contains(&width),
                width,
            );
            // 226 to 238 on film.
            hold("as high", (190..=260).contains(&seen[1]), (id, seen));
        }
    }
}

/// Who rolls away as a ball.
const BALL: &str = "npc_dota_hero_bex";

fn portrait_of(id: &str) -> &'static FrameCapture {
    let mut stages = FORM_STAGES.iter();
    let stage = stages.find(|stage| stage.spell.id == id).expect("a stage");
    moments(Group::Forms, stage)[1]
}

/// The game shows the hero and not the ball: a black shape on yellow, whose eyes glow green.
#[test]
fn the_portrait_of_who_rolls_away_shows_glowing_eyes_in_the_dark() {
    const EYES: [Area; 2] = [[583, 968, 12, 18], [595, 968, 14, 18]];
    let frame = portrait_of("bex_howling_mass");
    let dark = count(frame, PORTRAIT, |pixel| pixel.into_iter().max() < Some(45));
    let yellow = count(frame, PORTRAIT, |[r, g, b]| r > 100 && g > 100 && b < 50);
    let green = |[r, g, b]: [i32; 3]| g > 90 && g - r > 35 && g - b > 15;
    let eyes = EYES.map(|eye| count(frame, eye, green));
    // Film of build 7029 has 5526 and 5907, 1486 and 1121, and 16 to 26 in both eyes.
    hold("a dark shape", dark > 4500, dark);
    hold("on a yellow ground", yellow > 800, yellow);
    hold("both eyes glow", eyes.iter().all(|&eye| eye >= 3), eyes);
}

/// The lights of the portrait would draw a cyan edge all around her.
#[test]
fn nothing_shines_on_the_portrait_of_who_rolls_away() {
    const EYES: [Area; 2] = [[583, 968, 12, 18], [595, 968, 14, 18]];
    let frame = portrait_of("bex_howling_mass");
    let is_cyan = |[r, g, b]: [i32; 3]| b > 90 && g > 90 && b - r > 35;
    let in_eyes: usize = EYES.into_iter().map(|eye| count(frame, eye, is_cyan)).sum();
    let cyan = count(frame, PORTRAIT, is_cyan).saturating_sub(in_eyes);
    // None to 4 on film of build 7029 outside her glowing eyes.
    hold("no light falls on her", cyan <= 4, cyan);
}

/// No two appearances of a portrait play alike, and one glows more than another.
#[test]
fn the_eyes_and_the_mouth_of_a_demon_glow_on_its_portrait() {
    const MOUTH: Area = [585, 1000, 33, 40];
    const APPEARANCES: usize = 8;
    let native = native_harness();
    let mut stages = FORM_STAGES.iter();
    let stage = stages.find(|stage| stage.spell.id == "terrorblade_metamorphosis");
    let spec = stage
        .expect("a stage")
        .spec(LookMoment::During, looks_pack_dir(native));
    let specs = (0..APPEARANCES).map(|appearance| FrameSpec {
        id: format!("{}_{appearance}", spec.id),
        play_from_tick: spec.play_from_tick.map(|tick| tick - appearance as u32),
        ..spec.clone()
    });
    let specs: Vec<_> = specs.collect();
    let _gpu = super::gpu_permit();
    let frames = native
        .capture_batch(&specs)
        .expect("capture the appearances");
    save(
        &specs
            .into_iter()
            .map(|spec| spec.id)
            .zip(frames.clone())
            .collect(),
    );
    let cyan = |[r, g, b]: [i32; 3]| b > 170 && g > 150 && b - r > 40;
    let [all, mouth] = [PORTRAIT, MOUTH].map(|area| {
        let mut glow: Vec<_> = frames
            .iter()
            .map(|frame| count(frame, area, cyan))
            .collect();
        glow.sort_unstable();
        glow
    });
    // 407 on film of build 7029, and 37 without the glow.
    let brightest = all[APPEARANCES - 1];
    hold("the glow", (250..1300).contains(&brightest), &all);
    hold("each time", all[0] >= 180, &all);
    hold("most times", all[APPEARANCES / 2] >= 220, &all);
    hold("of the mouth", mouth[0] > 100, &mouth);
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

/// Lane grass keeps natural cloud-free brightness and visible blade contrast across the Radiant
/// turf.
#[test]
fn radiant_lane_grass_keeps_its_daylight_tone_and_blades() {
    const TURF: Area = [900, 260, 280, 200];
    let radiant = &Group::Ground.frames()["ground_radiant"];
    let samples: Vec<[i32; 3]> = pixels(radiant, TURF).collect();
    let lumas: Vec<i32> = samples
        .iter()
        .map(|&[r, g, b]| (30 * r + 59 * g + 11 * b) / 100)
        .collect();
    let mean_luma = lumas.iter().sum::<i32>() / lumas.len() as i32;
    let green_dominant = samples
        .iter()
        .filter(|&&[r, g, b]| g > b + 15 && g >= r)
        .count()
        * 100
        / samples.len();
    let blade_edges = lumas
        .windows(2)
        .filter(|pair| (pair[0] - pair[1]).abs() >= 12)
        .count()
        * 100
        / lumas.len();
    // Measured daylight Radiant turf baseline: mean_luma = 133, green_dominant = 84%, blade_edges = 10%.
    hold(
        "grass stays within natural cloud-free daylight brightness",
        (115..=155).contains(&mean_luma),
        mean_luma,
    );
    hold(
        "turf stays lush green",
        green_dominant >= 70,
        green_dominant,
    );
    hold("blades remain crisp", blade_edges >= 10, blade_edges);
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
            // Omnislash hides its overhead health bar (`StatusFlags::NO_HEALTH_BAR`) while keeping
            // the hero body drawn (944 pixels lost with body drawn, 1986 with body hidden; limit
            // 1300).
            hold("the body stays", gone < 1300, (id, gone));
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

/// Her portrait is lit for a bright backdrop, and darker than those of others.
fn is_dim_white([r, g, b]: [i32; 3]) -> bool {
    r.min(g).min(b) > 100
}

const BEX_EYE: Area = [595, 966, 10, 6];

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
    let white = count(face("bex"), BEX_EYE, is_dim_white);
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
    let white = |name| count(face(name), BEX_EYE, is_dim_white);
    let seen = ["bex", "bex_blinks"].map(white);
    hold("the eye shuts", seen[0] > 5 && seen[1] == 0, seen);
    // Mid-hold before a blink (tick 145 = 4.83s) must keep the same natural eyelid opening
    // as tick 110 instead of spline-overshooting upperLidRaiser into wide-open sclera.
    const BEX_UPPER_EYE: Area = [593, 962, 14, 10];
    let held = count(face("bex"), BEX_UPPER_EYE, is_dim_white);
    let between = count(face("bex_between_blinks"), BEX_UPPER_EYE, is_dim_white);
    hold(
        "eyelids stay natural between blinks without spline overshoot",
        between <= held + 6,
        (held, between),
    );
}

/// Build 7029 has her smile on her portrait, also while her eyes are shut: her upper teeth show,
/// and hang lower in the middle than at both ends, and the corner of her mouth is drawn up over
/// them. A mouth at rest is shut, and shows none.
#[test]
fn a_portrait_smiles_with_raised_corners_and_its_upper_teeth() {
    const MOUTH: Area = [600, 985, 20, 8];
    for name in ["bex", "bex_blinks"] {
        let light = pixels(face(name), MOUTH).map(|[r, g, b]| r.min(g).min(b));
        let across = MOUTH[2] as usize;
        let light = light.enumerate();
        let light: Vec<_> = light
            .map(|(at, light)| ([at % across, at / across], light))
            .collect();
        let teeth: Vec<_> = light.iter().filter(|(_, light)| *light > 130).collect();
        hold(
            "the upper teeth show",
            teeth.len() > 10,
            (name, teeth.len()),
        );
        let columns = || teeth.iter().map(|([column, _], _)| *column);
        let ends = [columns().min(), columns().max()].map(Option::unwrap_or_default);
        // In hundredths of a row, down from the top.
        let height = |from: usize, to: usize| {
            let there = teeth.iter().filter(|([x, _], _)| (from..=to).contains(x));
            let rows: Vec<_> = there.map(|([_, y], _)| y * 100).collect();
            rows.iter().sum::<usize>() / rows.len().max(1)
        };
        let middle = (ends[0] + ends[1]) / 2;
        let bow = [
            height(ends[0], ends[0] + 1),
            height(middle - 1, middle + 2),
            height(ends[1] - 1, ends[1]),
        ];
        hold(
            "they hang lower in the middle",
            bow[0] + 25 <= bow[1] && bow[2] + 25 <= bow[1],
            (name, bow),
        );
        let beside = light.iter().filter(|([column, _], _)| *column < ends[0]);
        let corner = beside.min_by_key(|(_, light)| *light);
        let corner = corner.map(|([_, row], _)| row * 100);
        let is_drawn_up = corner.is_some_and(|row| row < bow[0]);
        hold("the corner is drawn up", is_drawn_up, (name, corner, bow));
    }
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
    let is_blue = |[r, _, b]: [i32; 3]| b - r > 70;
    let is_bright = |[r, g, b]: [i32; 3]| r.min(g).min(b) > 200;
    let is_red = |[r, g, _]: [i32; 3]| r - g > 120;
    // At least so many pixels on the ground, white ones in the sign over it, and red ones there.
    let kinds = [
        ("ping", "ping_world", [600, 150, 0]),
        ("ping_danger", "ping_danger_x", [1200, 0, 0]),
        ("ping_on_my_way", "ping_waypoint", [150, 0, 250]),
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

/// What a mark adds to the red, the green and the blue of an area's pixels.
fn added(mark: &FrameCapture, area: Area) -> Vec<[i32; 3]> {
    let pairs = pixels(mark, area).zip(pixels(news("ping_gone"), area));
    pairs
        .map(|(with, without)| [0, 1, 2].map(|channel| with[channel] - without[channel]))
        .collect()
}

/// In build 7029 the beam adds 48 to 136 of green and 91 to 206 of blue all the way up.
#[test]
fn a_cyan_beam_stands_between_the_ground_and_the_sign_of_a_mark() {
    let is_cyan = |[red, green, blue]: [i32; 3]| red < 40 && green > 45 && blue > 90;
    for (name, system) in [("ping", "ping_world"), ("ping_on_my_way", "ping_waypoint")] {
        let frame = news(name);
        let mark = effect(frame, &format!("particles/ui_mouseactions/{system}.vpcf"));
        let ends = [mark.points[0], mark.points[1]].map(|point| pixel_of(point, frame));
        let width = |tenth| {
            let [x, y] = [0, 1].map(|axis| {
                let [ground, sign] = ends.map(|end| end[axis]);
                ground + (sign - ground) * tenth / 10
            });
            let across = added(frame, [(x - 10) as u32, y as u32, 20, 1]);
            across.into_iter().filter(|&pixel| is_cyan(pixel)).count()
        };
        let widths: Vec<_> = (1..=7).map(width).collect();
        let is_a_beam = widths.iter().all(|width| (1..=16).contains(width));
        hold("the beam is whole and slender", is_a_beam, (name, widths));
    }
}

/// In build 7029 the glow adds 39 to 62 of blue to the ground at its middle, and no more than 111.
#[test]
fn the_glow_of_a_mark_tints_the_ground_and_does_not_hide_it() {
    let frame = news("ping");
    let mark = effect(frame, "particles/ui_mouseactions/ping_world.vpcf");
    let [x, y] = pixel_of(mark.points[0], frame);
    let below = [(x - 40) as u32, (y + 8) as u32, 80, 28];
    let mut blue: Vec<_> = added(frame, below).iter().map(|added| added[2]).collect();
    blue.sort_unstable();
    let [middle, most] = [blue[blue.len() / 2], blue[blue.len() * 99 / 100]];
    hold("a tint", (30..=70).contains(&middle), middle);
    hold("the ground shows through", most < 120, most);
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

fn disc_glare(
    stage: &super::bodies::stage::Stage,
    spot: dotaoss_proto::Vec2,
    above: i64,
    radius: i64,
) -> f64 {
    let [cx, cy] = stage.pixel_of(spot, above).map(i64::from);
    let [width, height] = stage.screen.size.map(i64::from);
    let picture = stage.screen.picture();
    let (mut full, mut all) = (0_u32, 0_u32);
    for down in -radius..=radius {
        for along in -radius..=radius {
            if along * along + down * down > radius * radius {
                continue;
            }
            let (x, y) = (cx + along, cy + down);
            if !(0..width).contains(&x) || !(0..height).contains(&y) {
                continue;
            }
            let pixel = (y * width + x) as usize * 4;
            full += u32::from(picture[pixel + 1] >= 250 && picture[pixel + 2] >= 250);
            all += 1;
        }
    }
    f64::from(full) / f64::from(all.max(1))
}

#[test]
#[ignore = "red: GD-G11-013: the paint of Sinister Gaze lacks one of its pictures and comes out teal and not blue"]
fn whom_lich_gazes_at_turns_blue() {
    use dotaoss_proto::{HeroId, Target};

    let mut stage = super::bodies::stage::Stage::against(HeroId::LICH, HeroId::AXE, [450, 0]);
    let enemy = stage.foe().id;
    stage.cast("lich_sinister_gaze", Target::Unit(enemy));
    let film = stage.film_ticks(20);
    stage.expect_aloud(0.05);
    expect(
        (
            film.drawn_whole("lich_gaze") > 0,
            stage.heard("Hero_Lich.SinisterGaze.Target") > 0,
        ),
        Expected::contract(
            "Sinister Gaze is drawn whole and heard on the enemy",
            (true, true),
        ),
    );
    let [cx, cy] = stage.pixel_of(stage.unit(enemy).pos, 60);
    let patch = stage.screen.colours([
        cx.saturating_sub(85) as usize,
        cy.saturating_sub(85) as usize,
        170,
        170,
    ]);
    let teal = patch
        .iter()
        .filter(|&&[r, g, b]| {
            let (r, g, b) = (u32::from(r), u32::from(g), u32::from(b));
            g > 40 && g > 2 * r && g * 10 >= b * 9
        })
        .count();
    let blue = patch
        .iter()
        .filter(|&&[r, g, b]| {
            let (r, g, b) = (u32::from(r), u32::from(g), u32::from(b));
            b > 40 && b * 4 > g * 5 && b * 2 > r * 3
        })
        .count();
    expect(
        (blue, teal, blue > 3 * teal),
        Expected::contract(
            "the gazed enemy is tinted blue rather than teal",
            (blue, teal, true),
        ),
    );
}

/// Her own side still sees how much health she has.
#[test]
#[ignore = "red: GD-G16-016: the health bar of Phantom Assassin is gone as long as Blur lasts"]
fn blur_leaves_her_health_bar() {
    use dotaoss_proto::{HeroId, Target};

    let mut stage =
        super::bodies::stage::Stage::against(HeroId::PHANTOM_ASSASSIN, HeroId::AXE, [900, 0]);
    let before = stage.hero_bars();
    stage.cast("phantom_assassin_blur", Target::None);
    stage.ticks(40);
    stage.expect_heard(&[("Hero_PhantomAssassin.Blur", 1)]);
    expect(
        (before, stage.hero_bars()),
        Expected::contract("both heroes keep their health bars during Blur", (2, 2)),
    );
}

#[test]
#[ignore = "red: GD-G23-010: an enraged Ursa keeps the colours of his fur"]
fn rage_paints_the_body_of_ursa() {
    use dotaoss_proto::{HeroId, Target};

    let pale_fur_percent = |stage: &super::bodies::stage::Stage| -> usize {
        let [cx, cy] = stage.pixel_of(stage.own().pos, 60);
        let patch = stage.screen.colours([
            cx.saturating_sub(65) as usize,
            cy.saturating_sub(65) as usize,
            130,
            130,
        ]);
        let pale = patch
            .iter()
            .filter(|&&[r, g, b]| b > 100 && g > 95 && b >= r)
            .count();
        pale * 100 / patch.len()
    };
    for (ability, sound) in [
        ("ursa_overpower", "Hero_Ursa.Overpower"),
        ("ursa_enrage", "Hero_Ursa.Enrage"),
    ] {
        let mut stage = super::bodies::stage::Stage::against(HeroId::URSA, HeroId::AXE, [700, 0]);
        stage.cast(ability, Target::None);
        stage.ticks(20);
        stage.expect_heard(&[(sound, 1)]);
        let pale = pale_fur_percent(&stage);
        expect(
            (ability, pale, pale < 6),
            Expected::contract(
                "hero glow paints Ursa's blue-white fur red (under 6% blue-white fur)",
                (ability, pale, true),
            ),
        );
    }
}

#[test]
#[ignore = "red: GD-G23-021: the rims of Power Cogs are white and not gold"]
fn power_cogs_have_rims_of_gold() {
    use dotaoss_proto::{Cheat, HeroId, SlotId, Target, Vec2};
    use gemdota_engine::api::{Action, Perspective};
    use gemdota_scratch::Scratch;
    use gemdota_testkit::{
        Client, Server,
        capture::world_actors::on_map,
        stage::{order, seat_ability_slot, settle, settle_ticks, setup, teleport},
    };

    const MIDDLE_LANE: [i32; 2] = [-3900, -3500];
    let on_stage =
        |offset: [i32; 2]| on_map([MIDDLE_LANE[0] + offset[0], MIDDLE_LANE[1] + offset[1]]);
    let scratch = Scratch::new("looks_cogs_gold");
    let path = scratch.join("match.drp");
    let cast_tick = {
        let server = Server::match_cheats_recording(path.clone());
        let [mut me, mut foe] = server.playing([HeroId::RATTLETRAP, HeroId::AXE]);
        for cheat in [
            Cheat::AllVision { on: true },
            Cheat::StartGame,
            Cheat::CreepSpawning { on: false },
            Cheat::TimeOfDay { night: false },
        ] {
            setup(&mut me, cheat);
        }
        for (player, x) in [(&mut me, 0), (&mut foe, 450)] {
            setup(player, Cheat::Levels { count: 24 });
            setup(player, Cheat::MaxAbilities);
            setup(player, teleport(on_stage([x, 0])));
        }
        settle(&mut me, &mut foe);
        for player in [&mut me, &mut foe] {
            order(player, Action::Hold);
        }
        settle_ticks(&mut me, &mut foe, 30);
        let slot = seat_ability_slot(&mut me, SlotId::of::<0>(), "rattletrap_power_cogs");
        let tick = me.frame().header().tick;
        order(&mut me, Action::Cast(slot, Target::None));
        for _ in 0..50 {
            Client::step(&mut me, &mut foe);
        }
        tick
    };
    let recording = std::fs::read(&path).expect("the recorded match");
    let mut stage =
        super::bodies::stage::Stage::from_recording(recording, Perspective::Spectator, [1280, 720]);
    let [cx, cy] = on_stage([0, 0]);
    stage.focus(Vec2::from_ints(cx, cy));
    for _ in 0..6000 {
        if stage.tick() >= cast_tick + 45 {
            break;
        }
        stage.ticks(1);
    }
    stage.expect_heard(&[("Hero_Rattletrap.Power_Cogs", 1)]);
    let [width, height] = stage.screen.size.map(|side| side as usize);
    let area = [
        width * 36 / 100,
        height * 3 / 10,
        width * 28 / 100,
        height * 4 / 10,
    ];
    let (mut bright, mut gold) = (0_usize, 0_usize);
    for [r, g, b] in stage.screen.colours(area) {
        if r > 215 && g > 170 {
            bright += 1;
            gold += usize::from(b < 150);
        }
    }
    expect(
        (bright, bright > 1000),
        Expected::contract("Power Cogs rim pixels are visible", (bright, true)),
    );
    let share = gold * 100 / bright.max(1);
    expect(
        (share, share > 50),
        Expected::contract(
            "more than half of bright Power Cog rim pixels are gold",
            (share, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-001: the cloaked material of Io is drawn as an opaque ball"]
fn io_is_a_glow_that_the_ground_shows_through() {
    use dotaoss_proto::HeroId;

    let mut stage = super::bodies::stage::Stage::demo(HeroId::WISP);
    stage.ticks(30);
    let glare = disc_glare(&stage, stage.own().pos, 130, 26);
    stage.summon(HeroId::AXE, true, [350, 0]);
    stage.forget();
    let film = stage.film_ticks(60);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("wisp_ambient"),
            stage.heard("Hero_Wisp.Attack") > 0,
        ),
        Expected::contract("Io ambient draws and attack is heard", (true, true)),
    );
    expect(
        (glare, glare < 0.1),
        Expected::contract(
            "Io's cloaked sphere refracts rather than glaring solid white",
            (glare, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-023: the skull of a Death Ward is a white blob"]
fn the_skull_of_a_death_ward_is_shaded() {
    use dotaoss_proto::{HeroId, Target, Vec2};

    let mut stage =
        super::bodies::stage::Stage::against(HeroId::WITCH_DOCTOR, HeroId::AXE, [400, 0]);
    let ward_spot = Target::Pos(stage.spot([180, 0]));
    stage.cast("witch_doctor_death_ward", ward_spot);
    let film = stage.film_ticks(40);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("witchdoctor_ward_skull"),
            stage.heard("Hero_WitchDoctor.Death_WardBuild") > 0,
        ),
        Expected::contract("Death Ward skull is drawn and heard", (true, true)),
    );
    let effects = stage.effects("witchdoctor_ward_skull.vpcf");
    let [[x, y, z], _, ward, ..] = effects.first().expect("the Death Ward skull").points;
    let spot = Vec2::from_ints(x as i32, y as i32);
    let glare = disc_glare(&stage, spot, (z - ward[2]) as i64, 9);
    expect(
        (glare, glare < 0.3),
        Expected::contract(
            "Death Ward skull is shaded rather than clipping white",
            (glare, true),
        ),
    );
}
