//! Spells as a player sees them cast: missiles, waves, zones, what is worn and what is channelled,
//! and the river, the buildings and the grass of the map, drawn from the assets of build 7029 on
//! native Vulkan and in headless Chromium WebGPU.
use super::{
    attack_projectiles::attack_pack_dir,
    change::{Picture, of_pixels},
    deterministic_capture::{capture_out_dir, native_harness},
    viewer::Viewer,
};
mod change;
mod over;
mod straight;
use gemdota2_testkit::{
    Expected,
    capture::{
        CaptureBackend, FrameCapture, FrameSpec, NativeHarness, ParityPolicy, WebHarness,
        compare_captures, save_comparison_artifacts, save_json, save_png,
        spells::{LATE_STAGES, PLACES, SPELL_STAGES, STAGE, SpellStage, place_spec},
    },
    expect,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use straight::Band;

/// A spell, a system that grows for it as build 7029 has it by its own list of what lives at the
/// moment of a picture, and all of the systems on that list that grow from it and draw something.
/// What only casts a light or bends the view is not here.
const OF_THE_GAME: [(&str, &str, &[&str]); 24] = [
    (
        "broodmother_spin_web",
        "units/heroes/hero_broodmother/broodmother_web",
        &[
            "broodmother_web_b",
            "broodmother_web_c",
            "broodmother_web_d",
            "broodmother_web_dark",
            "broodmother_web_e",
            "broodmother_web_f",
            "broodmother_web_strand_alt",
        ],
    ),
    (
        "crystal_maiden_freezing_field",
        "units/heroes/hero_crystalmaiden/maiden_freezing_field_explosion",
        &[
            "maiden_freezing_field_explosion_a",
            "maiden_freezing_field_explosion_b",
            "maiden_freezing_field_explosion_c",
            "maiden_freezing_field_explosion_d",
            "maiden_freezing_field_explosion_dust",
            "maiden_freezing_field_explosion_e",
            "maiden_freezing_field_explosion_g",
            "maiden_freezing_field_explosion_h",
            "maiden_freezing_field_explosion_ice",
            "maiden_freezing_field_explosion_ice_debris",
            "maiden_freezing_field_explosion_shadow",
            "maiden_freezing_field_explosion_swirl",
        ],
    ),
    (
        "crystal_maiden_freezing_field",
        "units/heroes/hero_crystalmaiden/maiden_freezing_field_snow",
        &[
            "maiden_freezing_field_caster",
            "maiden_freezing_field_snow",
            "maiden_freezing_field_snow_b",
            "maiden_freezing_field_snow_c",
            "maiden_freezing_field_snow_d",
            "maiden_freezing_field_snow_e",
        ],
    ),
    (
        "faceless_void_chronosphere",
        "units/heroes/hero_faceless_void/faceless_void_chrono_speed",
        &["faceless_void_chrono_speed"],
    ),
    (
        "faceless_void_chronosphere",
        "units/heroes/hero_faceless_void/faceless_void_chronosphere",
        &[
            "chronosphere_new_surface_a",
            "chronosphere_new_surface_b",
            "chronosphere_new_surface_c",
            "chronosphere_new_surface_lightning",
            "faceless_void_chronosphere",
            "faceless_void_chronosphere_dust",
            "faceless_void_chronosphere_flash",
            "faceless_void_chronosphere_fleks",
            "faceless_void_chronosphere_glow",
            "faceless_void_chronosphere_glow_2",
            "faceless_void_chronosphere_glow_3",
            "faceless_void_chronosphere_rim_ripple",
            "faceless_void_chronosphere_rim_ripple_b",
            "faceless_void_chronosphere_rings",
            "faceless_void_chronosphere_rings_b",
            "faceless_void_chronosphere_sphere",
            "faceless_void_chronosphere_sphere_ripple",
        ],
    ),
    (
        "juggernaut_blade_fury",
        "units/heroes/hero_juggernaut/juggernaut_blade_fury",
        &[
            "juggernaut_blade_fury_a",
            "juggernaut_blade_fury_a_glow",
            "juggernaut_blade_fury_c",
            "juggernaut_blade_fury_glow",
        ],
    ),
    (
        "juggernaut_blade_fury",
        "units/heroes/hero_juggernaut/juggernaut_blade_fury_tgt",
        &[
            "juggernaut_blade_fury_tgt_flash",
            "juggernaut_blade_fury_tgt_rope",
        ],
    ),
    (
        "lina_dragon_slave",
        "units/heroes/hero_lina/lina_spell_dragon_slave",
        &[
            "lina_spell_dragon_slave",
            "lina_spell_dragon_slave_breath",
            "lina_spell_dragon_slave_breath_glow",
            "lina_spell_dragon_slave_creation",
            "lina_spell_dragon_slave_destruction_sparkles",
            "lina_spell_dragon_slave_fire",
            "lina_spell_dragon_slave_fire_char",
            "lina_spell_dragon_slave_fire_glow",
            "lina_spell_dragon_slave_wing_a",
            "lina_spell_dragon_slave_wing_b",
        ],
    ),
    (
        "lina_light_strike_array",
        "units/heroes/hero_lina/lina_spell_light_strike_array",
        &[
            "lina_spell_light_strike_array_ashes_b",
            "lina_spell_light_strike_array_glow",
            "lina_spell_light_strike_array_glow_burnmark_glow",
            "lina_spell_light_strike_array_glow_c",
            "lina_spell_light_strike_array_glow_d",
            "lina_spell_light_strike_array_glow_h",
            "lina_spell_light_strike_array_glow_i",
            "lina_spell_light_strike_array_impact_sparks",
            "lina_spell_light_strike_array_impact_sparks_b",
            "lina_spell_light_strike_array_ray",
            "lina_spell_light_strike_array_ray_b",
            "lina_spell_light_strike_array_ring",
            "lina_spell_light_strike_array_ring_collapse",
            "lina_spell_light_strike_array_ring_collapse_f",
            "lina_spell_light_strike_array_sphere",
        ],
    ),
    (
        "lina_light_strike_array",
        "units/heroes/hero_lina/lina_spell_light_strike_array_ray_team",
        &[
            "lina_spell_light_strike_array_glow_team",
            "lina_spell_light_strike_array_ray_team",
        ],
    ),
    (
        "mirana_arrow",
        "units/heroes/hero_mirana/mirana_spell_arrow",
        &[
            "mirana_spell_arrow",
            "mirana_spell_arrow_ribbon",
            "mirana_spell_arrow_ribbon_b",
        ],
    ),
    (
        "mirana_arrow",
        "units/heroes/hero_mirana/mirana_spell_arrow_fx",
        &[
            "mirana_spell_arrow_cloud",
            "mirana_spell_arrow_dustr",
            "mirana_spell_arrow_trail",
        ],
    ),
    (
        "nevermore_shadowraze",
        "units/heroes/hero_nevermore/nevermore_shadowraze",
        &[
            "nevermore_shadowraze",
            "nevermore_shadowraze_b",
            "nevermore_shadowraze_collumn_b",
            "nevermore_shadowraze_column",
            "nevermore_shadowraze_column_core",
            "nevermore_shadowraze_ember",
            "nevermore_shadowraze_end_smoke",
            "nevermore_shadowraze_end_swirl",
            "nevermore_shadowraze_flek",
            "nevermore_shadowraze_g",
            "nevermore_shadowraze_glow",
            "nevermore_shadowraze_ground",
            "nevermore_shadowraze_ground_cracks",
            "nevermore_shadowraze_ground_rope",
            "nevermore_shadowraze_rope",
            "nevermore_shadowraze_rope_b",
            "nevermore_shadowraze_smoke",
        ],
    ),
    (
        "pudge_meat_hook",
        "units/heroes/hero_pudge/pudge_meathook",
        &[
            "pudge_meathook_blur",
            "pudge_meathook_blur_b",
            "pudge_meathook_chain",
            "pudge_meathook_hook",
        ],
    ),
    (
        "pudge_meat_hook",
        "units/heroes/hero_pudge/pudge_meathook_impact",
        &["pudge_meathook_impact", "pudge_meathook_impact_droplets"],
    ),
    (
        "pudge_rot",
        "units/heroes/hero_pudge/pudge_rot",
        &[
            "pudge_rot_body",
            "pudge_rot_body_decay",
            "pudge_rot_body_decay_2",
            "pudge_rot_body_start",
            "pudge_rot_radius",
            "pudge_rot_radius_b",
            "pudge_rot_radius_c",
            "pudge_rot_radius_d",
        ],
    ),
    (
        "pudge_rot",
        "units/heroes/hero_pudge/pudge_rot_recipient",
        &[
            "pudge_rot_recipient",
            "pudge_rot_recipient_b",
            "pudge_rot_recipient_c",
        ],
    ),
    (
        "riki_smoke_screen",
        "generic_gameplay/generic_silenced",
        &["generic_silenced"],
    ),
    (
        "riki_smoke_screen",
        "units/heroes/hero_riki/riki_smokebomb",
        &[
            "riki_smokebomb_b",
            "riki_smokebomb_c",
            "riki_smokebomb_e",
            "riki_smokebomb_f",
            "riki_smokebomb_g",
            "riki_smokebomb_rise",
            "riki_smokebomb_shape",
            "riki_smokebomb_smoke",
        ],
    ),
    (
        "sven_black_king_bar",
        "items_fx/black_king_bar_avatar",
        &["black_king_bar_avatar"],
    ),
    (
        "sven_black_king_bar",
        "status_fx/status_effect_avatar",
        &["status_effect_avatar"],
    ),
    (
        "windrunner_powershot",
        "units/heroes/hero_windrunner/windrunner_spell_powershot",
        &[
            "windrunner_spell_powershot",
            "windrunner_spell_powershot_trail",
            "windrunner_spell_powershot_trail_b",
            "windrunner_spell_powershot_trail_c",
            "windrunner_spell_powershot_trail_d",
            "windrunner_spell_powershot_trail_e",
            "windrunner_spell_powershot_trail_f",
            "windrunner_spell_powershot_trail_g",
            "windrunner_spell_powershot_trail_h",
            "windrunner_spell_powershot_trail_i",
        ],
    ),
    (
        "windrunner_powershot",
        "units/heroes/hero_windrunner/windrunner_tailwind_maintain",
        &[
            "windrunner_tailwind_maintain",
            "windrunner_tailwind_maintain_sparkles",
            "windrunner_tailwind_maintain_sparkles_smaller",
            "windrunner_tailwind_maintain_sparkles_smaller_legs",
            "windrunner_tailwind_maintain_tail",
        ],
    ),
    (
        "windrunner_powershot",
        "units/heroes/hero_windrunner/windrunner_tailwind_oneshot",
        &["windrunner_tailwind_oneshot"],
    ),
];

/// Those of them that no frame of ours shows, and why.
const NOT_SHOWN: [(&str, &str); 8] = [
    (
        "faceless_void_chrono_speed",
        "it draws the body that wears it again",
    ),
    (
        "lina_spell_light_strike_array_glow",
        "it is born of particles that nothing emits",
    ),
    (
        "status_effect_avatar",
        "it is a coat for the body that wears it",
    ),
    (
        "windrunner_spell_powershot_trail_g",
        "it is born of particles that nothing emits",
    ),
    // Only the editor of the game throws these at who stands still.
    ("windrunner_tailwind_maintain_sparkles", "she stands still"),
    (
        "windrunner_tailwind_maintain_sparkles_smaller",
        "she stands still",
    ),
    (
        "windrunner_tailwind_maintain_sparkles_smaller_legs",
        "she stands still",
    ),
    ("windrunner_tailwind_maintain_tail", "she stands still"),
];

/// Each stage at each moment the game was filmed at, in milliseconds after the order.
fn moments() -> impl Iterator<Item = (&'static SpellStage, u32)> {
    let stages = SPELL_STAGES.iter();
    stages.flat_map(|stage| stage.filmed.iter().map(move |after| (stage, *after)))
}

/// Those the browser draws too: a moment early on and the one in the middle.
fn compared() -> impl Iterator<Item = (&'static SpellStage, u32)> {
    moments().filter(|(stage, after)| [stage.filmed[1], stage.listed()].contains(after))
}

/// What the harness draws: the moments that are compared, then every place.
fn specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let pack = attack_pack_dir(native);
    let spells = compared().map(|(stage, after)| stage.spec_of_picture(after, pack));
    let places = PLACES.iter().map(|(id, _)| place_spec(id, pack));
    spells.chain(places).collect()
}

