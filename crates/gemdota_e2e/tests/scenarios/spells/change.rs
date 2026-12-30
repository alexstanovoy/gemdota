//! How much of the picture a spell changes, where and to what colour, beside what it changes in
//! build 7029. The same of the grass of its map.
use super::{
    super::change::{
        Area, Areas, CHANGED, Change, Known, Part, Picture, at, change_of, changes, empty_ground,
        expect_alike, furthest, middle_of, of_file, of_pixels, part_of, rounded, table, within,
    },
    compared, films, frames, game_pictures, moments,
};
use gemdota_testkit::{
    Expected,
    capture::{
        FrameCapture,
        spells::{PLACES, SPELL_STAGES},
    },
    expect,
};
use std::path::Path;

/// What each spell changes on the pictures of build 7029, by their names.
fn of_the_game() -> Vec<(&'static str, Change)> {
    table(include_str!("change.tsv"))
}

/// Between those who fight and around them, from right under their names down.
const FIGHT: Area = [[480.0, 440.0], [1480.0, 760.0]];

/// The same without the caster, whose own smoke drifts for either as it likes.
const BLAST: Area = [[704.0, 440.0], [1480.0, 760.0]];

const AREAS: &Areas = &[
    // A thin arrow, a bow that is drawn and thin smoke change no more of a picture than its lamps and
    // clouds do.
    ("mirana_arrow/", Part::Only(FIGHT)),
    ("nevermore_shadowraze/04", Part::Only(BLAST)),
    ("nevermore_shadowraze/05", Part::Only(BLAST)),
    ("windrunner_powershot/01", Part::Only(FIGHT)),
    ("windrunner_powershot/02", Part::Only(FIGHT)),
    // The caster's own flames flicker for either as they like.
    (
        "lina_light_strike_array/",
        Part::AllBut([[640.0, 440.0], [768.0, 592.0]]),
    ),
    (GROWS, Part::Only([[848.0, 400.0], [1136.0, 552.0]])),
];
/// The body of the game grows, and its shadow with it, of which a match tells nothing. So only what is
/// around the body is compared, and so many squares change elsewhere on each picture of the game.
const GROWS: &str = "sven_black_king_bar/";
const FAR_FROM_WHAT_GROWS: [usize; 4] = [58, 81, 125, 144];

/// Moments before a spell strikes. The ground of the game still has the burns of an earlier one, which
/// fade.
const NOT_YET: [&str; 1] = ["lina_light_strike_array/01_0500ms"];
/// So many squares change at most where nothing happens, for trees sway: 15 on the picture of the game.
const SWAYS: usize = 20;

/// Pictures that are further from ours than usual, by how much at most, and why.
const KNOWN: &Known = &[
    (
        "a thin arrow, a bow that is drawn and the last smoke change no more than the clouds do",
        &[
            ("mirana_arrow/04_1100ms", within(1.7, 75.0, 24.0)),
            ("windrunner_powershot/03_1100ms", within(2.4, 125.0, 24.0)),
        ],
    ),
    (
        "the spell goes off in that very moment, and here it is a frame old",
        &[("nevermore_shadowraze/01_0600ms", within(2.8, 300.0, 24.0))],
    ),
    (
        "the ground of the game is still burnt by the spell filmed before",
        &[("lina_light_strike_array/02_0750ms", within(1.7, 80.0, 24.0))],
    ),
    (
        "it goes off in that very moment, and the ground of the game is still burnt",
        &[("lina_light_strike_array/03_0950ms", within(1.7, 70.0, 30.0))],
    ),
    (
        "the opening web strands and cast flash settle by chance",
        &[
            ("broodmother_spin_web/02_0700ms", within(1.95, 60.0, 24.0)),
            (
                "faceless_void_chronosphere/01_0400ms",
                within(1.7, 115.0, 24.0),
            ),
        ],
    ),
    (
        "the game throws ice all around the caster, and a match tells only of what hits somebody",
        &[
            (
                "crystal_maiden_freezing_field/01_0400ms",
                within(2.0, 400.0, 70.0),
            ),
            (
                "crystal_maiden_freezing_field/02_1000ms",
                within(2.2, 200.0, 24.0),
            ),
        ],
    ),
    (
        "the scripts say 1200 units a second, and the expanding-cone centre advances faster to \
         clear the starting radius across full distance, so the wave leads and fades earlier",
        &[
            ("lina_dragon_slave/02_0600ms", within(1.7, 150.0, 24.0)),
            ("lina_dragon_slave/03_0750ms", within(1.7, 110.0, 24.0)),
            ("lina_dragon_slave/04_0900ms", within(1.7, 140.0, 24.0)),
            ("lina_dragon_slave/05_1100ms", within(1.7, 60.0, 38.0)),
            ("lina_dragon_slave/06_1300ms", within(1.7, 60.0, 50.0)),
        ],
    ),
];

