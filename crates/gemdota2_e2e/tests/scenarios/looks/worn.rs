//! What heroes have about them for as long as they are drawn, by the items they wear from the start.
use super::{
    super::{deterministic_capture::native_harness, gpu_permit, pack_cache, screen::Screen},
    Area, Group, PORTRAIT, around, count, hold,
    rows::{distance, quarters},
    subject,
};
use dotaoss_proto::HeroId;
use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota2_testkit::{
    capture::{
        FrameCapture,
        looks::{LookMoment, LookStage, worn::WORN_STAGES},
    },
    hero_card, resolve_dota_dir,
};
use std::ops::RangeInclusive;

fn seen(stage: &LookStage) -> &'static FrameCapture {
    &Group::Worn.frames()[&stage.name(LookMoment::Before)]
}

/// The systems of a hero in build 7029, without the folder they are all in.
fn systems(stage: &LookStage) -> &'static [&'static str] {
    match stage.spell.id {
        "abaddon_borrowed_time" => &["abaddon_blade", "abaddon_ambient"],
        "arc_warden_tempest_double" => &["arc_warden_bracer_ambient", "arc_warden_ambient"],
        "nevermore_shadowraze1" => &[
            "shadow_fiend_ambient_eyes",
            "nevermore_trail",
            "nevermore_ambient_glow",
        ],
        "razor_plasma_field" => &["razor_ambient", "razor_ambient_main", "razor_whip"],
        "spectre_haunt" => &["spectre_ambient"],
        _ => &[
            "terrorblade_ambient_sword_l",
            "terrorblade_ambient_sword_r",
            "terrorblade_ambient_sword_blade",
            "terrorblade_ambient_sword_blade_2",
            "terrorblade_ambient_eyes",
            "terrorblade_feet_effects",
        ],
    }
}

/// The name of a system without its folder and its ending.
pub(super) fn name_of(system: &str) -> &str {
    let file = system.rsplit('/').next().unwrap_or(system);
    file.strip_suffix(".vpcf").unwrap_or(file)
}

#[test]
fn heroes_have_about_them_what_their_items_bring() {
    for stage in &WORN_STAGES {
        let frame = seen(stage);
        let hero = subject(stage, frame);
        let feet = hero.pos_q16.map(|axis| axis as f32 / 65_536.0);
        let folder = stage
            .subject()
            .replace("npc_dota_", "particles/units/heroes/");
        let own = frame.effects.iter();
        let own: Vec<_> = own
            .filter(|effect| effect.root.starts_with(&folder))
            .collect();
        let mut names: Vec<_> = own.iter().map(|effect| name_of(&effect.root)).collect();
        names.sort_unstable();
        let mut wanted = systems(stage).to_vec();
        wanted.sort_unstable();
        hold(
            "each of them once",
            names == wanted,
            (stage.spell.id, &names),
        );
        for effect in own {
            // One that only holds others together has no particles of its own.
            let is_drawn = effect.draws.iter().any(|draw| draw.count > 0);
            let is_holder = effect.root.ends_with("razor_ambient_main.vpcf");
            hold("it is drawn", is_drawn != is_holder, &effect.root);
            let is_set = |point: &&[f32; 3]| point.iter().any(|axis| *axis != 0.0);
            let is_on_body = |[x, y, _]: &[f32; 3]| (x - feet[0]).hypot(y - feet[1]) < 150.0;
            let mut points = effect.points.iter().filter(is_set);
            let is_there = points.all(is_on_body);
            hold(
                "it is on the body",
                is_there,
                (&effect.root, &effect.points),
            );
        }
    }
}

/// The light of a system at one of its points: so many pixels of a colour at least, no farther from
/// there than this.
struct Glow {
    system: &'static str,
    point: usize,
    is_red: bool,
    reach: i32,
    least: usize,
}

const fn glow(system: &'static str, point: usize, reach: i32, least: usize) -> Glow {
    Glow {
        system,
        point,
        is_red: false,
        reach,
        least,
    }
}