/// The names of some moments and of every place, as the game's pictures have them.
fn pictures(
    moments: impl Iterator<Item = (&'static SpellStage, u32)>,
) -> impl Iterator<Item = PathBuf> {
    let spells = moments.map(|(stage, after)| stage.picture(after));
    let places = PLACES
        .iter()
        .map(|(id, _)| PathBuf::from(id).join("01.png"));
    spells.chain(places)
}

/// All of them on native Vulkan, drawn once for every test that looks at them.
fn frames() -> &'static [FrameCapture] {
    static FRAMES: OnceLock<Vec<FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = specs(native);
        let _gpu = super::gpu_permit();
        native.capture_batch(&specs).expect("capture the spells")
    })
}

fn path_of(root: &str) -> String {
    format!("particles/{root}.vpcf")
}

/// The systems of the game's list that grow for a spell.
fn roots_of(stage: &SpellStage) -> Vec<String> {
    let rows = OF_THE_GAME.iter().filter(|(id, ..)| *id == stage.id);
    rows.map(|(_, root, _)| path_of(root)).collect()
}

/// A stage that was watched once, from before the order to the last moment the game was filmed at.
struct Film {
    before: Picture,
    before_band: Band,
    /// One for each moment.
    pictures: Vec<Picture>,
    bands: Vec<Band>,
    /// The systems that drew something on any frame in between.
    systems: BTreeSet<String>,
}

