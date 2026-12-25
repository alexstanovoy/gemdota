//! How much of the picture a spell changes, where and to what colour, beside what it changes in
//! build 7029. The same of the grass of its map.
use super::{compared, films, frames, game_pictures, moments};
use gemdota2_testkit::{
    Expected,
    capture::{
        FrameCapture, load_png,
        spells::{PLACES, SPELL_STAGES},
    },
    expect,
};
use std::{collections::BTreeMap, path::Path};

/// Pictures are compared by the mean colours of squares this many pixels across.
const SQUARE: usize = 8;
/// The part of them without the HUD of the game: its corner and how many squares it has.
const CORNER: [usize; 2] = [240, 120];
const SQUARES: [usize; 2] = [180, 80];
const PICTURE: [u32; 2] = [1920, 1080];
/// A square is changed if a channel of it is further from what was there than this.
const CHANGED: f32 = 16.0;

/// What is different on a picture from the stage before the order, in pixels and in 8-bit sRGB.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Change {
    squares: f32,
    middle: [f32; 2],
    /// The standard deviation from the middle.
    spread: [f32; 2],
    colour: [f32; 3],
}

/// What each spell changes on the pictures of build 7029, by their names.
fn of_the_game() -> Vec<(&'static str, Change)> {
    let rows = include_str!("change.tsv").lines();
    let rows = rows.filter(|row| !row.starts_with('#'));
    rows.map(|row| {
        let mut words = row.split_whitespace();
        let name = words.next().expect("the name of a picture");
        let mut number = || {
            let word = words.next().expect("a number for each column");
            word.parse::<f32>().expect("a number")
        };
        let change = Change {
            squares: number(),
            middle: [number(), number()],
            spread: [number(), number()],
            colour: [number(), number(), number()],
        };
        (name, change)
    })
    .collect()
}

/// How far a frame may be from the picture of the game.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// So many times as many squares, or as few.
    squares: f32,
    /// In pixels, or for what is wide as a share of its spread: more of it is scattered by chance.
    place: f32,
    share: f32,
    colour: f32,
}

/// No two casts throw the same sparks, and the clouds over the stage, how the heroes stand and their
/// names are not the same either.
const USUAL: Limits = Limits {
    squares: 5.0 / 3.0,
    place: 60.0,
    share: 0.4,
    colour: 24.0,
};

const fn within(squares: f32, place: f32, colour: f32) -> Limits {
    Limits {
        squares,
        place,
        colour,
        ..USUAL
    }
}

/// Pictures that are further from ours than usual, by how much at most, and why.
const KNOWN: [(&str, &[(&str, Limits)]); 9] = [
    (
        "a thin arrow, a bow that is drawn and the last smoke change no more than the clouds do",
        &[
            ("mirana_arrow/02_0700ms", within(1.7, 100.0, 24.0)),
            ("mirana_arrow/03_0900ms", within(1.7, 120.0, 24.0)),
            ("mirana_arrow/04_1100ms", within(1.7, 140.0, 24.0)),
            ("mirana_arrow/05_1400ms", within(1.7, 220.0, 24.0)),
            ("nevermore_shadowraze/04_0950ms", within(1.7, 120.0, 24.0)),
            ("nevermore_shadowraze/06_1600ms", within(1.7, 140.0, 24.0)),
            ("windrunner_powershot/01_0400ms", within(1.7, 210.0, 24.0)),
            ("windrunner_powershot/02_0900ms", within(1.7, 150.0, 24.0)),
            ("windrunner_powershot/03_1100ms", within(2.4, 125.0, 24.0)),
        ],
    ),
    (
        "the spell goes off in that very moment, and here it is a frame old",
        &[("nevermore_shadowraze/01_0600ms", within(2.8, 300.0, 24.0))],
    ),
    (
        "the ground of the game is still burnt by the spell filmed before, and the fire in the hands \
         of the caster flickers for either as it likes",
        &[
            (
                "lina_light_strike_array/01_0500ms",
                within(4.2, 130.0, 24.0),
            ),
            (
                "lina_light_strike_array/02_0750ms",
                within(1.7, 105.0, 24.0),
            ),
        ],
    ),
    (
        "it goes off in that very moment, and the ground of the game is still burnt",
        &[("lina_light_strike_array/03_0950ms", within(1.7, 75.0, 30.0))],
    ),
    (
        "the caster of the game whirls around, and the burns of an earlier spell fade",
        &[
            ("juggernaut_blade_fury/01_0200ms", within(2.1, 60.0, 24.0)),
            ("juggernaut_blade_fury/02_0500ms", within(1.75, 60.0, 24.0)),
            ("juggernaut_blade_fury/03_1000ms", within(2.0, 65.0, 24.0)),
        ],
    ),
    (
        "how far around the blade has come is by chance",
        &[("juggernaut_blade_fury/05_2000ms", within(1.7, 130.0, 24.0))],
    ),
    (
        "the game throws ice all around the caster, and a match tells only of what hits somebody",
        &[
            (
                "crystal_maiden_freezing_field/01_0400ms",
                within(1.9, 400.0, 70.0),
            ),
            (
                "crystal_maiden_freezing_field/02_1000ms",
                within(2.2, 200.0, 24.0),
            ),
        ],
    ),
    (
        "every light of the trail shines, and in the game only the first and that of the arrow",
        &[("windrunner_powershot/06_1450ms", within(2.3, 60.0, 24.0))],
    ),
    (
        "the body has no golden coat, which leaves the crescent and what the wind moves far from it",
        &[
            ("sven_black_king_bar/01_0200ms", within(2.8, 140.0, 24.0)),
            ("sven_black_king_bar/02_0600ms", within(1.7, 72.0, 26.0)),
            ("sven_black_king_bar/04_2000ms", within(2.6, 156.0, 38.0)),
        ],
    ),
];