fn of_frame(frame: &FrameCapture) -> Picture {
    let size = [frame.meta.viewport[0], frame.meta.viewport[1]];
    of_pixels(size, &frame.rgba8)
}

/// The name of each picture and the place of its stage.
fn taken() -> Vec<(String, usize)> {
    let stage_of = |id| SPELL_STAGES.iter().position(|stage| stage.id == id);
    let taken = moments().zip(super::pictures(moments()));
    let taken = taken.map(|((stage, _), name)| {
        let name = name.with_extension("").to_string_lossy().into_owned();
        (name, stage_of(stage.id).expect("its own stage"))
    });
    taken.collect()
}

#[test]
fn a_spell_changes_as_much_of_the_picture_as_in_the_game_and_to_the_same_colour() {
    let ours: Vec<_> = films()
        .iter()
        .flat_map(|film| film.pictures.clone())
        .collect();
    let stages: Vec<_> = films().iter().map(|film| film.before.clone()).collect();
    let mut ours = changes(&taken(), &ours, &stages, AREAS);
    let mut game = of_the_game();
    ours.retain(|(name, _)| !NOT_YET.contains(&name.as_str()));
    game.retain(|(name, _)| !NOT_YET.contains(name));
    expect_alike(&ours, &game, KNOWN);
}

/// How many squares have a colour that is not on the way from what the stage was to the empty ground.
fn unlike_a_fading_burn(part: Part, picture: &Picture, [before, ground]: [&Picture; 2]) -> usize {
    let is_unlike = |&square: &usize| {
        let way: [f32; 3] =
            std::array::from_fn(|channel| ground[square][channel] - before[square][channel]);
        let own: [f32; 3] =
            std::array::from_fn(|channel| picture[square][channel] - before[square][channel]);
        let along = |by: [f32; 3]| by.iter().zip(way).map(|(by, way)| by * way).sum::<f32>();
        let share = (along(own) / along(way).max(1e-6)).clamp(0.0, 1.0);
        let off = std::array::from_fn(|channel| own[channel] - way[channel] * share);
        furthest(off) > CHANGED && part.has(middle_of(square))
    };
    (0..picture.len()).filter(is_unlike).count()
}

/// How many squares are not as before at the moments of [`NOT_YET`], but for burns that fade.
fn struck_too_early(pictures: &[Picture], stages: &[Picture]) -> Vec<usize> {
    let ground = empty_ground(stages);
    let taken = taken().into_iter().zip(pictures);
    let early = taken.filter(|((name, _), _)| NOT_YET.contains(&name.as_str()));
    let struck = early.map(|((name, stage), picture)| {
        unlike_a_fading_burn(part_of(AREAS, &name), picture, [&stages[stage], &ground])
    });
    struck.collect()
}

#[test]
fn the_ground_is_as_it_was_until_a_spell_strikes() {
    let ours = films().iter().flat_map(|film| film.pictures.clone());
    let stages: Vec<_> = films().iter().map(|film| film.before.clone()).collect();
    let struck = struck_too_early(&ours.collect::<Vec<_>>(), &stages);
    let is_still = struck.iter().map(|&squares| squares <= SWAYS);
    expect(
        (is_still.collect::<Vec<_>>(), &struck),
        Expected::contract(
            "no more changes than trees sway on the picture of build 7029",
            (vec![true; NOT_YET.len()], &struck),
        ),
    );
}

/// How many squares change that are not compared on the pictures of [`GROWS`].
fn changed_elsewhere(pictures: &[Picture], stages: &[Picture]) -> Vec<usize> {
    let ground = empty_ground(stages);
    let about = part_of(AREAS, GROWS);
    let taken = taken().into_iter().zip(pictures);
    let own = taken.filter(|((name, _), _)| name.starts_with(GROWS));
    let elsewhere = own.map(|((_, stage), picture)| {
        let squares =
            (0..picture.len()).map(|at| change_of(at, picture, [&stages[stage], &ground]));
        let far = squares.filter(|square| !about.has(square.place));
        far.filter(|square| furthest(square.by) > CHANGED).count()
    });
    elsewhere.collect()
}

#[test]
fn no_more_changes_far_from_a_body_that_grows_than_in_the_game() {
    let ours = films().iter().flat_map(|film| film.pictures.clone());
    let stages: Vec<_> = films().iter().map(|film| film.before.clone()).collect();
    let ours = changed_elsewhere(&ours.collect::<Vec<_>>(), &stages);
    let pairs = ours.iter().zip(FAR_FROM_WHAT_GROWS);
    let is_less = pairs.map(|(&ours, game)| ours <= game);
    expect(
        (is_less.collect::<Vec<_>>(), &ours),
        Expected::contract(
            "no more squares than on the pictures of build 7029",
            (vec![true; FAR_FROM_WHAT_GROWS.len()], &ours),
        ),
    );
}

