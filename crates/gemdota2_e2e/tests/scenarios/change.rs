//! How much of a picture is changed, where and to what colour, beside what is changed on the same
//! picture of build 7029.
use gemdota2_testkit::{Expected, capture::load_png, expect};
use std::{collections::BTreeMap, path::Path};

/// Pictures are compared by the mean colours of squares this many pixels across.
const SQUARE: usize = 8;
/// The part of them without the HUD of the game: its corner and how many squares it has.
const CORNER: [usize; 2] = [240, 120];
const SQUARES: [usize; 2] = [180, 80];
const PICTURE: [u32; 2] = [1920, 1080];
/// A square is changed if a channel of it is further from what was there than this.
pub(super) const CHANGED: f32 = 16.0;

/// What is different on a picture from the stage before the order, in pixels and in 8-bit sRGB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Change {
    pub squares: f32,
    pub middle: [f32; 2],
    /// The standard deviation from the middle.
    pub spread: [f32; 2],
    pub colour: [f32; 3],
}

/// A table of what is changed on the pictures of build 7029, by their names.
pub(super) fn table(rows: &'static str) -> Vec<(&'static str, Change)> {
    let rows = rows.lines().filter(|row| !row.starts_with('#'));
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
pub(super) struct Limits {
    /// So many times as many squares, or as few.
    pub squares: f32,
    /// In pixels, or for what is wide as a share of its spread: more of it is scattered by chance.
    pub place: f32,
    pub share: f32,
    pub colour: f32,
}

/// No two casts throw the same sparks, and the clouds over the stage, how the heroes stand and their
/// names are not the same either.
pub(super) const USUAL: Limits = Limits {
    squares: 5.0 / 3.0,
    place: 60.0,
    share: 0.4,
    colour: 24.0,
};

pub(super) const fn within(squares: f32, place: f32, colour: f32) -> Limits {
    Limits {
        squares,
        place,
        colour,
        ..USUAL
    }
}

/// Pictures that are further from ours than usual, by how much at most, and why.
pub(super) type Known = [(&'static str, &'static [(&'static str, Limits)])];

/// The part of a picture that is looked at: its first pixel, and the one past its last.
pub(super) type Area = [[f32; 2]; 2];

/// What is compared of a picture.
#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    Only(Area),
    AllBut(Area),
}

impl Part {
    pub(super) fn has(self, place: [f32; 2]) -> bool {
        let is_in = |[first, past]: Area| {
            (0..2).all(|axis| (first[axis]..past[axis]).contains(&place[axis]))
        };
        match self {
            Self::Only(area) => is_in(area),
            Self::AllBut(area) => !is_in(area),
        }
    }
}

/// What is small is told from what the map moves by itself, such as lamps and leaves, by where it is:
/// of the pictures whose names begin so only this part is compared, of ours and those of the game.
pub(super) type Areas = [(&'static str, Part)];

pub(super) fn part_of(areas: &Areas, name: &str) -> Part {
    const EVERYWHERE: Part = Part::Only([[0.0; 2], [PICTURE[0] as f32, PICTURE[1] as f32]]);
    let own = areas.iter().find(|(start, _)| name.starts_with(start));
    own.map_or(EVERYWHERE, |&(_, part)| part)
}

/// The mean colour of each square.
pub(super) type Picture = Vec<[f32; 3]>;

/// Which of them is in this column and row.
pub(super) const fn at([column, row]: [usize; 2]) -> usize {
    row * SQUARES[0] + column
}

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

pub(super) fn of_file(path: &Path) -> Picture {
    let (size, pixels) = load_png(path).expect("a picture of the game");
    expect_size(size);
    squares_of(|at| pixels[at])
}

/// The ground with nobody on it: of each square the colour it has on half of the stages or more.
pub(super) fn empty_ground(stages: &[Picture]) -> Picture {
    let median = |square: usize| {
        std::array::from_fn(|channel| {
            let mut found: Vec<_> = stages.iter().map(|stage| stage[square][channel]).collect();
            found.sort_by(f32::total_cmp);
            found[found.len() / 2]
        })
    };
    (0..stages[0].len()).map(median).collect()
}

pub(super) fn middle_of(square: usize) -> [f32; 2] {
    let along = [square % SQUARES[0], square / SQUARES[0]];
    [0, 1].map(|axis| (CORNER[axis] + along[axis] * SQUARE + SQUARE / 2) as f32)
}

/// The middle of each square in an area, and its colour on two pictures.
pub(super) fn beside(
    pictures: [&Picture; 2],
    area: Area,
) -> impl Iterator<Item = ([f32; 2], [[f32; 3]; 2])> {
    let squares = (0..pictures[0].len()).map(move |square| {
        let colours = pictures.map(|picture| picture[square]);
        (middle_of(square), colours)
    });
    squares.filter(move |(place, _)| Part::Only(area).has(*place))
}

/// A square that is not as it was: its middle, and by how much each channel of it changed.
pub(super) struct Square {
    pub place: [f32; 2],
    pub by: [f32; 3],
}

/// The smaller of what a square changed by from the stage before and from the empty ground, which
/// takes care of what the game still showed of an earlier spell.
pub(super) fn change_of(square: usize, picture: &Picture, before: [&Picture; 2]) -> Square {
    let from = |before: &Picture| -> [f32; 3] {
        std::array::from_fn(|channel| picture[square][channel] - before[square][channel])
    };
    let [stage, ground] = before.map(from);
    Square {
        place: middle_of(square),
        by: if furthest(stage) <= furthest(ground) {
            stage
        } else {
            ground
        },
    }
}

pub(super) fn furthest(by: [f32; 3]) -> f32 {
    by.into_iter()
        .fold(0.0, |most, channel| most.max(channel.abs()))
}

/// Where in a part of it a picture is like neither of what was there before.
fn changed(picture: &Picture, before: [&Picture; 2], part: Part) -> Change {
    let all = (0..picture.len()).map(|square| change_of(square, picture, before));
    let own = all.filter(|square| part.has(square.place));
    let found = own.filter(|square| furthest(square.by) > CHANGED);
    let found: Vec<_> = found.collect();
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

/// What is changed on every picture, by its name. Each of `taken` has a name and the place among the
/// `stages` before the order of its own.
pub(super) fn changes(
    taken: &[(String, usize)],
    pictures: &[Picture],
    stages: &[Picture],
    areas: &Areas,
) -> Vec<(String, Change)> {
    let ground = empty_ground(stages);
    let measured = taken.iter().zip(pictures).map(|((name, stage), picture)| {
        let before = &stages[*stage];
        let change = changed(picture, [before, &ground], part_of(areas, name));
        (name.clone(), change)
    });
    measured.collect()
}

/// The numbers of a table are whole.
pub(super) fn rounded(changes: &[(String, Change)]) -> Vec<(&str, Change)> {
    let changes = changes.iter().map(|(name, change)| {
        let whole = Change {
            squares: change.squares,
            middle: change.middle.map(f32::round),
            spread: change.spread.map(f32::round),
            colour: change.colour.map(f32::round),
        };
        (name.as_str(), whole)
    });
    changes.collect()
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

/// Holds each picture to that of the game. Those it is known to differ at stay in the list only as
/// long as they do.
pub(super) fn expect_alike(ours: &[(String, Change)], game: &[(&str, Change)], known: &Known) {
    let names: Vec<_> = ours.iter().map(|(name, _)| name.as_str()).collect();
    let known = known.iter().flat_map(|(_, own)| own.iter().copied());
    let mut known: BTreeMap<_, _> = known.collect();
    let mut far = Vec::new();
    for ((name, ours), (_, game)) in ours.iter().zip(game) {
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
            "each is as large, in the same place and of the same colour as on the picture of \
             build 7029",
            (
                game.iter().map(|(name, _)| *name).collect(),
                Vec::new(),
                Vec::new(),
            ),
        ),
    );
}