/// The mean colour of each square.
pub(super) type Picture = Vec<[f32; 3]>;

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

pub(super) fn of_pixels(size: [u32; 2], rgba8: &[u8]) -> Picture {
    expect_size(size);
    squares_of(|at| [0, 1, 2].map(|channel| rgba8[at * 4 + channel]))
}

fn of_frame(frame: &FrameCapture) -> Picture {
    let size = [frame.meta.viewport[0], frame.meta.viewport[1]];
    of_pixels(size, &frame.rgba8)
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
    let taken = moments().zip(super::pictures(moments())).zip(pictures);
    let measured = taken.map(|(((stage, _), name), picture)| {
        let before = &stages[stage_of(stage.id).expect("its own stage")];
        let name = name.with_extension("").to_string_lossy().into_owned();
        (name, changed(picture, [before, &ground]))
    });
    measured.collect()
}

/// In which ways ours is further from the game's than the limits allow.
fn too_far(ours: &Change, game: &Change, limits: Limits) -> Vec<String> {
    let ratio = ours.squares / game.squares;
    let allowed = game
        .spread
        .map(|spread| limits.place.max(spread * limits.share));
    let mut told = Vec::new();
    if !(limits.squares.recip()..=limits.squares).contains(&ratio) {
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
    if (0..3).any(|channel| (ours[channel] - game[channel]).abs() > limits.colour) {
        told.push(format!("colour {ours:.0?} for {game:.0?}"));
    }
    told
}

/// Every moment the game was filmed at. Those it is known to differ at stay in the list only as long
/// as they do.
#[test]
fn a_spell_changes_as_much_of_the_picture_as_in_the_game_and_to_the_same_colour() {
    let ours = films().iter().flat_map(|film| film.pictures.clone());
    let stages: Vec<_> = films().iter().map(|film| film.before.clone()).collect();
    let ours = changes(&ours.collect::<Vec<_>>(), &stages);
    let game = of_the_game();
    let names: Vec<_> = ours.iter().map(|(name, _)| name.as_str()).collect();
    let mut known: BTreeMap<_, _> = KNOWN
        .iter()
        .flat_map(|(_, own)| own.iter().copied())
        .collect();
    let mut far = Vec::new();
    for ((name, ours), (_, game)) in ours.iter().zip(&game) {
        println!("{name}: {ours:.0?} for {game:.0?}");
        let differs = !too_far(ours, game, USUAL).is_empty();
        let limits = known.remove(name.as_str());
        if limits.is_some() && !differs {
            far.push(format!("{name}: no longer differs"));
        }
        let told = too_far(ours, game, limits.unwrap_or(USUAL)).into_iter();
        far.extend(told.map(|told| format!("{name}: {told}")));
    }
    expect(
        (names, far, known.into_keys().collect::<Vec<_>>()),
        Expected::contract(
            "each spell is as large, in the same place and of the same colour as on the picture \
             of build 7029",
            (
                game.iter().map(|(name, _)| *name).collect(),
                Vec::new(),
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
    let of_file = |picture| of_file(&at.join(picture));
    let game = moments().map(|(stage, after)| of_file(stage.picture(after)));
    let stages = SPELL_STAGES.iter();
    let stages = stages.map(|stage| of_file(Path::new(stage.id).join("00_before.png")));
    let rounded = |change: Change| Change {
        squares: change.squares,
        middle: change.middle.map(f32::round),
        spread: change.spread.map(f32::round),
        colour: change.colour.map(f32::round),
    };
    let measured = changes(&game.collect::<Vec<_>>(), &stages.collect::<Vec<_>>());
    let measured: Vec<_> = measured
        .iter()
        .map(|(name, change)| (name.as_str(), rounded(*change)))
        .collect();
    expect(
        measured,
        Expected::contract(
            "the numbers of the table are measured on the pictures of build 7029",
            of_the_game(),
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
    let ours = PLACES.iter().zip(&frames()[compared().count()..]);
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
