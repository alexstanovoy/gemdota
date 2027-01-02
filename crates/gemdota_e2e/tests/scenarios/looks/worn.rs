//! What heroes have about them for as long as they are drawn, by the items they wear from the start.
use super::{
    super::{deterministic_capture::native_harness, gpu_permit, pack_cache, screen::Screen},
    Area, Group, PORTRAIT, around, count, hold,
    rows::{distance, quarters},
    subject,
};
use dotaoss_proto::HeroId;
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_testkit::{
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
            let is_drawn = effect.draws.iter().any(|draw| draw.count > 0);
            // It has an arc once a second and for a tenth of one at most, so a picture may miss it.
            let is_seldom_drawn = effect.root.ends_with("razor_ambient_main.vpcf");
            hold("it is drawn", is_drawn || is_seldom_drawn, &effect.root);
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

/// The fire of his blades and his body burns on until his corpse is gone.
#[test]
#[ignore = "red: GD-G07-027: his flames go out the moment he dies"]
fn his_flames_burn_on_while_he_lies_dead() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::Cheat;
    use gemdota_testkit::{Expected, expect};

    let mut stage = Stage::alone(HeroId::EMBER_SPIRIT);
    let alive = stage.screen.drawn("ember_spirit_ambient");
    expect(
        (alive, alive > 0),
        Expected::contract("Ember Spirit burns while alive", (alive, true)),
    );
    stage.cheat(Cheat::Suicide);
    stage.ticks(8);
    let mut corpse_ticks = 0_usize;
    let mut dark_corpse_ticks = 0_usize;
    for _ in 0..240 {
        stage.ticks(1);
        if stage.screen.presenter.client().cast().active_corpse_count() == 0 {
            if corpse_ticks > 0 {
                break;
            }
            continue;
        }
        corpse_ticks += 1;
        if stage.screen.drawn("ember_spirit_ambient") == 0 {
            dark_corpse_ticks += 1;
        }
    }
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_EmberSpirit.Death") > 0,
        Expected::contract("Ember Spirit death is heard", true),
    );
    expect(
        (corpse_ticks > 20, dark_corpse_ticks, corpse_ticks),
        Expected::contract(
            "Ember Spirit ambient flames keep burning on his corpse until the corpse is gone",
            (true, 0, corpse_ticks),
        ),
    );
}

/// A light is around her for each of the two abilities that she always has.
#[test]
#[ignore = "red: GD-G12-024: Luna stands without the lights of her blessing and her glaives"]
fn luna_is_seen_in_her_lights_and_heard_to_attack() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::Target;
    use gemdota_engine::api::Action;
    use gemdota_testkit::{Expected, expect};

    let mut stage = Stage::against(HeroId::LUNA, HeroId::AXE, [300, 0]);
    let foe = Target::Unit(stage.foe().id);
    stage.order(Action::Attack(foe));
    let film = stage.film_ticks(40);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Luna.Attack") > 0,
        Expected::contract("Luna's attack is heard", true),
    );
    let lights = [
        "luna_ambient_lunar_blessing.vpcf",
        "luna_ambient_moon_glaive.vpcf",
    ];
    let unseen: Vec<&str> = lights
        .into_iter()
        .filter(|name| film.drawn_whole(name) == 0)
        .collect();
    expect(
        unseen,
        Expected::contract(
            "Luna draws both her Lunar Blessing and Moon Glaive ambient lights whole",
            Vec::<&str>::new(),
        ),
    );
}

