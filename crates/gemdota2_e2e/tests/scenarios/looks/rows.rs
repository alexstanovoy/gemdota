//! Every row of the table of forms, and the bodies of some who died in one.
use super::*;
use gemdota2_testkit::capture::looks::rows::RowStage;

/// The mean colours of the quarters of a portrait: the two at its top, then those below them.
type Quarters = [[i32; 3]; 4];

fn quarters(frame: &FrameCapture) -> Quarters {
    let [left, top, width, height] = PORTRAIT.map(|side| side / 2);
    [[0, 0], [1, 0], [0, 1], [1, 1]].map(|[column, row]| {
        let area = [
            left * 2 + column * width,
            top * 2 + row * height,
            width,
            height,
        ];
        let sums = pixels(frame, area).fold([0; 3], |sums, pixel| {
            [0, 1, 2].map(|part| sums[part] + pixel[part])
        });
        sums.map(|sum| sum / (width * height) as i32)
    })
}

/// How far apart two portraits are, on average over their quarters.
fn distance(one: Quarters, other: Quarters) -> i32 {
    let pairs = one.into_iter().flatten().zip(other.into_iter().flatten());
    pairs.map(|(one, other)| (one - other).abs()).sum::<i32>() / 12
}

/// The portraits of build 7029, by the names of the stages. Its HUD lays a mask over those of who is
/// hexed or in a box, which the client does not have. She who pierces the veil turns about in hers, and
/// a dragon of the fourth level was not filmed.
const FILMED: [(&str, Quarters); 16] = [
    (
        "form_bex",
        [[57, 58, 7], [13, 17, 13], [60, 58, 6], [6, 8, 13]],
    ),
    (
        "form_dragon_1",
        [[63, 66, 22], [55, 48, 12], [70, 53, 21], [80, 88, 25]],
    ),
    (
        "form_dragon_2",
        [[122, 57, 26], [112, 51, 16], [80, 32, 15], [115, 56, 25]],
    ),
    (
        "form_dragon_3",
        [[32, 49, 55], [32, 33, 38], [55, 35, 46], [41, 55, 80]],
    ),
    (
        "form_lone_druid",
        [[100, 84, 48], [78, 62, 38], [72, 60, 38], [62, 51, 33]],
    ),
    (
        "form_lycan",
        [[135, 73, 36], [114, 65, 53], [109, 52, 49], [147, 82, 75]],
    ),
    (
        "form_monkey_king",
        [
            [165, 185, 181],
            [109, 122, 117],
            [134, 140, 74],
            [72, 73, 51],
        ],
    ),
    (
        "form_nyx_assassin",
        [[51, 98, 150], [29, 61, 87], [116, 105, 62], [96, 83, 45]],
    ),
    (
        "form_pangolier",
        [[79, 72, 90], [110, 56, 73], [82, 64, 73], [106, 61, 70]],
    ),
    (
        "form_rolled_up",
        [[91, 56, 84], [114, 47, 67], [89, 23, 49], [98, 29, 48]],
    ),
    (
        "form_terrorblade",
        [[12, 54, 67], [31, 58, 74], [30, 70, 92], [46, 94, 114]],
    ),
    (
        "form_undying",
        [[83, 101, 77], [128, 184, 167], [45, 66, 53], [72, 104, 93]],
    ),
    (
        "form_tiny_1",
        [
            [135, 127, 109],
            [151, 143, 118],
            [113, 104, 79],
            [104, 93, 70],
        ],
    ),
    (
        "form_tiny_2",
        [[127, 120, 96], [100, 92, 83], [96, 97, 65], [100, 102, 77]],
    ),
    (
        "form_tiny_3",
        [[125, 122, 119], [117, 109, 102], [54, 55, 56], [60, 62, 53]],
    ),
    (
        "form_night",
        [[20, 61, 99], [21, 82, 138], [15, 47, 77], [30, 40, 60]],
    ),
];

#[test]
fn every_row_of_the_table_of_forms_has_a_stage() {
    let table = include_str!("../../../../gemdota2_cooker/data/forms_7029.tsv");
    let rows = table.lines().filter(|line| !line.starts_with('#'));
    let named = rows.map(|row| {
        let mut cells = row.split('\t').skip(1);
        let [cause, level] = [cells.next(), cells.next()].map(|cell| cell.expect("a cell"));
        (cause, level.parse().expect("a level"))
    });
    let staged = ROW_STAGES.iter().map(|row| (row.cause, row.level));
    let [named, staged]: [Vec<(&str, u8)>; 2] = [named.collect(), staged.collect()];
    expect(staged, Expected::contract("the rows of the table", named));
}

fn frames_of(row: &RowStage) -> [&'static FrameCapture; 2] {
    let frames = Group::Rows.frames();
    [LookMoment::Before, LookMoment::During].map(|moment| &frames[&row.look.name(moment)])
}

/// How many pixels of an area are not as in another frame.
fn changed(frame: &FrameCapture, other: &FrameCapture, area: Area) -> usize {
    let changed = covered(frame, other, area).into_iter();
    changed.filter(|&is_changed| is_changed).count()
}

#[test]
fn every_form_takes_the_place_of_the_body_in_the_world_and_on_the_portrait() {
    /// Around the feet and up to the head of who the camera is on.
    const BODY: Area = [860, 400, 200, 240];
    for row in &ROW_STAGES {
        let [before, during] = frames_of(row);
        let id = row.look.spell.id;
        // The smallest of the changes are 3330 and 4730.
        let portrait = changed(during, before, PORTRAIT);
        hold("the portrait changes", portrait > 2500, (id, portrait));
        let body = changed(during, before, BODY);
        hold("the body changes", body > 3500, (id, body));
    }
}

#[test]
fn every_form_looks_on_its_portrait_as_in_the_game() {
    for (id, filmed) in FILMED {
        let row = ROW_STAGES.iter().find(|row| row.look.spell.id == id);
        let frames = frames_of(row.expect("a stage that was filmed"));
        let [before, during] = frames.map(|frame| distance(quarters(frame), filmed));
        // At the most 22, for the light on a mound, and 18 of 25, for the head of a red dragon.
        hold("as on film", during <= 24, (id, during));
        let is_nearer = during * 5 < before * 4;
        hold("unlike without the form", is_nearer, (id, before, during));
    }
}

/// A dragon has other scales on each of its levels, and Tiny is made of more and more rocks.
#[test]
fn every_level_of_a_form_has_a_look_of_its_own() {
    for (at, row) in ROW_STAGES.iter().enumerate() {
        let lower = ROW_STAGES[..at].iter().filter(|own| own.cause == row.cause);
        for lower in lower {
            let [one, other] = [row, lower].map(|row| quarters(frames_of(row)[1]));
            let apart = distance(one, other);
            let levels = (row.cause, lower.level, row.level);
            hold("levels look different", apart > 10, (levels, apart));
        }
    }
}

#[test]
fn a_body_lies_in_its_form_only_where_the_game_leaves_it_that() {
    for stage in &CORPSE_STAGES {
        let frames = stage.names().map(|name| &Group::Corpses.frames()[&name]);
        let id = stage.look.spell.id;
        for frame in frames {
            let bodies = frame.world.active_corpses;
            hold("a body lies there", bodies == 1, (id, bodies));
        }
        let [formed, plain] = frames;
        let other = solid(&covered(formed, plain, STAGE), STAGE[2] as usize);
        let other = other.into_iter().filter(|&is_other| is_other).count();
        if stage.keeps_form {
            hold("it keeps the form", other > 1500, (id, other));
        } else {
            hold("it is as without the form", other < 50, (id, other));
        }
    }
}