fn films() -> &'static [Film] {
    static FILMS: OnceLock<Vec<Film>> = OnceLock::new();
    FILMS.get_or_init(|| {
        let native = native_harness();
        let _gpu = super::gpu_permit();
        SPELL_STAGES
            .iter()
            .map(|stage| film(native, stage))
            .collect()
    })
}

/// Saves each picture of it too, for whoever wants to look at them beside those of the game.
fn film(native: &NativeHarness, stage: &SpellStage) -> Film {
    let pack = attack_pack_dir(native);
    let before = stage.spec_before(pack);
    let mut viewer = Viewer::with_screen(native, &before, STAGE, before.viewport);
    viewer.seek(before.play_from_tick.expect("ticks before the order"));
    let mut systems = BTreeSet::new();
    let mut take = |spec: &FrameSpec, picture: PathBuf| {
        viewer.film_to(spec, |presenter| {
            let effects = presenter.effect_snapshots().into_iter();
            let draws = effects.flat_map(|effect| effect.draws);
            systems.extend(draws.filter(|draw| draw.count > 0).map(|draw| draw.system));
        });
        let pixels = viewer.pixels(native);
        if let Some(path) = saved_at(&picture) {
            let [width, height] = spec.viewport;
            save_png(&path, width, height, &pixels).expect("write a picture");
        }
        let picture = of_pixels(spec.viewport, &pixels);
        (picture, Band::of(spec.viewport, &pixels))
    };
    let (before, before_band) = take(&before, PathBuf::from(stage.id).join("00_before.png"));
    let pictures = stage.filmed.iter();
    let pictures =
        pictures.map(|after| take(&stage.spec_of_picture(*after, pack), stage.picture(*after)));
    let (pictures, bands) = pictures.unzip();
    Film {
        before,
        before_band,
        pictures,
        bands,
        systems,
    }
}