/// About two thirds of what there is. The bodies themselves have next to nothing as bright.
const GLOWS: [Glow; 7] = [
    glow("abaddon_blade", 0, 30, 250),
    glow("arc_warden_ambient", 1, 30, 230),
    Glow {
        is_red: true,
        ..glow("shadow_fiend_ambient_eyes", 1, 20, 28)
    },
    glow("razor_whip", 0, 16, 90),
    glow("razor_whip", 3, 16, 90),
    glow("terrorblade_ambient_sword_l", 0, 40, 350),
    // Two slits of 2 pixels. On film, 2.6 times as large, they have 10 to 14.
    glow("terrorblade_ambient_eyes", 0, 16, 3),
];

/// How many pixels of an area glow in the colour of fire, or else in that of lightning.
fn glowing(frame: &FrameCapture, area: Area, is_red: bool) -> usize {
    count(frame, area, |[r, g, b]| {
        if is_red {
            r > 200 && g < 140 && b < 140
        } else {
            g > 200 && b > 200
        }
    })
}

#[test]
fn eyes_and_weapons_glow_where_the_model_has_them() {
    for of in &GLOWS {
        let mut stages = WORN_STAGES.iter();
        let stage = stages.find(|stage| systems(stage).contains(&of.system));
        let frame = seen(stage.expect("a hero with it"));
        let mut effects = frame.effects.iter();
        let effect = effects.find(|effect| name_of(&effect.root) == of.system);
        let lit = effect.map(|effect| {
            let area = around(frame, effect.points[of.point], 0, of.reach);
            glowing(frame, area, of.is_red)
        });
        hold("it glows", lit > Some(of.least), (of.system, of.point, lit));
    }
}

/// The hero of a stage, in the world and on the portrait.
fn face(id: &str) -> &'static FrameCapture {
    let mut stages = WORN_STAGES.iter();
    seen(stages.find(|stage| stage.spell.id == id).expect("a stage"))
}

#[test]
fn eyes_glow_on_the_portrait_as_well() {
    // Those of Spectre are painted on, and Razor turns away. Abaddon has two sparks under his hood.
    let faces = [
        ("abaddon_borrowed_time", [570, 960, 30, 14], 12),
        ("arc_warden_tempest_double", [580, 980, 30, 10], 40),
    ];
    for (id, area, least) in faces {
        let lit = glowing(face(id), area, false);
        hold("the face glows", lit > least, (id, lit));
    }
}

/// How many pixels of a face glow in build 7029, and how many may here: the heads sway a little.
#[test]
fn as_much_of_a_face_glows_as_in_the_game() {
    let filmed = [
        // 95 on film.
        ("nevermore_shadowraze1", PORTRAIT, true, 70..=120),
        // 32 on film: two slits deep under his brow, and next to nothing around them.
        (
            "terrorblade_conjure_image",
            [588, 1000, 30, 24],
            false,
            20..=45,
        ),
    ];
    for (id, area, is_red, glows) in filmed {
        let lit = glowing(face(id), area, is_red);
        hold("as on film", glows.contains(&lit), (id, lit));
    }
}

/// His lightning is at his whip and at his feet. A system of his scatters more of it over the body of a
/// point that is of no body, which the game draws nothing for.
#[test]
fn no_lightning_strikes_beside_the_head_of_razor_or_over_his_chest() {
    // In percent. Build 7029 has 0.0 beside the head by noon and by night, and 2 to 13 on the chest,
    // where the arms glow.
    let parts = [
        ("left of the head", [890, 301, 44, 46], 1),
        ("right of the head", [985, 301, 44, 46], 1),
        ("the chest", [935, 349, 51, 56], 16),
    ];
    let frame = face("razor_plasma_field");
    for (what, area, most) in parts {
        let [_, _, width, height] = area;
        let lit = count(frame, area, |[_, g, b]| b > 200 && g > 150);
        let share = lit * 100 / (width * height) as usize;
        hold(what, share <= most, share);
    }
}

/// The light in the fist of Razor is deep in there, so in the game the fist has a faint shine on it.
#[test]
fn the_fist_of_razor_shines_as_faintly_as_in_the_game() {
    let frame = face("razor_plasma_field");
    let whip = frame.effects.iter();
    let whip = whip.map(|effect| (name_of(&effect.root), effect.points[0]));
    let (_, fist) = whip
        .into_iter()
        .find(|(name, _)| *name == "razor_whip")
        .expect("his whip");
    let white = count(frame, around(frame, fist, 0, 16), |colour| {
        colour.into_iter().min() > Some(225)
    });
    // 27 to 30 on film, as large as here. With all of the light there are 85.
    hold("as on film", (15..=45).contains(&white), white);
}