/// Runes, Ethereal Blade ghost paint, and respawn fountain light draw whoever is in the match.
#[test]
#[ignore = "red: GD-G13-009: generic rune, ghost, and respawn glows are missing when other heroes play"]
fn a_hero_that_takes_a_rune_is_heard_and_glows_with_it_whoever_is_in_the_match() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, RuneKind, Target};
    use gemdota_engine::api::Action;
    use gemdota_testkit::{Expected, expect};

    let mut bare = Vec::new();
    {
        let mut stage = Stage::alone(HeroId::MARS);
        stage.cheat(Cheat::AllVision { on: true });
        stage.ticks(2);
        for (kind, event, glow) in [
            (
                RuneKind::AmplifyDamage,
                "Rune.DD",
                "rune_doubledamage_owner",
            ),
            (RuneKind::Haste, "Rune.Haste", "rune_haste_owner"),
            (RuneKind::Arcane, "Rune.Arcane", "rune_arcane_owner"),
            (
                RuneKind::Invisibility,
                "Rune.Invis",
                "status_invisibility_start",
            ),
        ] {
            stage.cheat(Cheat::DemoRune { kind });
            stage.ticks(20);
            stage.forget();
            let rune = stage
                .world_view()
                .runes
                .iter()
                .find(|rune| rune.kind == kind)
                .expect("the demo rune on the ground")
                .id;
            stage.order(Action::Take(rune));
            let film = stage.film_ticks(90);
            stage.expect_heard(&[(event, 1)]);
            if film.drawn_whole(glow) == 0 {
                bare.push(glow);
            }
        }
    }
    let bare_mars = {
        let mut control = Stage::alone(HeroId::MARS);
        control.give("item_ethereal_blade");
        control.ticks(52);
        control.screen.picture()
    };
    let mut stage = Stage::alone(HeroId::MARS);
    stage.give("item_ethereal_blade");
    stage.ticks(10);
    let own_pos = stage.own().pos;
    stage.forget();
    let own = Target::Unit(stage.own().id);
    stage.cast("item_ethereal_blade", own);
    let eblade = stage.film_ticks(42);
    let ghost_changed = stage.changed_above(&bare_mars, own_pos, 60, 75, 40);
    let ghost_painted = stage
        .screen
        .presenter
        .paints()
        .values()
        .any(|paint| paint.contains("status_effect_ghost.vpcf"));
    stage.expect_heard(&[
        ("DOTA_Item.EtherealBlade.Activate", 1),
        ("DOTA_Item.EtherealBlade.Target", 1),
    ]);
    // Status coats draw zero particles by design: require the coat to be live, bound as the
    // hero's status paint, and change >1500 body pixels against the same-tick uncast frame.
    if !eblade.was_live("status_effect_ghost.vpcf") || !ghost_painted || ghost_changed <= 1500 {
        bare.push("status_effect_ghost.vpcf");
    }
    stage.cheat(Cheat::Suicide);
    stage.ticks(10);
    stage.forget();
    stage.order(Action::Cheat(Cheat::Respawn));
    let mut respawn = super::super::bodies::stage::Film::default();
    for _ in 0..30 {
        stage.record_ticks(1, &mut respawn);
        if let Some(hero) = stage
            .units()
            .into_iter()
            .find(|unit| unit.hero == Some(HeroId::MARS))
        {
            stage.focus(hero.pos);
        }
    }
    if respawn.drawn_whole("generic_hero_status/respawn") == 0 {
        bare.push("generic_hero_status/respawn");
    }
    expect(
        bare,
        Expected::contract(
            "all rune glows and respawn light draw whole, and Ethereal Blade ghost coat is live and paints the body",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-004: the server tells of no effect for Mana Shield, so that no bubble is drawn"]
fn medusa_wears_the_bubble_of_her_mana_shield_while_she_shoots_and_is_heard() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::Target;
    use gemdota_engine::api::Action;
    use gemdota_testkit::{Expected, expect};

    let mut stage = Stage::against(HeroId::MEDUSA, HeroId::AXE, [500, 0]);
    let foe = Target::Unit(stage.foe().id);
    stage.order(Action::Attack(foe));
    let film = stage.film_ticks(45);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Medusa.Attack") > 0,
        Expected::contract("Medusa's bow is heard", true),
    );
    expect(
        film.drawn_whole("medusa_mana_shield") > 0,
        Expected::contract("Medusa's Mana Shield bubble draws whole around her", true),
    );
}