/// Where a picture is to be saved, if it is.
fn saved_at(picture: &Path) -> Option<PathBuf> {
    let path = capture_out_dir()?.join("spells").join(picture);
    fs::create_dir_all(path.parent().expect("a directory")).expect("make a directory");
    Some(path)
}

#[test]
fn every_spell_can_be_looked_at() {
    if capture_out_dir().is_none() {
        return;
    }
    expect(
        films().len(),
        Expected::contract("each stage is filmed", SPELL_STAGES.len()),
    );
    for (picture, frame) in pictures(compared()).zip(frames()) {
        let path = saved_at(&picture).expect("a place to save it at");
        let [width, height] = [frame.meta.viewport[0], frame.meta.viewport[1]];
        save_png(&path, width, height, &frame.rgba8).expect("write a frame");
        save_json(&path.with_extension("json"), frame).expect("write what is known of a frame");
    }
}

/// Where the pictures of build 7029 are, if they are at hand.
fn game_pictures() -> Option<PathBuf> {
    env::var_os("GEMDOTA_SPELL_PICTURES").map(PathBuf::from)
}

/// They are looked at beside ours and never compared by machine: no two casts in the game throw the
/// same sparks.
#[test]
fn every_moment_of_a_spell_has_a_picture_of_the_game() {
    let pictures: BTreeSet<_> = pictures(moments()).collect();
    let missing: Vec<_> = game_pictures()
        .into_iter()
        .flat_map(|at| pictures.iter().map(move |picture| at.join(picture)))
        .filter(|picture| !picture.is_file())
        .collect();
    expect(
        (pictures.len(), missing),
        Expected::contract(
            "each moment and each place filmed in build 7029 under the name of its stage",
            (moments().count() + PLACES.len(), Vec::new()),
        ),
    );
}