/// What is around the hand that has thrown a hook, by the squares of the picture: the cuff and the
/// shoulder of an arm that is held out, and the ground where a hook would hang if it still had one.
/// Then the colours these have on the pictures of build 7029.
const ARM: [(usize, [[f32; 3]; 3]); 6] = [
    (
        at([44, 45]),
        [
            [251.0, 228.0, 215.0],
            [255.0, 230.0, 213.0],
            [255.0, 253.0, 249.0],
        ],
    ),
    (
        at([48, 56]),
        [
            [202.0, 139.0, 133.0],
            [202.0, 139.0, 133.0],
            [176.0, 118.0, 111.0],
        ],
    ),
    (
        at([42, 50]),
        [
            [162.0, 130.0, 116.0],
            [196.0, 139.0, 128.0],
            [223.0, 137.0, 121.0],
        ],
    ),
    (
        at([43, 51]),
        [
            [140.0, 117.0, 94.0],
            [147.0, 113.0, 94.0],
            [165.0, 101.0, 87.0],
        ],
    ),
    (
        at([48, 50]),
        [[106.0, 82.0, 60.0], [109.0, 85.0, 62.0], [78.0, 44.0, 38.0]],
    ),
    (
        at([60, 55]),
        [[107.0, 97.0, 79.0], [98.0, 83.0, 67.0], [99.0, 85.0, 69.0]],
    ),
];

/// Pudge used to drop the arm as soon as the hook had left, with another hook in the hand.
#[test]
fn who_throws_a_hook_holds_the_empty_hand_out_until_it_comes_back() {
    let pictures = ["02_0600ms", "03_0750ms", "04_0900ms"];
    let taken = taken();
    let ours: Vec<_> = films().iter().flat_map(|film| &film.pictures).collect();
    let found = pictures.map(|picture| {
        let name = format!("pudge_meat_hook/{picture}");
        let index = taken.iter().position(|(own, _)| *own == name);
        ours[index.expect("a picture of the hook")]
    });
    let off: Vec<_> = ARM
        .iter()
        .flat_map(|(square, colours)| {
            let pairs = found.iter().zip(colours);
            let pairs = pairs.map(move |(ours, game)| (*square, ours[*square], *game));
            pairs.filter(|(_, ours, game)| (0..3).any(|by| (ours[by] - game[by]).abs() > 32.0))
        })
        .collect();
    expect(
        off,
        Expected::contract("each is as on the pictures of build 7029", Vec::new()),
    );
}

/// So that what is asked of ours is what is on the pictures.
#[test]
fn what_the_game_changes_is_what_is_on_its_pictures() {
    let Some(at) = game_pictures() else {
        return;
    };
    let game = moments().map(|(stage, after)| of_file(&stage.picture_of_the_game(&at, after)));
    let stages = SPELL_STAGES.iter();
    let stages = stages.map(|stage| of_file(&at.join(stage.id).join("00_before.png")));
    let [game, stages] = [game.collect::<Vec<_>>(), stages.collect::<Vec<_>>()];
    let struck = struck_too_early(&game, &stages);
    expect(
        struck.iter().all(|&squares| squares <= SWAYS),
        Expected::contract("nothing has struck there on film either", true),
    );
    expect(
        changed_elsewhere(&game, &stages),
        Expected::contract("so many are on film", FAR_FROM_WHAT_GROWS.to_vec()),
    );
    let measured = changes(&taken(), &game, &stages, AREAS);
    expect(
        rounded(&measured),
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

/// Build 7029 takes how steep the ground is off its normals, and the rim of the round stone is
/// rounded off by them: the black that a Chronosphere lays on the ground is on it as well. Off the
/// shape of the rim it was too steep, and shone through all around the stone.
#[test]
fn the_rim_of_the_round_stone_is_as_dark_in_a_chronosphere_as_the_stone() {
    /// The lower half of the rim, by columns and rows of pixels.
    const RIM: [std::ops::Range<usize>; 2] = [830..1000, 505..600];
    /// On the pictures of the game nothing there is redder than 70, and it was up to 208 here.
    const LIT: u8 = 100;
    let compared: Vec<_> = compared().zip(frames()).collect();
    let shown = compared.iter().filter_map(|((stage, after), frame)| {
        let is_it = stage.id == "faceless_void_chronosphere";
        let [columns, rows] = RIM;
        let width = frame.meta.viewport[0] as usize;
        let places = rows.flat_map(|row| columns.clone().map(move |column| row * width + column));
        let red = places.map(|place| frame.rgba8[place * 4]);
        is_it.then(|| (*after, red.filter(|red| *red > LIT).count()))
    });
    expect(
        shown.collect::<Vec<_>>(),
        Expected::contract(
            "no pixel of the rim is lit, as on the pictures of build 7029",
            vec![(600, 0), (1000, 0)],
        ),
    );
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