/// Whoever is in the state of a Ghost Scepter glows, whichever item put it there.
#[test]
#[ignore = "red: GD-G14-007: both rows of modifier_ghost_state are for Crella's Crozier alone"]
fn ghost_scepter_is_heard_and_paints_its_bearer() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::Target;
    use gemdota_testkit::{Expected, expect};

    let bare = {
        let mut control = Stage::alone(HeroId::SVEN);
        control.give("item_ghost");
        control.ticks(30);
        control.screen.picture()
    };
    let mut stage = Stage::alone(HeroId::SVEN);
    stage.give("item_ghost");
    stage.ticks(10);
    let own_pos = stage.own().pos;
    stage.forget();
    stage.cast("item_ghost", Target::None);
    let film = stage.film_ticks(20);
    let changed = stage.changed_above(&bare, own_pos, 60, 75, 40);
    let painted = stage
        .screen
        .presenter
        .paints()
        .values()
        .any(|paint| paint.contains("status_effect_ghost.vpcf"));
    stage.expect_heard(&[("DOTA_Item.GhostScepter.Activate", 1)]);
    expect(
        (
            film.was_live("status_effect_ghost.vpcf"),
            painted,
            changed > 1500,
            film.drawn_whole("items_fx/ghost.vpcf") > 0,
            film.copies("items_fx/ghost.vpcf"),
            changed,
        ),
        Expected::contract(
            "Ghost Scepter runs its live status coat painting the hero and draws one whole ghost mist",
            (true, true, true, true, 1, changed),
        ),
    );
}

/// Both Helms light the ground below the creep that they take.
#[test]
#[ignore = "red: GD-G16-024: a creep that a Helm of the Overlord takes does not show it"]
fn a_helm_of_the_overlord_marks_the_creep_it_takes() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::{Target, Team};
    use gemdota_testkit::{Expected, expect};

    let mut stage = Stage::alone(HeroId::SVEN);
    stage.give("item_helm_of_the_overlord");
    let creep = stage.summon_unit("npc_dota_neutral_centaur_khan", Team::Neutral, [400, 0]);
    stage.ticks(20);
    stage.forget();
    stage.cast("item_helm_of_the_overlord", Target::Unit(creep));
    let film = stage.film_ticks(30);
    stage.expect_heard(&[("DOTA_Item.HotD.Activate", 1)]);
    expect(
        stage.wears(creep, "modifier_dominated"),
        Expected::contract("the creep is dominated", true),
    );
    expect(
        film.saw("helm_of_the_dominator_buff.vpcf"),
        Expected::contract("the dominated creep wears helm_of_the_dominator_buff", true),
    );
}