#[test]
fn a_spell_is_shown_with_every_system_the_game_has_for_it() {
    let films = SPELL_STAGES.iter().zip(films());
    let shown = films.map(|(stage, film)| {
        let systems = film.systems.iter();
        let names = systems.filter_map(|system| system.rsplit('/').next()?.strip_suffix(".vpcf"));
        (stage.id, names.collect())
    });
    let shown: BTreeMap<&str, BTreeSet<&str>> = shown.collect();
    let wanted = OF_THE_GAME.iter().flat_map(|(stage, _, systems)| {
        let shown = &shown[stage];
        systems.iter().filter(|system| !shown.contains(*system))
    });
    let absent: BTreeSet<_> = wanted.copied().collect();
    expect(
        absent,
        Expected::contract(
            "every system that build 7029 runs for a spell draws in one of its frames, but for \
             those known not to",
            NOT_SHOWN
                .iter()
                .map(|(system, _)| *system)
                .collect::<BTreeSet<_>>(),
        ),
    );
}

/// Hooves come down, rain sets in and water bursts out some time after the cast.
#[test]
fn a_spell_goes_off_as_long_after_the_order_as_in_the_game() {
    // The system and when it begins: the time to cast and that to wait, by the values of build 7029.
    let goes_off = |stage: &SpellStage| match stage.id {
        "centaur_hoof_stomp" => ("hero_centaur/centaur_warstomp", 500),
        "disruptor_kinetic_field" => ("hero_disruptor/disruptor_kineticfield", 1050),
        "kunkka_torrent" => ("hero_kunkka/kunkka_spell_torrent_splash", 2000),
        "sniper_shrapnel" => ("hero_sniper/sniper_shrapnel", 1500),
        other => panic!("nothing is known of {other}"),
    };
    let native = native_harness();
    let pack = attack_pack_dir(native);
    let around = LATE_STAGES.iter().flat_map(|stage| {
        let (_, after) = goes_off(stage);
        [after - 100, after + 200].map(|after| stage.spec_after(after, pack))
    });
    let around: Vec<_> = around.collect();
    let frames = {
        let _gpu = super::gpu_permit();
        native.capture_batch(&around).expect("capture late spells")
    };
    let shown = LATE_STAGES
        .iter()
        .zip(frames.as_chunks::<2>().0)
        .map(|(stage, frames)| {
            let root = path_of(&format!("units/heroes/{}", goes_off(stage).0));
            let draws = |frame: &FrameCapture| {
                let mut effects = frame.effects.iter().filter(|effect| effect.root == root);
                effects.any(|effect| effect.draws.iter().any(|draw| draw.count > 0))
            };
            (stage.id, frames.each_ref().map(draws))
        });
    expect(
        shown.collect::<Vec<_>>(),
        Expected::contract(
            "nothing of it a tenth of a second too early, and all of it right after",
            LATE_STAGES
                .iter()
                .map(|stage| (stage.id, [false, true]))
                .collect(),
        ),
    );
}

/// The towers, barracks and pillars of a base burn, and a river foams, by what the map has for each.
#[test]
fn what_stands_on_a_map_and_what_flows_on_it_has_the_effect_the_map_gives_it() {
    let places = PLACES.iter().zip(&frames()[compared().count()..]);
    let shown: BTreeMap<_, BTreeSet<_>> = places
        .map(|((place, _), frame)| {
            let drawing = frame
                .effects
                .iter()
                .filter(|effect| effect.draws.iter().any(|draw| draw.count > 0));
            (*place, drawing.map(|effect| effect.root.as_str()).collect())
        })
        .collect();
    let wanted = [
        ("grass_dire", "dire_fx/tower_bad_lamp"),
        ("grass_dire", "dire_fx/barracks_bad_melee_ambient"),
        ("grass_dire", "dire_fx/barracks_bad_ranged_ambient"),
        ("grass_dire", "dire_fx/bad_column001_ambient"),
        ("grass_dire", "dire_fx/dire_lava_gloops_7sec"),
        ("grass_radiant", "radiant_fx/tower_good3_lamp"),
        ("grass_radiant", "radiant_fx/good_barracks_melee001_amb"),
        ("grass_radiant", "radiant_fx/good_barracks_ranged001_amb"),
        ("grass_radiant", "radiant_fx/good_statue008_amb"),
        (
            "river_ambient",
            "world_environmental_fx/map_riverflow_surface",
        ),
        (
            "river_ambient",
            "world_environmental_fx/rune_ambient_01_bounty",
        ),
        (
            "river_ambient_top",
            "world_environmental_fx/map_riverflow_surface",
        ),
        (
            "river_ambient_top",
            "world_environmental_fx/map_riverflow_waterfall_top_splash",
        ),
    ];
    let absent: Vec<_> = wanted
        .into_iter()
        .filter(|(place, root)| !shown[place].contains(path_of(root).as_str()))
        .collect();
    expect(
        absent,
        Expected::contract(
            "each of them runs where the camera looks at what has it",
            Vec::new(),
        ),
    );
}

