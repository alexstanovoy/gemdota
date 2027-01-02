//! Every row of the table of forms, and the bodies of some who died in one.
use super::*;
use gemdota_testkit::capture::looks::rows::RowStage;

/// The mean colours of the quarters of a portrait: the two at its top, then those below them.
pub(super) type Quarters = [[i32; 3]; 4];

pub(super) fn quarters(frame: &FrameCapture) -> Quarters {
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
pub(super) fn distance(one: &[[i32; 3]], other: &[[i32; 3]]) -> i32 {
    let pairs = one.as_flattened().iter().zip(other.as_flattened());
    let apart = pairs.map(|(one, other)| (one - other).abs()).sum::<i32>();
    apart / one.as_flattened().len() as i32
}

/// The portraits of build 7029, by the names of the stages. Its HUD lays a mask over those of who is
/// hexed or in a box, which the client does not have. A dragon of the fourth level was not filmed.
const FILMED: [(&str, Quarters); 17] = [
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
        "form_muerta",
        [
            [141, 148, 114],
            [105, 125, 77],
            [86, 151, 118],
            [76, 165, 126],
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
    let table = include_str!("../../../../gemdota_cooker/data/forms.tsv");
    let rows = table.lines().filter(|line| !line.starts_with('#'));
    let named = rows.map(|row| {
        let mut cells = row.split('\t').skip(1);
        let [cause, level] = [cells.next(), cells.next()].map(|cell| cell.expect("a cell"));
        (cause, level.parse().expect("a level"))
    });
    let staged = ROW_STAGES.iter().map(|row| (row.cause, row.level));
    let staged = staged.chain(super::super::bodies::couriers::ROWS);
    let [mut named, mut staged]: [Vec<(&str, u8)>; 2] = [named.collect(), staged.collect()];
    named.sort_unstable();
    staged.sort_unstable();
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

/// The outlines of a body before and in its form, against the ground behind each.
fn outlines(row: &RowStage, area: Area) -> [Vec<bool>; 2] {
    static GROUNDS: OnceLock<BTreeMap<String, FrameCapture>> = OnceLock::new();
    let grounds = GROUNDS.get_or_init(|| {
        let native = native_harness();
        let pack = looks_pack_dir(native);
        let place = |frame: &FrameCapture, row: &RowStage| {
            subject(&row.look, frame)
                .pos_q16
                .map(|part| (part + (1 << 15)) >> 16)
        };
        let specs: Vec<_> = ROW_STAGES
            .iter()
            .flat_map(|row| {
                let [before, during] = frames_of(row).map(|frame| place(frame, row));
                let day = LookStage::ground(row.look.spell.id, before, pack);
                let day = FrameSpec {
                    id: format!("{}_before", day.id),
                    ..day
                };
                [day, row.ground(during, pack)]
            })
            .collect();
        let _gpu = super::super::gpu_permit();
        let frames = native.capture_batch(&specs).expect("capture the ground");
        let grounds = specs.into_iter().map(|spec| spec.id).zip(frames).collect();
        save(&grounds);
        grounds
    });
    let [before, during] = frames_of(row);
    let id = format!("look_ground_{}", row.look.spell.id);
    let columns = area[2] as usize;
    let outline = |frame, ground: &str| solid(&covered(frame, &grounds[ground], area), columns);
    [
        outline(before, &format!("{id}_before")),
        outline(during, &id),
    ]
}

/// How many pixels an outline has in it.
fn size_of(outline: &[bool]) -> usize {
    outline.iter().filter(|&&is_in| is_in).count()
}

/// A tint, a glow or a mark over the head would change the colours of a body and not its outline.
#[test]
fn every_form_takes_the_place_of_the_body_in_the_world_and_on_the_portrait() {
    /// Around who the camera is on, and clear of what is over their head.
    const BODY: Area = [780, 430, 360, 330];
    /// Both faces of Terrorblade are dark before a dark ground. On film so many pixels of them differ.
    const DARK_FACES: (&str, usize) = ("form_terrorblade", 2767);
    for row in &ROW_STAGES {
        let [before, during] = frames_of(row);
        let id = row.look.spell.id;
        // The least of the others is 3330.
        let portrait = changed(during, before, PORTRAIT);
        let is_changed = if id == DARK_FACES.0 {
            portrait.abs_diff(DARK_FACES.1) * 7 < DARK_FACES.1
        } else {
            portrait > 2500
        };
        hold("the portrait changes", is_changed, (id, portrait));
        let drawn = [before, during].map(|frame| subject(&row.look, frame).form.clone());
        let form = Some(format!("{}/{}", row.cause, row.level));
        expect(
            (id, drawn),
            Expected::contract("the body is drawn in its form", (id, [None, form])),
        );
        let [before, during] = outlines(row, BODY);
        let both = before.iter().zip(&during);
        let both = both.filter(|(before, during)| **before && **during).count();
        let either = size_of(&before) + size_of(&during) - both;
        // The most is 58, for Tiny after his first level of many.
        let shared = both * 100 / either.max(1);
        hold("the body changes its outline", shared < 70, (id, shared));
    }
}

/// Which squares of a part of the picture an outline fills at least by half.
fn filled(outline: &[bool], area: Area) -> Vec<bool> {
    const SQUARE: usize = 10;
    let columns = area[2] as usize;
    let rows = outline.len() / columns;
    let places = (0..rows / SQUARE).flat_map(|row| (0..columns / SQUARE).map(move |at| (row, at)));
    let is_filled = |(row, column): (usize, usize)| {
        let inside = (0..SQUARE * SQUARE).filter(|at| {
            let [x, y] = [column * SQUARE + at % SQUARE, row * SQUARE + at / SQUARE];
            outline[y * columns + x]
        });
        inside.count() * 2 >= SQUARE * SQUARE
    };
    places.map(is_filled).collect()
}

/// The same of the pictures of build 7029, by the names of the stages.
fn filmed_outlines() -> impl Iterator<Item = (&'static str, Vec<bool>)> {
    const COLUMNS: u32 = 36;
    let rows = include_str!("outlines.tsv").lines();
    rows.filter(|row| !row.starts_with('#')).map(|row| {
        let (name, squares) = row.split_once('\t').expect("a name and its squares");
        let squares = squares.split(' ').flat_map(|row| {
            let row = u64::from_str_radix(row, 16).expect("a row of squares");
            (0..COLUMNS).rev().map(move |at| row >> at & 1 == 1)
        });
        (name, squares.collect())
    })
}

/// How much of what either of two outlines covers they share, of a hundred.
fn shared(one: &[bool], other: &[bool]) -> usize {
    let pairs = || one.iter().zip(other);
    let both = pairs().filter(|(one, other)| **one && **other).count();
    let either = pairs().filter(|(one, other)| **one || **other).count();
    both * 100 / either.max(1)
}

/// It stands where the body of the game does, as large and turned the same way.
#[test]
fn every_form_covers_the_same_of_the_screen_as_in_the_game() {
    const BELOW_THE_BAR: Area = [780, 460, 360, 300];
    /// Of a hundred. Wings beat and small bodies hardly fill a square, which leaves 46 for a pig and 48
    /// for a dragon. Turned another way they share 31 at the most.
    const ALIKE: usize = 44;
    let compared = filmed_outlines().map(|(id, filmed)| {
        let row = ROW_STAGES.iter().find(|row| row.look.spell.id == id);
        let row = row.expect("a stage that was filmed");
        let own = outlines(row, BELOW_THE_BAR);
        let [before, during] = own.map(|own| shared(&filled(&own, BELOW_THE_BAR), &filmed));
        println!("{id}: {during} of 100 is shared, {before} without the form");
        (id, during)
    });
    let unlike = compared.filter(|(_, shared)| *shared < ALIKE);
    expect(
        unlike.collect::<Vec<_>>(),
        Expected::contract("each covers the same as on film", Vec::new()),
    );
}

/// His body at night has none of its wings on it, unlike those of others.
#[test]
fn night_stalker_spreads_his_wings_at_night() {
    let mut rows = ROW_STAGES.iter();
    let night = rows.find(|row| row.look.spell.id == "form_night");
    let [_, night] = outlines(night.expect("his stage"), [700, 330, 520, 430]);
    // 14835 on film, seen from his side.
    let size = size_of(&night);
    hold("as large", (11_200..18_500).contains(&size), size);
}

#[test]
fn every_form_looks_on_its_portrait_as_in_the_game() {
    for (id, filmed) in FILMED {
        let row = ROW_STAGES.iter().find(|row| row.look.spell.id == id);
        let frames = frames_of(row.expect("a stage that was filmed"));
        let [before, during] = frames.map(|frame| distance(&quarters(frame), &filmed));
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
            let apart = distance(&one, &other);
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

/// Green, red, blue and black: each level of the dragon comes in its own colour.
#[test]
#[ignore = "red: GD-G06-004: a dragon of any level comes in all four colours at once"]
fn an_elder_dragon_comes_in_the_colour_of_its_level() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId, Target};
    use gemdota_engine::api::Action;

    const BURSTS: [&str; 4] = [
        "dragon_knight_transform_green",
        "dragon_knight_transform_red",
        "dragon_knight_transform_blue",
        "dragon_knight_transform_black",
    ];
    let mut stage = Stage::demo(HeroId::DRAGON_KNIGHT);
    stage.cheat(Cheat::Wtf { on: true });
    stage.order(Action::Hold);
    let mut results = [([false; 4], 0_usize, false); 4];
    for (idx, level) in [1_u8, 2, 3, 4].into_iter().enumerate() {
        match level {
            1 => stage.cheat(Cheat::Levels { count: 5 }),
            2 => stage.cheat(Cheat::Levels { count: 6 }),
            3 => stage.cheat(Cheat::Levels { count: 6 }),
            _ => stage.cheat(Cheat::ToggleUpgrade { scepter: true }),
        }
        stage.ticks(4);
        stage.cheat(Cheat::MaxAbilities);
        stage.ticks(10);
        stage.forget();
        stage.cast("dragon_knight_elder_dragon_form", Target::None);
        let film = stage.film_ticks(60);
        let heard = stage.heard("Hero_DragonKnight.ElderDragonForm");
        let seen = BURSTS.map(|burst| film.saw(burst));
        results[idx] = (seen, heard, stage.peak() > 0.05);
    }
    let only = |level: usize| (std::array::from_fn(|burst| burst == level), 1, true);
    expect(
        results,
        Expected::contract(
            "one burst a level, in the order green, red, blue, black, and the roar each time",
            [only(0), only(1), only(2), only(3)],
        ),
    );
}

/// A red haze is about him for as long as he is a wolf, and ends with the form.
#[test]
#[ignore = "red: GD-G12-025: Lycan is a wolf without the haze of one"]
fn lycan_is_seen_in_the_haze_of_a_wolf_and_heard_to_become_one() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};

    let mut stage = Stage::against(HeroId::LYCAN, HeroId::AXE, [500, 0]);
    let own = stage.own().id;
    stage.cast("lycan_shapeshift", Target::None);
    let film = stage.film_ticks(80);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Lycan.Shapeshift.Cast") > 0,
        Expected::contract("Shapeshift is heard", true),
    );
    expect(
        film.played(own, "lycan_wolf_idle"),
        Expected::contract("Lycan takes wolf form", true),
    );
    let haze = [
        "lycan_shapeshift_buff.vpcf",
        "lycan_shapeshift_portrait.vpcf",
    ];
    let unseen: Vec<&str> = haze
        .into_iter()
        .filter(|name| film.drawn_whole(name) == 0)
        .collect();
    expect(
        unseen,
        Expected::contract(
            "both Shapeshift haze systems draw whole",
            Vec::<&str>::new(),
        ),
    );
    // Shapeshift lasts 25 s (750 ticks); once wolf form expires, both haze effects must end.
    for _ in 0..840 {
        stage.ticks(1);
        if !stage.wears(own, "modifier_lycan_shapeshift") {
            break;
        }
    }
    stage.ticks(10);
    let lingering: Vec<&str> = haze
        .into_iter()
        .filter(|name| !stage.effects(name).is_empty())
        .collect();
    expect(
        (stage.wears(own, "modifier_lycan_shapeshift"), lingering),
        Expected::contract(
            "Shapeshift ends and its haze clears with the form",
            (false, Vec::<&str>::new()),
        ),
    );
}

