//! What illusions are painted with, on their own side and on the other.
use super::{Area, Group, count, hold, pixels, worn::name_of};
use gemdota_testkit::capture::{
    FrameCapture,
    looks::{
        LookMoment, LookStage,
        copies::{COAT_STAGES, COPY_STAGES, SIDES},
    },
};
use std::collections::BTreeMap;

/// All around the caster and what it makes, clear of the bars above them.
const AROUND: Area = [660, 330, 740, 420];

/// Before and after the spell, as a side sees them.
fn seen(stage: &LookStage, side: usize) -> [&'static FrameCapture; 2] {
    let frames = Group::Copies.frames();
    [LookMoment::Before, LookMoment::During].map(|moment| {
        let id = format!("{}_{}", stage.name(moment), SIDES[side].0);
        &frames[&id]
    })
}

/// The paint of a kind of illusion in build 7029.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Paint {
    /// What most of them have.
    Blue,
    Gold,
    DarkRed,
    /// Black with a shine of its own, which both sides see.
    Stone,
}

impl Paint {
    fn of(stage: &LookStage) -> Self {
        match stage.spell.id {
            "naga_siren_mirror_image" => Self::Blue,
            "chaos_knight_phantasm" => Self::DarkRed,
            "phantom_lancer_doppelwalk" => Self::Gold,
            _ => Self::Stone,
        }
    }

    fn is_on(self, [r, g, b]: [i32; 3]) -> bool {
        match self {
            Self::Blue => b > r + 60 && b > g + 25,
            Self::Gold => r > 140 && g > 90 && b < 60 && r > g + 20,
            Self::DarkRed => (31..150).contains(&r) && 10 * r > 22 * g && 10 * r > 22 * b,
            Self::Stone => r.max(g).max(b) < 12,
        }
    }

    /// The status effect of build 7029 that it is of.
    fn effect(self) -> &'static str {
        match self {
            Self::Blue => "status_effect_illusion",
            Self::Gold => "status_effect_phantom_lancer_illusion",
            Self::DarkRed => "chaos_knight_armageddon_illusion_status_effect",
            Self::Stone => "status_effect_terrorblade_reflection",
        }
    }

    /// The pixels its bodies have of it at least. Threads of light cover much of the stone.
    fn least(self) -> i64 {
        match self {
            Self::Blue => 8000,
            Self::Gold => 2000,
            Self::DarkRed => 11_000,
            Self::Stone => 1000,
        }
    }
}

/// The status effects that paint the heroes of a frame, one for each that has any.
fn paints(frame: &FrameCapture) -> Vec<&str> {
    let bodies = frame.world.units.iter().filter(|unit| unit.drawn);
    let paints = bodies.filter_map(|unit| unit.paint.as_deref());
    paints.map(name_of).collect()
}

/// How many more pixels have the paint of a stage once its illusions are there.
fn painted(stage: &LookStage, side: usize) -> i64 {
    let paint = Paint::of(stage);
    let [before, during] =
        seen(stage, side).map(|frame| count(frame, AROUND, |pixel| paint.is_on(pixel)) as i64);
    during - before
}

#[test]
fn each_kind_of_illusion_has_the_paint_of_the_game_for_its_own_side() {
    for stage in &COPY_STAGES {
        let painted = painted(stage, 0);
        let least = Paint::of(stage).least();
        hold(
            "bodies of its colour",
            painted > least,
            (stage.spell.id, painted),
        );
    }
}

/// To them an illusion is a hero as any other, but for those that all of build 7029 sees as such.
#[test]
fn no_status_effect_paints_an_illusion_for_the_other_side() {
    for stage in &COPY_STAGES {
        let paint = Paint::of(stage);
        let [own, other] = [0, 1].map(|side| seen(stage, side).map(paints));
        let id = stage.spell.id;
        hold(
            "nobody is painted before",
            [&own[0], &other[0]].iter().all(|paints| paints.is_empty()),
            (id, &own[0], &other[0]),
        );
        let is_right = !own[1].is_empty() && own[1].iter().all(|name| *name == paint.effect());
        hold("its own side sees all of them", is_right, (id, &own[1]));
        let shown = if paint == Paint::Stone {
            &own[1][..]
        } else {
            &[]
        };
        hold(
            "the other sees the stone and nothing else",
            other[1] == shown,
            (id, &other[1]),
        );
    }
}

