//! What illusions are painted with, on their own side and on the other.
use super::{Area, Group, count, hold, pixels, worn::name_of};
use gemdota_testkit::{
    Expected,
    capture::{
        FrameCapture,
        looks::{
            LookMoment, LookStage,
            copies::{COAT_STAGES, COPY_STAGES, SIDES},
        },
    },
    expect,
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

struct DoubleComing {
    stage: super::super::bodies::stage::Stage,
    double: dotaoss_proto::UnitView,
    light: usize,
    moves: Vec<String>,
}

fn tempest_double_comes() -> DoubleComing {
    use dotaoss_proto::{Cheat, HeroId, Target};

    let mut stage = super::super::bodies::stage::Stage::alone(HeroId::ARC_WARDEN);
    let stand = stage.spot([0, -500]);
    let look_at = stage.spot([0, -625]);
    let double_at = stage.spot([0, -750]);
    stage.cheat(Cheat::Teleport { at: stand });
    stage.ticks(8);
    stage.focus(look_at);
    stage.ticks(4);
    stage.forget();
    stage.cast("arc_warden_tempest_double", Target::Pos(double_at));
    let own_id = stage.own().id;
    let mut light = 0_usize;
    let mut moves = Vec::new();
    for _ in 0..60 {
        stage.ticks(1);
        light += stage.effects("generic_hero_status/respawn").len();
        if let Some(double) = stage
            .units()
            .into_iter()
            .find(|unit| unit.hero == Some(HeroId::ARC_WARDEN) && unit.id != own_id)
        {
            let cast = stage.screen.presenter.client().cast();
            if let Some(seq) = cast.sequence(double.id) {
                moves.push(seq.to_owned());
            }
        }
    }
    moves.dedup();
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_ArcWarden.TempestDouble") > 0,
        Expected::contract("Tempest Double is heard", true),
    );
    let double = stage
        .units()
        .into_iter()
        .find(|unit| unit.hero == Some(HeroId::ARC_WARDEN) && unit.id != own_id)
        .expect("a Tempest Double");
    DoubleComing {
        stage,
        double,
        light,
        moves,
    }
}

/// In the game it comes wrapped in white light, with the leap of a spawn.
#[test]
#[ignore = "red: GD-G02-012: a double is there at once: no light, and no leap of a spawn"]
fn a_double_leaps_out_of_a_light_as_it_comes() {
    let coming = tempest_double_comes();
    let leaps = coming.moves.iter().any(|name| name.contains("spawn"));
    expect(
        (coming.light > 0, leaps),
        Expected::contract(
            "Tempest Double arrives in white light with a spawn sequence",
            (true, true),
        ),
    );
}

fn bar_bottom_centers(stage: &super::super::bodies::stage::Stage) -> Vec<[u32; 2]> {
    let client = stage.screen.presenter.client();
    let bars = client.world_overlay().bars().expect("bars over units");
    let viewport = bars.ui().viewport();
    let mut places: Vec<[u32; 2]> = bars
        .shown_plates()
        .filter(|plate| plate.kind.is_hero())
        .map(|plate| {
            let frame = viewport.physical(plate.frame.geometry.bounds());
            let [x, y, width, height] = frame.map(|edge| edge.raw() / 64);
            [x + width / 2, y + height].map(|edge| edge.max(0) as u32)
        })
        .collect();
    places.sort_by_key(|[_, y]| *y);
    places
}

fn body_darkness(stage: &super::super::bodies::stage::Stage, at: [u32; 2]) -> usize {
    let [width, height] = stage.screen.size;
    let left = at[0].saturating_sub(40).min(width - 80) as usize;
    let top = at[1].min(height - 80) as usize;
    let pixels = stage.screen.colours([left, top, 80, 80]);
    let dark = pixels
        .iter()
        .filter(|pixel| pixel.iter().all(|&channel| channel < 70))
        .count();
    dark * 100 / pixels.len()
}

/// The game paints its body black, with a violet shine.
#[test]
#[ignore = "red: GD-G02-011: its body is painted as his own, and not black"]
fn a_double_is_as_dark_as_a_shadow() {
    let coming = tempest_double_comes();
    let _double_id = coming.double.id;
    let places = bar_bottom_centers(&coming.stage);
    expect(places.len(), Expected::contract("two hero bars in view", 2));
    let [own, other] = [places[0], places[1]].map(|place| body_darkness(&coming.stage, place));
    expect(
        (other, own, other > own + 10),
        Expected::contract(
            "the Tempest Double is much darker than Arc Warden himself",
            (other, own, true),
        ),
    );
}

