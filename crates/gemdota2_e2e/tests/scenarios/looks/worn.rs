//! What heroes have about them for as long as they are drawn, by the items they wear from the start.
use super::{
    Area, Group, PORTRAIT, around, count, hold,
    rows::{distance, quarters},
    subject,
};
use gemdota2_testkit::capture::{
    FrameCapture,
    looks::{LookMoment, LookStage, worn::WORN_STAGES},
};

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
    glow("razor_whip", 0, 16, 190),
    glow("razor_whip", 3, 16, 90),
    glow("terrorblade_ambient_sword_l", 0, 40, 350),
    glow("terrorblade_ambient_eyes", 0, 16, 12),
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

/// The portrait of a stage.
fn face(id: &str) -> &'static FrameCapture {
    let mut stages = WORN_STAGES.iter();
    seen(stages.find(|stage| stage.spell.id == id).expect("a stage"))
}

#[test]
fn eyes_glow_on_the_portrait_as_well() {
    // Those of Spectre are painted on, and Razor turns away. Abaddon has two sparks under his hood.
    let faces = [
        ("abaddon_borrowed_time", [570, 960, 30, 14], false, 12),
        ("arc_warden_tempest_double", [580, 980, 30, 10], false, 40),
        ("nevermore_shadowraze1", PORTRAIT, true, 60),
        ("terrorblade_conjure_image", [588, 1000, 30, 24], false, 200),
    ];
    for (id, area, is_red, least) in faces {
        let lit = glowing(face(id), area, is_red);
        hold("the face glows", lit > least, (id, lit));
    }
}

/// A glow is as strong as what it comes from is in sight. The eyes of Terrorblade lie deep under his
/// brow, so in the game they hardly shine.
#[test]
fn a_portrait_glows_no_more_than_in_the_game() {
    let filmed = [
        (
            "terrorblade_conjure_image",
            [[26, 48, 75], [45, 41, 59], [41, 49, 83], [59, 73, 85]],
            25,
        ),
        (
            "nevermore_shadowraze1",
            [[81, 20, 11], [57, 9, 4], [57, 14, 16], [22, 8, 8]],
            6,
        ),
    ];
    for (id, filmed, most) in filmed {
        // They are 22 and 3 apart. With all of the glow at all times Terrorblade is 33.
        let apart = distance(&quarters(face(id)), &filmed);
        hold("as on film", apart <= most, (id, apart));
    }
}