#[test]
fn illusions_have_the_colours_of_plain_heroes_for_the_other_side() {
    for stage in &COPY_STAGES {
        let paint = Paint::of(stage);
        if paint == Paint::Stone {
            let [own, other] = [0, 1].map(|side| painted(stage, side));
            let seen = (stage.spell.id, own, other);
            hold("both sides see the stone", other * 10 > own * 8, seen);
            continue;
        }
        let copies = paints(seen(stage, 0)[1]).len();
        let [before, during] =
            seen(stage, 1).map(|frame| count(frame, AROUND, |pixel| paint.is_on(pixel)));
        hold(
            "no more of the paint than so many plain bodies have",
            during <= before * (1 + copies),
            (stage.spell.id, before, during, copies),
        );
    }
}

/// How far the colours of a shine are from white, as red and blue to a part of green.
fn shine(frame: &FrameCapture, area: Area) -> [f64; 2] {
    let is_shine = |&[r, g, b]: &[i32; 3]| {
        let brightest = r.max(g).max(b);
        g >= r && b >= r - 6 && b <= g + 14 && (50..230).contains(&brightest)
    };
    let sums = pixels(frame, area)
        .filter(is_shine)
        .fold([0; 3], |sum, pixel| {
            [0, 1, 2].map(|channel| sum[channel] + i64::from(pixel[channel]))
        });
    let [r, g, b] = sums.map(|sum| sum as f64);
    [r / g, b / g]
}

/// Where the stone has no threads of light, and how red and how blue its shine is there in build 7029.
const SHINES: [(&str, Area, [f64; 2]); 3] = [
    (
        "terrorblade_conjure_image",
        [1010, 440, 55, 80],
        [0.655, 0.995],
    ),
    ("terrorblade_reflection", [882, 533, 113, 80], [0.65, 0.95]),
    ("terrorblade_reflection", [870, 467, 83, 77], [0.66, 0.95]),
];

#[test]
fn the_stone_shines_in_the_colour_of_the_game() {
    for (id, area, filmed) in SHINES {
        let stage = COPY_STAGES.iter().find(|stage| stage.spell.id == id);
        let [_, during] = seen(stage.expect("a stage of stone"), 1);
        let own = shine(during, area);
        let is_as_filmed = (0..2).all(|part| (own[part] - filmed[part]).abs() <= 0.06);
        hold("as on film", is_as_filmed, (id, own, filmed));
    }
}

/// Status effects that paint a body in ways of their own, where on it no bar lies, and how much of red
/// and of blue the coat has to a part of green in build 7029, where that was filmed.
const COATS: [(&str, &str, Area, Option<[f64; 2]>); 5] = [
    (
        "pugna_decrepify",
        "status_effect_ghost",
        [1040, 480, 150, 130],
        Some([0.89, 0.81]),
    ),
    (
        "slardar_amplify_damage",
        "status_effect_slardar_amp_damage",
        [1040, 480, 150, 130],
        None,
    ),
    (
        "necrolyte_ghost_shroud",
        "status_effect_necrolyte_spirit",
        [880, 440, 150, 130],
        None,
    ),
    (
        "abaddon_borrowed_time",
        "status_effect_abaddon_borrowed_time",
        [840, 475, 260, 120],
        Some([0.32, 0.87]),
    ),
    (
        "life_stealer_rage",
        "status_effect_life_stealer_rage",
        [880, 440, 170, 140],
        None,
    ),
];

/// One of them has the strongest light on its rims of all, one is chrome, and one a picture.
#[test]
fn a_body_has_the_coat_of_its_status_effect_in_the_colour_of_the_game() {
    let frames = Group::Copies.frames();
    for (stage, (id, effect, area, filmed)) in COAT_STAGES.iter().zip(COATS) {
        let [before, during] =
            [LookMoment::Before, LookMoment::During].map(|moment| &frames[&stage.name(moment)]);
        let told = [before, during].map(paints);
        let is_right = told == [vec![], vec![effect]];
        hold(
            "it paints one body, and nobody before",
            is_right,
            (id, told),
        );
        let bodies = pixels(before, area).zip(pixels(during, area));
        let coat =
            bodies.filter(|(plain, coat)| (0..3).any(|at| plain[at].abs_diff(coat[at]) > 40));
        let coat: Vec<_> = coat.map(|(_, coat)| coat).collect();
        hold(
            "much of the body has another colour",
            coat.len() > 3000,
            (id, coat.len()),
        );
        let [r, g, b] =
            [0, 1, 2].map(|at| coat.iter().map(|coat| f64::from(coat[at])).sum::<f64>());
        if let Some(filmed) = filmed {
            let own = [r / g, b / g];
            let is_as_filmed = (0..2).all(|part| (own[part] - filmed[part]).abs() <= 0.06);
            hold("as on film", is_as_filmed, (id, own, filmed));
        }
    }
}