/// The hero face, level, and timer dial on Arc Warden and his Tempest Double.
#[test]
#[ignore = "red: GD-G02-013: its bar has the face and the level of the hero, and no dial of its time"]
fn the_bar_of_a_double_has_a_face_and_a_dial_of_its_own() {
    let coming = tempest_double_comes();
    let client = coming.stage.screen.presenter.client();
    let bars = client.world_overlay().bars().expect("bars over units");
    let mut levels = 0_usize;
    let mut dials = 0_usize;
    let mut faces = Vec::new();
    for root in (0..).map_while(|index| bars.plate_root(index)) {
        let ui = bars.ui();
        let Ok(panel) = ui.panel(root) else {
            continue;
        };
        if !panel.geometry.visible {
            continue;
        }
        let level = ui
            .panel(ui.resolve(root, "LevelLabel").expect("LevelLabel"))
            .expect("panel");
        levels += usize::from(level.geometry.visible && level.text.is_some());
        dials += usize::from(panel.classes.iter().any(|class| class == "HasDial"));
        if let Ok(face_id) = ui.resolve(root, "HeroIcon")
            && let Ok(face) = ui.panel(face_id)
            && face.geometry.visible
        {
            faces.push(format!("{:?}", face.image));
        }
    }
    faces.sort();
    faces.dedup();
    expect(
        (faces.len(), [levels, dials]),
        Expected::contract(
            "Tempest Double shows its own face and a duration dial without a hero level",
            (2, [1, 1]),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-023: illusions come into being without a sound"]
fn each_illusion_of_a_phantasm_is_heard_as_it_appears() {
    use dotaoss_proto::{HeroId, Target};

    let mut stage = super::super::bodies::stage::Stage::alone(HeroId::CHAOS_KNIGHT);
    stage.cast("chaos_knight_phantasm", Target::None);
    let film = stage.film_ticks(60);
    let illusions = stage.units().iter().filter(|unit| unit.is_illusion).count();
    expect(
        (film.saw("illusion_created"), illusions > 0),
        Expected::contract("Phantasm spawns visible illusions", (true, true)),
    );
    stage.expect_heard(&[("Hero_ChaosKnight.Phantasm", 1)]);
    expect(
        stage.heard("General.Illusion.Create"),
        Expected::contract("one illusion creation sound per illusion", illusions),
    );
}

/// The illusions of a hero outlive it, and nothing happens to them as it dies.
#[test]
#[ignore = "red: GD-G16-028: every illusion bursts as if it were destroyed when its hero dies"]
fn illusions_live_on_through_the_death_of_their_hero() {
    use dotaoss_proto::{Cheat, HeroId, Target};

    let mut stage =
        super::super::bodies::stage::Stage::against(HeroId::PHANTOM_LANCER, HeroId::AXE, [1500, 0]);
    let aside = Target::Pos(stage.spot([100, 0]));
    stage.cast("phantom_lancer_doppelwalk", aside);
    stage.ticks(90);
    let copies = |stage: &super::super::bodies::stage::Stage| {
        stage
            .units()
            .iter()
            .filter(|unit| unit.is_illusion && unit.hp > 0)
            .count()
    };
    let before = copies(&stage);
    expect(
        (before, before >= 2),
        Expected::contract(
            "Doppelganger creates at least two living illusions",
            (before, true),
        ),
    );
    stage.forget();
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(36);
    stage.expect_heard(&[("Hero_PhantomLancer.Death", 1)]);
    expect(
        (copies(&stage), film.saw("illusion_killed.vpcf")),
        Expected::contract(
            "illusions stay alive and do not burst when their hero dies",
            (before, false),
        ),
    );
}

/// All illusions of his own doing (Spirit Lance, Doppelganger, Juxtapose) are golden with
/// `status_effect_phantom_lancer_illusion`, and those of an Illusion Rune are blue.
#[test]
#[ignore = "red: GD-G16-019: the illusion that a Spirit Lance leaves is blue"]
fn spirit_lance_leaves_a_golden_illusion() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId, RuneKind, Target};
    use gemdota_engine::api::Action;

    const COAT: &str = "status_effect_phantom_lancer_illusion.vpcf";
    let measure_tint = |stage: &Stage, pos: dotaoss_proto::Vec2| -> (usize, usize) {
        let [cx, cy] = stage.pixel_of(pos, 60);
        let [width, height] = stage.screen.size;
        let left = cx.saturating_sub(45) as usize;
        let top = cy.saturating_sub(45) as usize;
        let w = 90usize.min(width as usize - left);
        let h = 90usize.min(height as usize - top);
        let patch = stage.screen.colours([left, top, w, h]);
        let golden = patch
            .iter()
            .filter(|&&[r, g, b]| r > 110 && g > 80 && b < r / 3)
            .count();
        let azure = patch
            .iter()
            .filter(|&&[r, _, b]| b > 110 && r < b / 2)
            .count();
        (golden, azure)
    };

    // 1. Spirit Lance -> golden with live PL status coat.
    let (lance_ok, lance_gold, lance_blue) = {
        let mut lance_stage = Stage::against(HeroId::PHANTOM_LANCER, HeroId::AXE, [700, 0]);
        let known: Vec<_> = lance_stage
            .units()
            .into_iter()
            .map(|unit| unit.id)
            .collect();
        let foe = Target::Unit(lance_stage.foe().id);
        lance_stage.cast("phantom_lancer_spirit_lance", foe);
        let lance_film = lance_stage.film_ticks(78);
        lance_stage.expect_heard(&[
            ("Hero_PhantomLancer.SpiritLance.Throw", 1),
            ("Hero_PhantomLancer.SpiritLance.Impact", 1),
        ]);
        let lance_copy = lance_stage
            .units()
            .into_iter()
            .find(|unit| unit.is_illusion && !known.contains(&unit.id))
            .expect("Spirit Lance spawns an illusion");
        let (lance_gold, lance_blue) = measure_tint(&lance_stage, lance_copy.pos);
        (
            lance_film.was_live(COAT) && lance_gold > lance_blue && lance_gold > 100,
            lance_gold,
            lance_blue,
        )
    };

    // 2. Doppelganger -> golden with live PL status coat.
    let (doppel_ok, doppel_gold, doppel_blue) = {
        let mut doppel_stage = Stage::against(HeroId::PHANTOM_LANCER, HeroId::AXE, [1200, 0]);
        let known: Vec<_> = doppel_stage.units().into_iter().map(|u| u.id).collect();
        let aside = Target::Pos(doppel_stage.spot([120, 0]));
        doppel_stage.cast("phantom_lancer_doppelwalk", aside);
        let doppel_film = doppel_stage.film_ticks(70);
        doppel_stage.expect_aloud(0.05);
        let doppel_copy = doppel_stage
            .units()
            .into_iter()
            .find(|unit| unit.is_illusion && !known.contains(&unit.id))
            .expect("Doppelganger spawns illusions");
        let (doppel_gold, doppel_blue) = measure_tint(&doppel_stage, doppel_copy.pos);
        (
            doppel_film.was_live(COAT) && doppel_gold > doppel_blue && doppel_gold > 100,
            doppel_gold,
            doppel_blue,
        )
    };

    // 3. Juxtapose -> golden with live PL status coat.
    let (jux_ok, jux_gold, jux_blue) = {
        let mut jux_stage = Stage::against(HeroId::PHANTOM_LANCER, HeroId::AXE, [180, 0]);
        let known: Vec<_> = jux_stage.units().into_iter().map(|u| u.id).collect();
        let foe = Target::Unit(jux_stage.foe().id);
        jux_stage.order(Action::Attack(foe));
        let mut jux_film = super::super::bodies::stage::Film::default();
        let mut jux_copy_pos = None;
        for _ in 0..180 {
            jux_stage.record_ticks(2, &mut jux_film);
            if let Some(copy) = jux_stage
                .units()
                .into_iter()
                .find(|unit| unit.is_illusion && !known.contains(&unit.id))
            {
                jux_copy_pos = Some(copy.pos);
                break;
            }
        }
        let jux_pos = jux_copy_pos.expect("Juxtapose spawns an illusion on attacks");
        let (jux_gold, jux_blue) = measure_tint(&jux_stage, jux_pos);
        (
            jux_film.was_live(COAT) && jux_gold > jux_blue && jux_gold > 100,
            jux_gold,
            jux_blue,
        )
    };

    // 4. Illusion Rune -> blue, without PL's golden status coat.
    let (rune_ok, rune_gold, rune_blue) = {
        let mut rune_stage = Stage::alone(HeroId::PHANTOM_LANCER);
        rune_stage.cheat(Cheat::AllVision { on: true });
        rune_stage.cheat(Cheat::DemoRune {
            kind: RuneKind::Illusion,
        });
        rune_stage.ticks(20);
        let known: Vec<_> = rune_stage.units().into_iter().map(|u| u.id).collect();
        let rune = rune_stage
            .world_view()
            .runes
            .iter()
            .find(|rune| rune.kind == RuneKind::Illusion)
            .expect("Illusion Rune on the ground")
            .id;
        rune_stage.forget();
        rune_stage.order(Action::Take(rune));
        let rune_film = rune_stage.film_ticks(90);
        let rune_copy = rune_stage
            .units()
            .into_iter()
            .find(|unit| unit.is_illusion && !known.contains(&unit.id))
            .expect("Illusion Rune spawns illusions");
        let (rune_gold, rune_blue) = measure_tint(&rune_stage, rune_copy.pos);
        (
            !rune_film.was_live(COAT) && rune_blue > rune_gold,
            rune_gold,
            rune_blue,
        )
    };

    expect(
        (
            lance_ok,
            doppel_ok,
            jux_ok,
            rune_ok,
            [
                (lance_gold, lance_blue),
                (doppel_gold, doppel_blue),
                (jux_gold, jux_blue),
                (rune_gold, rune_blue),
            ],
        ),
        Expected::contract(
            "Spirit Lance, Doppelganger, and Juxtapose illusions wear live golden PL status coats while Illusion Rune copies are blue",
            (
                true,
                true,
                true,
                true,
                [
                    (lance_gold, lance_blue),
                    (doppel_gold, doppel_blue),
                    (jux_gold, jux_blue),
                    (rune_gold, rune_blue),
                ],
            ),
        ),
    );
}