/// A glow is as strong as what it comes from is in sight, and less for a small one. The eyes of
/// Terrorblade have a third of theirs at most, so in the game they hardly shine.
#[test]
fn a_portrait_glows_no_more_than_in_the_game() {
    let filmed = [
        (
            "terrorblade_conjure_image",
            [[26, 48, 75], [45, 41, 59], [41, 49, 83], [59, 73, 85]],
            8,
        ),
        (
            "nevermore_shadowraze1",
            [[81, 20, 11], [57, 9, 4], [57, 14, 16], [22, 8, 8]],
            6,
        ),
    ];
    for (id, filmed, most) in filmed {
        // They are 6 and 3 apart. With all of the glow at all times Terrorblade is 33.
        let apart = distance(&quarters(face(id)), &filmed);
        hold("as on film", apart <= most, (id, apart));
    }
}

/// Of a part of a hero's page, how many pixels are as bright as `is_lit` wants them.
struct Lit {
    what: &'static str,
    area: [usize; 4],
    is_lit: fn([u8; 3]) -> bool,
    filmed: usize,
    /// How many percent of that there may be on average. The film is of one moment.
    percent: RangeInclusive<usize>,
}

/// The page of a hero in the menu, with whom it is about standing there.
fn page_of(hero: HeroId) -> Screen {
    let heroes = ["npc_dota_hero_enigma", "npc_dota_hero_lina"];
    let heroes = HeroSelection::List(heroes.map(str::to_owned).to_vec());
    let mut options = CookOptions::for_map(resolve_dota_dir(), MapChoice::Demo, heroes);
    options.tier = native_harness().asset_tier();
    options.include_all_units = false;
    options.include_audio = false;
    let pack = pack_cache::ensure_dual_pack(&options);
    let mut screen = Screen::with_menu(&pack, [1920, 1080]);
    screen.click(&["TopBarHeroes"], 30);
    screen.click(&["HeroGrid", &hero_card(hero)], 240);
    screen
}

/// The eyes of Enigma once were cut off by his brow there, for his body was drawn over their glow.
#[test]
fn heroes_glow_on_their_pages_as_in_the_game() {
    /// Flames are up to seven times as large in one moment as in another. These are three seconds.
    const MOMENTS: usize = 24;
    const FRAMES_BETWEEN: usize = 8;
    let is_fire = |[r, g, b]: [u8; 3]| r > 235 && g > 130 && b < 110;
    let eyes = [Lit {
        what: "the eyes",
        area: [800, 150, 300, 300],
        is_lit: |[r, g, b]| r.min(g).min(b) > 240,
        filmed: 729,
        percent: 50..=200,
    }];
    let hands = [
        Lit {
            what: "the right hand",
            area: [600, 250, 220, 310],
            is_lit: is_fire,
            filmed: 2469,
            percent: 75..=130,
        },
        Lit {
            what: "the left hand",
            area: [1090, 230, 150, 230],
            is_lit: is_fire,
            filmed: 3999,
            // Known to be less than on film: 45. That moment is one of a tall flame, though. On another
            // picture of build 7029, that of the page about her, this one is as thin as here.
            percent: 40..=130,
        },
    ];
    let _gpu = gpu_permit();
    for (name, hero, parts) in [
        ("enigma", HeroId::ENIGMA, &eyes[..]),
        ("lina", HeroId::LINA, &hands),
    ] {
        let mut screen = page_of(hero);
        screen.save(&format!("page_{name}"));
        let mut lit = vec![Vec::new(); parts.len()];
        for _ in 0..MOMENTS {
            for _ in 0..FRAMES_BETWEEN {
                screen.settle();
            }
            for (part, lit) in parts.iter().zip(&mut lit) {
                let colours = screen.colours(part.area).into_iter();
                lit.push(colours.filter(|&colour| (part.is_lit)(colour)).count());
            }
        }
        for (part, moments) in parts.iter().zip(lit) {
            let lit = moments.iter().sum::<usize>() / MOMENTS;
            println!(
                "{name}, {}: {lit} for {}: {moments:?}",
                part.what, part.filmed
            );
            let is_alike = part.percent.contains(&(lit * 100 / part.filmed));
            hold("as on film", is_alike, (name, part.what, lit));
        }
    }
}