/// Whom Parasma has poisoned drips with green poison as long as it lasts.
#[test]
#[ignore = "red: GD-G16-026: the poison of Parasma is not seen on its victim"]
fn parasma_shows_its_poison_on_the_victim() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::Target;
    use gemdota_engine::api::Action;
    use gemdota_testkit::{Expected, expect};

    let phoenix = dotaoss_core::hero_by_key("npc_dota_hero_phoenix").expect("Phoenix");
    let mut stage = Stage::against(phoenix, HeroId::AXE, [500, 0]);
    stage.give("item_devastator");
    stage.ticks(30);
    stage.forget();
    let foe = stage.foe().id;
    stage.order(Action::Attack(Target::Unit(foe)));
    let mut poisoned = false;
    let mut parasma_shot = false;
    let mut witch_debuff = false;
    for _ in 0..90 {
        let film = stage.film_ticks(1);
        parasma_shot |= film.saw("parasma_base.vpcf");
        witch_debuff |= film.saw("witch_blade_debuff.vpcf");
        if stage.wears(foe, "modifier_item_witch_blade_slow") {
            poisoned = true;
            break;
        }
    }
    stage.order(Action::Hold);
    let tail = stage.film_ticks(15);
    witch_debuff |= tail.saw("witch_blade_debuff.vpcf");
    stage.expect_aloud(0.05);
    expect(
        (
            poisoned,
            parasma_shot,
            stage.heard("Hero_Phoenix.Attack") > 0,
        ),
        Expected::contract(
            "Parasma projectile hits and applies modifier_item_witch_blade_slow",
            (true, true, true),
        ),
    );
    expect(
        witch_debuff,
        Expected::contract(
            "Parasma poison draws witch_blade_debuff on the victim",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-032: nothing swirls over the head of whom Telekinesis holds"]
fn rubick_telekinesis_shows_that_its_target_is_stunned() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::Target;
    use gemdota_testkit::{Expected, expect};

    let mut stage = Stage::against(HeroId::RUBICK, HeroId::AXE, [450, 0]);
    let foe = stage.foe().id;
    stage.cast("rubick_telekinesis", Target::Unit(foe));
    let mut held = false;
    for _ in 0..40 {
        stage.ticks(1);
        if stage.wears(foe, "modifier_rubick_telekinesis") {
            held = true;
            break;
        }
    }
    expect(held, Expected::contract("Telekinesis holds Axe", true));
    let film = stage.film_ticks(20);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Rubick.Telekinesis.Target") > 0,
        Expected::contract("Telekinesis target sound is heard", true),
    );
    expect(
        (
            stage.wears(foe, "modifier_rubick_telekinesis_stun"),
            film.saw("generic_stunned"),
        ),
        Expected::contract(
            "Telekinesis target carries its stun modifier and generic_stunned swirl",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-015: the golden box of Escape Act is black"]
fn ringmaster_box_is_of_gold() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::Target;
    use gemdota_testkit::{Expected, expect};

    let ringmaster = dotaoss_core::hero_by_key("npc_dota_hero_ringmaster").expect("Ringmaster");
    let mut stage = Stage::against(ringmaster, HeroId::AXE, [450, 0]);
    let own = stage.own().id;
    let is_gold = |[r, g, b]: [u8; 3]| r > 190 && g > 140 && i32::from(b) < i32::from(r) - 60;
    let before_gold = stage.colored_above(stage.own().pos, 60, 100, is_gold);
    stage.cast("ringmaster_the_box", Target::Unit(own));
    let mut boxed = false;
    for _ in 0..60 {
        stage.ticks(1);
        if stage.wears(own, "modifier_ringmaster_the_box_buff") {
            boxed = true;
            break;
        }
    }
    expect(boxed, Expected::contract("Ringmaster enters the box", true));
    stage.ticks(45);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_RingMaster.Box.Target") > 0,
        Expected::contract("Escape Act sound is heard", true),
    );
    let pos = stage.own().pos;
    let gold = stage.colored_above(pos, 60, 100, is_gold);
    // Require a clear gold increase above idle Ringmaster at this 200x200 capture box.
    expect(
        (gold > before_gold + 500, gold, before_gold),
        Expected::contract(
            "the closed Escape Act box adds >500 bright gold pixels over idle Ringmaster",
            (true, gold, before_gold),
        ),
    );
}

#[test]
#[ignore = "red: GD-G19-028: whom Shackles hold does not glow"]
fn whoever_is_shackled_glows() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::Target;
    use gemdota_testkit::{Expected, expect};

    let mut stage = Stage::against(HeroId::SHADOW_SHAMAN, HeroId::PUDGE, [400, 0]);
    let foe = stage.foe().id;
    let is_glaring = |[r, g, b]: [u8; 3]| r > 230 && g > 190 && b > 150;
    let before_glaring = stage.colored_above(stage.unit(foe).pos, 60, 60, is_glaring);
    stage.cast("shadow_shaman_shackles", Target::Unit(foe));
    let film = stage.film_ticks(60);
    stage.expect_heard(&[("Hero_ShadowShaman.Shackles.Cast", 1)]);
    expect(
        film.saw("shadowshaman_shackle"),
        Expected::contract("Shackles ropes draw", true),
    );
    let foe_pos = stage.unit(foe).pos;
    let glaring = stage.colored_above(foe_pos, 60, 60, is_glaring);
    // Unshackled Pudge in this 120x120 box already reads ~1600..2250 glaring pixels; Shackles
    // adds +2000 white-hot pixels in the reference build, so require +1500 above live idle.
    expect(
        (glaring > before_glaring + 1500, glaring, before_glaring),
        Expected::contract(
            "the shackled victim adds >1500 white-hot glare pixels above unshackled idle",
            (true, glaring, before_glaring),
        ),
    );
}