/// The bars over the units of a frame, by their kinds.
fn bars(frame: &FrameCapture) -> BTreeMap<&str, usize> {
    let mut kinds = BTreeMap::new();
    for plate in &frame.ui.world_plates {
        *kinds.entry(plate.class.as_str()).or_default() += 1;
    }
    kinds
}

#[test]
fn an_illusion_has_the_bar_of_a_creep_for_its_side_and_that_of_a_hero_for_the_other() {
    for stage in &COPY_STAGES {
        let id = stage.spell.id;
        let [own, other] = [0, 1].map(|side| seen(stage, side).map(bars));
        let more = |[before, during]: &[BTreeMap<&str, usize>; 2], kind: &str| {
            let [before, during] = [before, during].map(|bars| bars.get(kind).copied());
            during.unwrap_or(0) as i64 - before.unwrap_or(0) as i64
        };
        let told = [
            more(&own, "PlateCreepAlly"),
            more(&own, "PlateAllyHero"),
            more(&other, "PlateCreepEnemy"),
            more(&other, "PlateEnemyHero"),
        ];
        let copies = told[0];
        let wanted = match id {
            "terrorblade_reflection" => [0; 4],
            "terrorblade_conjure_image" => [1, 0, 1, 0],
            _ => [copies.max(1), 0, 0, copies.max(1)],
        };
        hold("as in build 7029", told == wanted, (id, told, wanted));
    }
}

/// What is on the dial beside a bar of a creep in build 7029, from the corner of the bar's panel.
const DIAL: [(&str, [u32; 2], [i32; 3]); 7] = [
    ("the middle", [16, 8], LEFT),
    ("the left of its ring", [9, 8], RING),
    ("the right of its ring", [23, 8], RING),
    ("the top of its ring", [16, 1], RING),
    ("the bottom of its ring", [16, 15], RING),
    ("what is over, on from the top", [17, 4], OVER),
    ("what is left, up to the top", [14, 4], LEFT),
];
const LEFT: [i32; 3] = [83, 150, 60];
const OVER: [i32; 3] = [27, 54, 17];
const RING: [i32; 3] = [4, 4, 4];
/// How far left of the bar's panel the places of the dial are counted from.
const DIAL_LEFT: i32 = 25;

/// The corners of the bars of own creeps whose dials no other bar lies over.
fn free_bars(frame: &FrameCapture) -> Vec<[i32; 2]> {
    let plates = &frame.ui.world_plates;
    let sides = |at: usize| plates[at].frame_q6.map(|side| side / 64);
    let is_free = |at: usize| {
        let [x, y, ..] = sides(at);
        // With the face and the level beside a bar, and the name over it.
        (at + 1..plates.len()).all(|other| {
            let [left, top, width, height] = sides(other);
            let is_beside = x < left - 30 || x - DIAL_LEFT > left + width + 30;
            is_beside || y + 16 < top - 20 || y > top + height
        })
    };
    let bars = (0..plates.len()).filter(|&at| plates[at].class == "PlateCreepAlly" && is_free(at));
    bars.map(sides).map(|[x, y, ..]| [x, y]).collect()
}

/// It is all light at first and goes dark clockwise from its top. The first of the illusions are a few
/// seconds old here.
#[test]
fn a_dial_beside_the_bar_of_an_own_illusion_tells_the_time_it_has() {
    let mut told = 0;
    for stage in &COPY_STAGES {
        let [_, during] = seen(stage, 0);
        for [x, y] in free_bars(during) {
            told += 1;
            for (what, [dx, dy], filmed) in DIAL {
                let at = [(x - DIAL_LEFT) as u32 + dx, y as u32 + dy, 1, 1];
                let own = pixels(during, at).next().expect("a pixel");
                let is_as_filmed = (0..3).all(|part| (own[part] - filmed[part]).abs() <= 6);
                hold(what, is_as_filmed, (stage.spell.id, own, filmed));
            }
        }
    }
    hold("those of three spells are free", told >= 7, told);
}