/// What runs for a spell: each effect by its root, when it began and where its first point is.
type Running = Vec<(String, i64, [i32; 2])>;

fn running(viewer: &Viewer, roots: &[String]) -> Running {
    let effects = viewer.presenter.client().live_effects();
    let named = effects.map(|effect| (effect.tree.definition.path.to_string(), effect));
    let own = named.filter(|(root, _)| roots.contains(root));
    let mut running: Running = own
        .map(|(root, effect)| {
            let [x, y, _] = effect.missile_points()[0];
            (root, effect.start.at.micros(), [x as i32, y as i32])
        })
        .collect();
    running.sort();
    running
}

/// A missile on a chain, a unit that lies on the ground, a burst, a zone, what is worn and what is
/// channelled: each is gone when a replay is taken back to before it, and as it was the first time
/// when it is played again.
#[test]
fn a_match_taken_back_shows_every_spell_as_it_was_the_first_time() {
    let native = native_harness();
    let pack = attack_pack_dir(native);
    let _gpu = super::gpu_permit();
    let mut seen = Vec::new();
    for stage in &SPELL_STAGES {
        let recording = stage.recording();
        let before = recording.ordered - 2;
        let spec = stage.spec_of_picture(stage.listed(), pack);
        let roots = roots_of(stage);
        let mut viewer = Viewer::of(native, &spec, STAGE);
        viewer.seek(before);
        let mut watch = || {
            viewer.play_to(spec.tick, false);
            let during = running(&viewer, &roots);
            viewer.seek(before);
            viewer.play_to(before + 1, false);
            (during, running(&viewer, &roots))
        };
        let [first, again] = [watch(), watch()];
        let refused = viewer.presenter.live_particle_spawn_failures();
        seen.push((
            stage.id,
            !first.0.is_empty(),
            first.1.len() + again.1.len(),
            first.0 == again.0,
            refused,
        ));
    }
    let wanted = SPELL_STAGES
        .iter()
        .map(|stage| (stage.id, true, 0, true, 0));
    expect(
        seen,
        Expected::contract(
            "something of each spell runs in the middle of it, nothing once the match is taken \
             back to before the order, and the same when it is played again",
            wanted.collect::<Vec<_>>(),
        ),
    );
}

#[test]
fn nothing_is_left_of_a_spell_that_is_over() {
    let native = native_harness();
    let pack = attack_pack_dir(native);
    let _gpu = super::gpu_permit();
    // Lina burns marks into the ground that stay for six to eight seconds.
    let over = [
        ("pudge_meat_hook", None),
        ("nevermore_shadowraze", None),
        ("lina_dragon_slave", Some("lina_spell_dragon_slave")),
        (
            "lina_light_strike_array",
            Some("lina_spell_light_strike_array"),
        ),
    ];
    let left = over.map(|(id, _)| {
        let stage = SpellStage::named(id);
        let recording = stage.recording();
        let spec = stage.spec_at(&recording, recording.ordered, pack);
        let mut viewer = Viewer::of(native, &spec, STAGE);
        viewer.seek(recording.ordered - 2);
        viewer.play_to(recording.ordered + SpellStage::RECORDED_TICKS - 5, false);
        let left = running(&viewer, &roots_of(stage))
            .into_iter()
            .map(|(root, ..)| root);
        (id, left.collect::<Vec<_>>())
    });
    let marks = |root| path_of(&format!("units/heroes/hero_lina/{root}"));
    expect(
        left,
        Expected::contract(
            "five seconds after the order nothing is kept but what still burns",
            over.map(|(id, root)| (id, root.map(marks).into_iter().collect())),
        ),
    );
}