/// Tiny carries the tree that he has grabbed, and strikes with it.
#[test]
#[ignore = "red: GD-G22-017: the tree that Tiny grabs is nowhere to be seen"]
fn each_tree_that_tiny_grabs_is_in_his_hand() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, Target, Vec2};
    use gemdota_engine::api::Action;
    use gemdota_testkit::{Expected, expect};

    let mut stage = Stage::against(HeroId::TINY, HeroId::AXE, [200, 0]);
    let grove = stage.own().pos + Vec2::from_ints(0, -150);
    stage.cheat(Cheat::PlantTree { at: grove });
    stage.ticks(5);
    let count_bodies = |stage: &Stage| -> usize {
        stage
            .screen
            .presenter
            .client()
            .live_animated_actors()
            .map(|actor| 1 + actor.staged_wearables.len())
            .sum()
    };
    let before = count_bodies(&stage);
    stage.forget();
    stage.cast("tiny_tree_grab", Target::Pos(grove));
    let grab = stage.film_ticks(34);
    stage.cheat(Cheat::Dispel {
        target: Target::None,
        strong: true,
        buffs: false,
    });
    let foe = Target::Unit(stage.foe().id);
    stage.order(Action::Attack(foe));
    let swing = stage.film_ticks(30);
    stage.expect_heard(&[("Hero_Tiny.Tree.Grab", 1)]);
    expect(
        stage.heard("Hero_Tiny_Tree.Attack") > 0,
        Expected::contract("Tiny strikes with the grabbed tree", true),
    );
    let after = count_bodies(&stage);
    let drawn = grab.saw("tiny_tree_ad") || swing.saw("tiny_tree_ad");
    expect(
        (after > before || drawn, before, after, drawn),
        Expected::contract(
            "the grabbed tree is rendered in Tiny's hand",
            (true, before, after, drawn),
        ),
    );
}

#[test]
#[ignore = "red: GD-G23-023: what glows on a hero goes out as soon as it dies"]
fn the_glow_of_vengeful_spirit_falls_with_her() {
    use super::super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, Target};
    use gemdota_testkit::{Expected, expect};

    let mut stage = Stage::against(HeroId::VENGEFUL_SPIRIT, HeroId::AXE, [700, 0]);
    let glow = "hero_vengeful/vengeful_ambient";
    let alive = stage.film_ticks(10);
    expect(
        alive.saw(glow),
        Expected::contract("Vengeful Spirit glows while alive", true),
    );
    let own = Target::Unit(stage.own().id);
    stage.cheat(Cheat::Destroy { target: own });
    stage.ticks(20);
    stage.expect_aloud(0.05);
    expect(
        stage.heard_prefix("vengefulspirit_vng_death") > 0,
        Expected::contract("Vengeful Spirit death words are heard", true),
    );
    let fallen = stage.film_ticks(15);
    expect(
        fallen.saw(glow),
        Expected::contract(
            "Vengeful Spirit's ambient glow remains on her body as she falls",
            true,
        ),
    );
}