/// The bitten ally changes as Lycan himself does.
#[test]
#[ignore = "red: GD-G12-030: whom Lycan bites becomes a wolf with nothing to be seen of the change"]
fn whom_a_wolf_bite_turns_is_seen_and_heard_to_become_a_wolf() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};

    let mut stage = Stage::against(HeroId::LYCAN, HeroId::AXE, [450, 0]);
    stage.upgrade(true);
    stage.upgrade(false);
    let ally = stage.summon(HeroId::LUNA, false, [-250, 0]);
    stage.ticks(10);
    stage.forget();
    stage.cast("lycan_wolf_bite", Target::Unit(ally));
    let film = stage.film_ticks(75);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Lycan.Shapeshift.Cast") > 0,
        Expected::contract("Wolf Bite is heard", true),
    );
    expect(
        film.played(ally, "wolf"),
        Expected::contract("the bitten ally becomes a wolf", true),
    );
    let change = ["lycan_shapeshift_cast.vpcf", "lycan_wolfbite_ambient.vpcf"];
    let unseen: Vec<&str> = change
        .into_iter()
        .filter(|name| film.drawn_whole(name) == 0)
        .collect();
    expect(
        unseen,
        Expected::contract(
            "the Wolf Bite change and haze draw whole",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-020: no fact starts nightstalker_change or nightstalker_night_buff"]
fn dusk_is_heard_and_night_stalker_is_seen_to_change() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId};

    let mut stage = Stage::alone(HeroId::NIGHT_STALKER);
    let own = stage.own().id;
    stage.cheat(Cheat::TimeOfDay { night: true });
    let dusk = stage.film_ticks(45);
    stage.expect_heard(&[("General.Night", 1)]);
    let seqs = dusk.sequences_of(own);
    expect(
        seqs.iter().any(|name| name.starts_with("night")),
        Expected::contract("Night Stalker takes his night body", true),
    );
    expect(
        [
            (
                dusk.drawn_whole("nightstalker_change.vpcf") > 0,
                dusk.copies("nightstalker_change.vpcf"),
            ),
            (
                dusk.drawn_whole("nightstalker_night_buff.vpcf") > 0,
                dusk.copies("nightstalker_night_buff.vpcf"),
            ),
        ],
        Expected::contract(
            "at dusk his transformation and night aura each draw whole once",
            [(true, 1), (true, 1)],
        ),
    );
    stage.forget();
    stage.cheat(Cheat::TimeOfDay { night: false });
    let dawn = stage.film_ticks(45);
    stage.expect_heard(&[("General.Morning", 1)]);
    expect(
        (
            dawn.drawn_whole("nightstalker_change.vpcf") > 0,
            dawn.copies("nightstalker_change.vpcf"),
            stage.effects("nightstalker_night_buff.vpcf").is_empty(),
        ),
        Expected::contract(
            "at dawn his transformation draws whole once and his night aura ends",
            (true, 1, true),
        ),
    );
}