/// There are hundreds of them on a map. A camera that goes from the river to a base leaves the foam
/// behind and finds the fires lit.
#[test]
fn what_a_map_sets_going_runs_only_near_the_camera() {
    let native = native_harness();
    let pack = attack_pack_dir(native);
    let _gpu = super::gpu_permit();
    let stage = SpellStage::named("pudge_meat_hook");
    let recording = stage.recording();
    let spec = stage.spec_at(&recording, recording.ordered, pack);
    let [river, base] = ["river_ambient_top", "grass_radiant"].map(|wanted| {
        let mut places = PLACES.iter();
        places.find(|(id, _)| *id == wanted).expect("a place").1
    });
    let mut viewer = Viewer::of(native, &spec, river);
    let roots = [
        "world_environmental_fx/map_riverflow_waterfall_top_splash",
        "radiant_fx/good_barracks_melee001_amb",
    ]
    .map(path_of);
    let mut found = Vec::new();
    let mut most = 0;
    for (number, place) in [river, base, river].into_iter().enumerate() {
        viewer.seek(recording.ordered);
        viewer.look_at(place);
        viewer.play_to(recording.ordered + 3 + number as u32, false);
        let own = roots
            .each_ref()
            .map(|root| running(&viewer, std::slice::from_ref(root)));
        found.push(own.map(|running| !running.is_empty()));
        most = most.max(viewer.presenter.client().live_effects().count());
    }
    println!("at most {most} effects at once");
    expect(
        (found, most < 128),
        Expected::contract(
            "foam at the river, fires in the base, and never those of the whole map",
            (vec![[true, false], [false, true], [true, false]], true),
        ),
    );
}

/// Most of a match goes on out of view, and to work that out too took almost half of the time of a
/// frame.
#[test]
fn what_goes_on_far_from_the_view_rests_until_somebody_looks() {
    let native = native_harness();
    let pack = attack_pack_dir(native);
    let _gpu = super::gpu_permit();
    let mut places = PLACES.iter();
    let (_, away) = places.find(|(id, _)| *id == "grass_dire").expect("away");
    let shown = |viewer: &Viewer, stage| {
        let running = running(viewer, &roots_of(stage)).into_iter();
        running.map(|(root, ..)| root).collect::<BTreeSet<_>>()
    };
    let stages = ["pudge_rot", "riki_smoke_screen"].map(SpellStage::named);
    let seen = stages.map(|stage| {
        let recording = stage.recording();
        let spec = stage.spec_of_picture(stage.listed(), pack);
        let mut viewer = Viewer::of(native, &spec, *away);
        let mut play = |place, looked_at| {
            viewer.seek(recording.ordered - 2);
            viewer.look_at(place);
            viewer.play_to(spec.tick - 1, false);
            let before = shown(&viewer, stage);
            viewer.look_at(looked_at);
            viewer.play_to(spec.tick, false);
            (before, shown(&viewer, stage))
        };
        let (unseen, found) = play(*away, STAGE);
        let (_, watched) = play(STAGE, STAGE);
        (unseen, !found.is_empty(), found == watched)
    });
    expect(
        seen,
        Expected::contract(
            "nothing of a spell runs while the camera is elsewhere, and all of it once it is back",
            [(BTreeSet::new(), true, true), (BTreeSet::new(), true, true)],
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn spells_look_alike_on_native_vulkan_and_chromium_webgpu() {
        let native = native_harness();
        let (specs, frames) = (specs(native), frames());
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web
            .capture_batch(&specs)
            .expect("capture the spells in the browser");
        let mut failures = Vec::new();
        for ((picture, native), web) in pictures(compared()).zip(frames).zip(&web) {
            let compared = compare_captures(native, web, &ParityPolicy::native_vs_web());
            let id = picture
                .with_extension("")
                .to_string_lossy()
                .replace('/', "_");
            if let Some(out) = &out {
                let folder = save_comparison_artifacts(out, &id, native, web, &compared)
                    .expect("write the comparison");
                if let Some(game) = game_pictures() {
                    fs::copy(game.join(&picture), folder.join("game.png"))
                        .expect("put the game's picture beside them");
                }
            }
            let told = compared.failures.iter();
            failures.extend(told.map(|why| format!("{id}: {why}")));
        }
        expect(
            failures,
            Expected::contract(
                "the browser draws the same effects and pixels as the desktop",
                Vec::<String>::new(),
            ),
        );
    }
}
