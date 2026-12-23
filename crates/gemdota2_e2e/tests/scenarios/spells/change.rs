//! How much of the picture a spell changes, where and to what colour, beside what it changes in
//! build 7029. The same of the grass of its map.
use super::{frames, game_pictures, moments, pictures, stages_before};
use gemdota2_testkit::{
    Expected,
    capture::{
        FrameCapture, load_png,
        spells::{PLACES, SPELL_STAGES},
    },
    expect,
};
use std::path::Path;

/// Pictures are compared by the mean colours of squares this many pixels across.
const SQUARE: usize = 8;
/// The part of them without the HUD of the game: its corner and how many squares it has.
const CORNER: [usize; 2] = [240, 120];
const SQUARES: [usize; 2] = [180, 80];
const PICTURE: [u32; 2] = [1920, 1080];
/// A square is changed if a channel of it is further from what was there than this.
const CHANGED: f32 = 16.0;

/// How far a frame may be from the picture of the game. No two casts throw the same sparks, and the
/// clouds over the stage, how the heroes stand and their names are not the same either.
const SQUARES_WITHIN: f32 = 5.0 / 3.0;
/// In pixels, or for what is wide as a share of its spread: more of it is scattered by chance.
const PLACE_WITHIN: f32 = 60.0;
const SHARE_WITHIN: f32 = 0.4;
const COLOUR_WITHIN: f32 = 24.0;

/// What is different on a picture from the stage before the order, in pixels and in 8-bit sRGB.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Change {
    squares: f32,
    middle: [f32; 2],
    /// The standard deviation from the middle.
    spread: [f32; 2],
    colour: [f32; 3],
}

const fn change(squares: f32, middle: [f32; 2], spread: [f32; 2], colour: [f32; 3]) -> Change {
    Change {
        squares,
        middle,
        spread,
        colour,
    }
}

/// What each spell changes on the pictures of build 7029.
const OF_THE_GAME: [(&str, Change); 19] = [
    (
        "pudge_meat_hook/02_0600ms.png",
        change(593.0, [933.0, 521.0], [288.0, 59.0], [-5.0, -26.0, -14.0]),
    ),
    (
        "pudge_meat_hook/05_1050ms.png",
        change(831.0, [1040.0, 486.0], [302.0, 74.0], [-14.0, -37.0, -19.0]),
    ),
    (
        "broodmother_spin_web/02_0700ms.png",
        change(1985.0, [881.0, 508.0], [344.0, 143.0], [3.0, -1.0, 12.0]),
    ),
    (
        "broodmother_spin_web/05_3000ms.png",
        change(
            10090.0,
            [957.0, 498.0],
            [372.0, 164.0],
            [-29.0, -33.0, -14.0],
        ),
    ),
    (
        "nevermore_shadowraze/02_0700ms.png",
        change(
            1840.0,
            [942.0, 525.0],
            [200.0, 120.0],
            [-39.0, -68.0, -52.0],
        ),
    ),
    (
        "nevermore_shadowraze/03_0800ms.png",
        change(
            1075.0,
            [913.0, 464.0],
            [240.0, 123.0],
            [-36.0, -66.0, -52.0],
        ),
    ),
    (
        "lina_dragon_slave/03_0750ms.png",
        change(1572.0, [955.0, 541.0], [192.0, 88.0], [69.0, 37.0, 2.0]),
    ),
    (
        "lina_dragon_slave/04_0900ms.png",
        change(1788.0, [1043.0, 524.0], [218.0, 74.0], [74.0, 37.0, 0.0]),
    ),
    (
        "lina_light_strike_array/04_1050ms.png",
        change(3221.0, [1057.0, 412.0], [141.0, 168.0], [63.0, 36.0, 7.0]),
    ),
    (
        "juggernaut_blade_fury/02_0500ms.png",
        change(1005.0, [991.0, 548.0], [141.0, 78.0], [26.0, -13.0, -14.0]),
    ),
    (
        "juggernaut_blade_fury/04_1500ms.png",
        change(844.0, [933.0, 537.0], [197.0, 97.0], [32.0, -14.0, -16.0]),
    ),
    (
        "riki_smoke_screen/03_1200ms.png",
        change(2487.0, [1022.0, 592.0], [167.0, 104.0], [4.0, -9.0, 37.0]),
    ),
    (
        "riki_smoke_screen/05_3500ms.png",
        change(2576.0, [1028.0, 582.0], [174.0, 111.0], [4.0, -9.0, 36.0]),
    ),
    (
        "windrunner_powershot/04_1200ms.png",
        change(1225.0, [894.0, 546.0], [167.0, 70.0], [14.0, 34.0, 4.0]),
    ),
    (
        "faceless_void_chronosphere/03_1000ms.png",
        change(
            7210.0,
            [1021.0, 515.0],
            [262.0, 154.0],
            [-59.0, -76.0, 17.0],
        ),
    ),
    (
        "faceless_void_chronosphere/05_3500ms.png",
        change(
            7610.0,
            [1012.0, 505.0],
            [265.0, 158.0],
            [-64.0, -73.0, 12.0],
        ),
    ),
    (
        "pudge_rot/03_1500ms.png",
        change(972.0, [960.0, 511.0], [128.0, 94.0], [26.0, 6.0, -21.0]),
    ),
    (
        "crystal_maiden_freezing_field/03_2000ms.png",
        change(6848.0, [924.0, 514.0], [271.0, 158.0], [16.0, 14.0, 30.0]),
    ),
    (
        "sven_black_king_bar/02_0600ms.png",
        change(223.0, [1002.0, 502.0], [162.0, 111.0], [37.0, 23.0, 11.0]),
    ),
];

/// Pictures that cannot be measured so, and why.
const NOT_MEASURED: [(&str, &str); 3] = [
    (
        "lina_light_strike_array/02_0750ms.png",
        "the ground is still burnt by the spell filmed before it",
    ),
    (
        "mirana_arrow/03_0900ms.png",
        "a thin arrow changes no more squares than the clouds do",
    ),
    (
        "windrunner_powershot/02_0900ms.png",
        "she only draws her bow",
    ),
];

type Picture = Vec<[f32; 3]>;

fn squares_of(pixel: impl Fn(usize) -> [u8; 3]) -> Picture {
    let mean = |square: usize| {
        let [column, row] = [square % SQUARES[0], square / SQUARES[0]];
        let mut sum = [0.0; 3];
        for inside in 0..SQUARE * SQUARE {
            let x = CORNER[0] + column * SQUARE + inside % SQUARE;
            let y = CORNER[1] + row * SQUARE + inside / SQUARE;
            let color = pixel(y * PICTURE[0] as usize + x);
            sum = std::array::from_fn(|channel| sum[channel] + f32::from(color[channel]));
        }
        sum.map(|channel| channel / (SQUARE * SQUARE) as f32)
    };
    (0..SQUARES[0] * SQUARES[1]).map(mean).collect()
}

fn expect_size(size: [u32; 2]) {
    let expected = Expected::contract("a picture is as large as the game was filmed", PICTURE);
    expect(size, expected);
}

fn of_frame(frame: &FrameCapture) -> Picture {
    let [width, height] = [frame.meta.viewport[0], frame.meta.viewport[1]];
    expect_size([width, height]);
    squares_of(|at| [0, 1, 2].map(|channel| frame.rgba8[at * 4 + channel]))
}

fn of_file(path: &Path) -> Picture {
    let (size, pixels) = load_png(path).expect("a picture of the game");
    expect_size(size);
    squares_of(|at| pixels[at])
}

/// The ground with nobody on it: of each square the colour it has on half of the stages or more.
fn empty_ground(stages: &[Picture]) -> Picture {
    let median = |square: usize| {
        std::array::from_fn(|channel| {
            let mut found: Vec<_> = stages.iter().map(|stage| stage[square][channel]).collect();
            found.sort_by(f32::total_cmp);
            found[found.len() / 2]
        })
    };
    (0..stages[0].len()).map(median).collect()
}

/// A square that is not as it was: its middle, and by how much each channel of it changed.
struct Square {
    place: [f32; 2],
    by: [f32; 3],
}

/// The smaller of what a square changed by from the stage before and from the empty ground, which
/// takes care of what the game still showed of an earlier spell.
fn change_of(square: usize, picture: &Picture, before: [&Picture; 2]) -> Square {
    let from = |before: &Picture| -> [f32; 3] {
        std::array::from_fn(|channel| picture[square][channel] - before[square][channel])
    };
    let [stage, ground] = before.map(from);
    let along = [square % SQUARES[0], square / SQUARES[0]];
    Square {
        place: [0, 1].map(|axis| (CORNER[axis] + along[axis] * SQUARE + SQUARE / 2) as f32),
        by: if furthest(stage) <= furthest(ground) {
            stage
        } else {
            ground
        },
    }
}

fn furthest(by: [f32; 3]) -> f32 {
    by.into_iter()
        .fold(0.0, |most, channel| most.max(channel.abs()))
}

/// Where a picture is like neither of what was there before.
fn changed(picture: &Picture, before: [&Picture; 2]) -> Change {
    let all = (0..picture.len()).map(|square| change_of(square, picture, before));
    let found: Vec<_> = all.filter(|square| furthest(square.by) > CHANGED).collect();
    let count = found.len() as f32;
    let mean = |of: &dyn Fn(&Square) -> f32| found.iter().map(of).sum::<f32>() / count;
    let middle = [0, 1].map(|axis| mean(&|square| square.place[axis]));
    let spread = [0, 1].map(|axis| mean(&|square| (square.place[axis] - middle[axis]).powi(2)));
    Change {
        squares: count,
        middle,
        spread: spread.map(f32::sqrt),
        colour: [0, 1, 2].map(|channel| mean(&|square| square.by[channel])),
    }
}

/// What is changed on every picture, by its name. `stages` are those before the order.
fn changes(pictures: &[Picture], stages: &[Picture]) -> Vec<(String, Change)> {
    let ground = empty_ground(stages);
    let stage_of = |id| SPELL_STAGES.iter().position(|stage| stage.id == id);
    let taken = moments().zip(super::pictures()).zip(pictures);
    let measured = taken.map(|(((stage, _), name), picture)| {
        let before = &stages[stage_of(stage.id).expect("its own stage")];
        let name = name.to_string_lossy().into_owned();
        (name, changed(picture, [before, &ground]))
    });
    let left_out = |name: &str| NOT_MEASURED.iter().any(|(own, _)| *own == name);
    measured.filter(|(name, _)| !left_out(name)).collect()
}

fn too_far(ours: &Change, game: &Change) -> Vec<String> {
    let ratio = ours.squares / game.squares;
    let allowed = game
        .spread
        .map(|spread| PLACE_WITHIN.max(spread * SHARE_WITHIN));
    let mut told = Vec::new();
    if !(SQUARES_WITHIN.recip()..=SQUARES_WITHIN).contains(&ratio) {
        told.push(format!("{} squares for {}", ours.squares, game.squares));
    }
    for (what, ours, game) in [
        ("middle", ours.middle, game.middle),
        ("spread", ours.spread, game.spread),
    ] {
        if (0..2).any(|axis| (ours[axis] - game[axis]).abs() > allowed[axis]) {
            told.push(format!("{what} {ours:.0?} for {game:.0?}"));
        }
    }
    let [ours, game] = [ours.colour, game.colour];
    if (0..3).any(|channel| (ours[channel] - game[channel]).abs() > COLOUR_WITHIN) {
        told.push(format!("colour {ours:.0?} for {game:.0?}"));
    }
    told
}

#[test]
fn a_spell_changes_as_much_of_the_picture_as_in_the_game_and_to_the_same_colour() {
    let ours: Vec<_> = frames()[..moments().count()].iter().map(of_frame).collect();
    let stages: Vec<_> = stages_before().iter().map(of_frame).collect();
    let ours = changes(&ours, &stages);
    let names: Vec<_> = ours.iter().map(|(name, _)| name.as_str()).collect();
    let far = ours.iter().zip(&OF_THE_GAME).flat_map(|(ours, game)| {
        let told = too_far(&ours.1, &game.1).into_iter();
        told.map(|told| format!("{}: {told}", ours.0))
    });
    expect(
        (names, far.collect::<Vec<_>>()),
        Expected::contract(
            "each spell is as large, in the same place and of the same colour as on the picture \
             of build 7029",
            (
                OF_THE_GAME.iter().map(|(name, _)| *name).collect(),
                Vec::new(),
            ),
        ),
    );
}

/// So that what is asked of ours is what is on the pictures.
#[test]
fn what_the_game_changes_is_what_is_on_its_pictures() {
    let Some(at) = game_pictures() else {
        return;
    };
    let game = pictures().take(moments().count());
    let game: Vec<_> = game.map(|picture| of_file(&at.join(picture))).collect();
    let stages = SPELL_STAGES.iter().map(|stage| at.join(stage.id));
    let stages: Vec<_> = stages
        .map(|stage| of_file(&stage.join("00_before.png")))
        .collect();
    let rounded = |change: Change| Change {
        squares: change.squares,
        middle: change.middle.map(f32::round),
        spread: change.spread.map(f32::round),
        colour: change.colour.map(f32::round),
    };
    let measured = changes(&game, &stages);
    let measured: Vec<_> = measured
        .iter()
        .map(|(name, change)| (name.as_str(), rounded(*change)))
        .collect();
    expect(
        measured,
        Expected::contract(
            "the numbers above are measured on the pictures of build 7029",
            OF_THE_GAME.to_vec(),
        ),
    );
}

/// What grass changes on the pictures of a place: squares that are the same on all three pictures
/// with grass and not on the one without. Trees sway and clouds pass, which is not of the grass.
fn grown(place: &Path) -> Vec<(usize, [f32; 3])> {
    let bare = of_file(&place.join("without_grass.png"));
    let with = ["01.png", "02.png", "03.png"].map(|name| of_file(&place.join(name)));
    let grown = |square: usize| {
        let mean: [f32; 3] = std::array::from_fn(|channel| {
            let sum: f32 = with.iter().map(|picture| picture[square][channel]).sum();
            sum / 3.0
        });
        let from = |other: [f32; 3]| {
            furthest(std::array::from_fn(|channel| {
                mean[channel] - other[channel]
            }))
        };
        let is_still = with.iter().all(|picture| from(picture[square]) < 6.0);
        let by = std::array::from_fn(|channel| mean[channel] - bare[square][channel]);
        (is_still && furthest(by) > 12.0).then_some((square, by))
    };
    (0..bare.len()).filter_map(grown).collect()
}

/// How much of what grass changes on the pictures of the game it changes on ours, 1 for all of it,
/// and how alike the two are from square to square, 1 for the same.
#[test]
fn grass_stands_where_it_does_in_the_game_and_as_bright() {
    let Some(at) = game_pictures() else {
        return;
    };
    let ours = PLACES.iter().zip(&frames()[moments().count()..]);
    let ours = ours.filter(|((place, _), _)| place.starts_with("grass_"));
    let found: Vec<_> = ours
        .map(|((place, _), frame)| {
            let ours = of_frame(frame);
            let bare = of_file(&at.join(place).join("without_grass.png"));
            let [mut both, mut game, mut own] = [0.0; 3];
            for (square, by) in grown(&at.join(place)) {
                for channel in 0..3 {
                    let by_ours = ours[square][channel] - bare[square][channel];
                    both += by[channel] * by_ours;
                    game += by[channel] * by[channel];
                    own += by_ours * by_ours;
                }
            }
            println!(
                "{place}: {:.2}, {:.2}",
                both / game,
                both / (game * own).sqrt()
            );
            let is_as_much = (0.75..=1.25).contains(&(both / game));
            (*place, is_as_much, both / (game * own).sqrt() > 0.6)
        })
        .collect();
    expect(
        found,
        Expected::contract(
            "as much of the ground is changed by grass as on the pictures of build 7029, and to \
             the same colours",
            ["grass_radiant", "grass_lane", "grass_dire"]
                .map(|place| (place, true, true))
                .to_vec(),
        ),
    );
}
