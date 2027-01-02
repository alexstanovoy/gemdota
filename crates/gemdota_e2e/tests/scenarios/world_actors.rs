//! What stands in the world as a player sees it: how large units are and on which ground, the
//! trees a match fells and puts up, and what Alt lays over all of it, drawn from the assets of
//! build 7029 on native Vulkan and in headless Chromium WebGPU.
use super::{
    attack_projectiles::attack_pack_dir,
    deterministic_capture::{capture_out_dir, native_harness, playable_showcase_pack_dir},
    viewer::Viewer,
};
use gemdota_assets::constants::{
    CAMP_BOX_PARTICLE, SELECTION_SELECTED_RING_PARTICLE, TOWER_RANGE_PARTICLE, TREE_FALL_PARTICLE,
};
use gemdota_testkit::{
    Expected,
    capture::{
        CaptureBackend, EffectPrimitive, FrameCapture, FrameSpec, NativeHarness, ParityPolicy,
        UnitSnapshot, WebHarness, compare_captures, save_comparison_artifacts, save_json, save_png,
        world_actors::{
            DEMO_STAGES, DemoStage, PORTRAIT_STAGES, THROWS, TREE, WORLD_STAGES, WorldStage,
            on_map, throws,
        },
    },
    expect,
};
use std::{collections::BTreeSet, sync::OnceLock};

/// Throws of an acorn, one after another.
const THROWN: [&str; THROWS] = [
    "throw_0", "throw_1", "throw_2", "throw_3", "throw_4", "throw_5",
];

/// Where the effects are that trees fall apart with.
const FALLS_OF_TREES: &str = "particles/world_destruction_fx/";

/// The names of all stages, which their pictures have as well.
fn stages() -> impl Iterator<Item = &'static str> {
    let recorded = WORLD_STAGES.iter().chain(&PORTRAIT_STAGES);
    let demo = DEMO_STAGES.map(|stage| stage.id);
    recorded.map(|stage| stage.id).chain(THROWN).chain(demo)
}

/// What the harness draws for each of [`stages`].
fn specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let pack = attack_pack_dir(native);
    let recorded = WORLD_STAGES.iter().chain(&PORTRAIT_STAGES);
    let recorded = recorded.map(|stage| stage.spec(pack));
    let demo_pack = playable_showcase_pack_dir(native);
    let demo = DEMO_STAGES.map(|stage| stage.spec(demo_pack));
    recorded.chain(throws(pack)).chain(demo).collect()
}

/// The frames of all stages on native Vulkan, drawn once for every test that looks at them.
fn frames() -> &'static [FrameCapture] {
    static FRAMES: OnceLock<Vec<FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = specs(native);
        let _gpu = super::gpu_permit();
        native.capture_batch(&specs).expect("capture the world")
    })
}

fn frame(id: &str) -> &'static FrameCapture {
    let mut named = stages().zip(frames()).filter(|(stage, _)| *stage == id);
    named.next().expect("a known stage").1
}

/// The unit of this template nearest to a place of the map.
fn unit(frame: &'static FrameCapture, template: &str, place: [i32; 2]) -> &'static UnitSnapshot {
    let place = on_map(place);
    let units = frame.world.units.iter();
    let named = units.filter(|unit| unit.template.as_deref() == Some(template));
    let far = |unit: &&UnitSnapshot| {
        let apart = [0, 1].map(|axis| i64::from((unit.pos_q16[axis] >> 16) - place[axis]));
        apart.iter().map(|axis| axis * axis).sum::<i64>()
    };
    named.min_by_key(far).expect("a unit of the stage")
}

/// How many effects of a system a frame has laid over the world.
fn effects(frame: &FrameCapture, system: &str) -> usize {
    let effects = frame.effects.iter();
    effects.filter(|effect| effect.root == system).count()
}

#[test]
fn a_hero_is_drawn_larger_than_its_script_says_and_a_creep_beside_it_is_not() {
    let frame = frame("hero_and_creeps");
    let scale = |template| {
        let unit = unit(frame, template, [-4200, -3500]);
        let ten_thousandths = (i64::from(unit.scale_q16) * 10_000 + 32_768) >> 16;
        (unit.drawn, ten_thousandths)
    };
    expect(
        [
            scale("npc_dota_hero_antimage"),
            scale("npc_dota_creep_goodguys_melee"),
            scale("npc_dota_creep_goodguys_ranged"),
        ],
        Expected::contract(
            "build 7029 while it runs: GetModelScale of the three, whose scripts say 0.9, 0.93 and \
             0.88",
            [(true, 10_080), (true, 9_300), (true, 8_800)],
        ),
    );
}

#[test]
fn whoever_wades_through_the_river_stands_on_its_bed() {
    let pudge = unit(frame("hero_in_river"), "npc_dota_hero_pudge", [-1800, 1500]);
    expect(
        (pudge.drawn, (pudge.ground_q16 + (1 << 15)) >> 16),
        Expected::contract(
            "build 7029 while it runs: GetAbsOrigin of a hero there is 0 high and the water 16",
            (true, 0),
        ),
    );
}

#[test]
fn a_felled_tree_leaves_its_stump_and_a_planted_one_stands_until_it_is_gone() {
    let forest = |id| {
        let world = &frame(id).world;
        (world.felled_trees > 0, world.planted_trees.len())
    };
    expect(
        [
            "tree_standing",
            "tree_falling",
            "tree_felled",
            "tree_planted",
        ]
        .map(forest),
        Expected::contract(
            "Whirling Death fells every tree around the hero, and Sprout puts eight up",
            [(false, 0), (true, 0), (true, 0), (true, 8)],
        ),
    );
}

#[test]
fn a_tree_falls_apart_where_it_stood_and_once() {
    let falls = |id| {
        let effects = frame(id).effects.iter();
        effects.filter(|effect| effect.root.starts_with(FALLS_OF_TREES))
    };
    let places: BTreeSet<_> = falls("tree_falling")
        .map(|effect| [0, 1].map(|axis| effect.points[0][axis] as i32))
        .collect();
    // What the system of the species, which its tree grows from, and the one all share draw.
    let pieces = falls("tree_falling").map(|effect| {
        let of = |system: &str| {
            let draws = effect.draws.iter().filter(|draw| draw.system == system);
            let drawn = draws.map(|draw| (draw.primitive, draw.count));
            drawn.collect::<Vec<_>>()
        };
        (of(&effect.root), of(TREE_FALL_PARTICLE))
    });
    let felled = frame("tree_falling").world.felled_trees;
    expect(
        (
            falls("tree_standing").count(),
            places.len(),
            pieces.collect::<Vec<_>>(),
            falls("tree_felled").count(),
        ),
        Expected::contract(
            "build 7029 while it runs, 0.27 seconds after four trees were cut: four effects named \
             after their species with one particle each, four of tree_destroy with four each, and \
             none five seconds later. Both draw models",
            (
                0,
                felled,
                vec![
                    (
                        vec![(EffectPrimitive::Models, 1)],
                        vec![(EffectPrimitive::Models, 4)]
                    );
                    felled
                ],
                0,
            ),
        ),
    );
}

#[test]
fn alt_shows_how_far_towers_reach_and_the_camps_until_it_is_let_go_or_the_focus_lost() {
    let shown = |id| {
        let frame = frame(id);
        let towers = effects(frame, TOWER_RANGE_PARTICLE);
        (towers > 0, effects(frame, CAMP_BOX_PARTICLE) > 0)
    };
    let stages = [
        "alt_tower",
        "alt_camp",
        "alt_tower_pointer_left",
        "alt_tower_let_go",
        "alt_tower_unfocused",
        "camp",
    ];
    expect(
        stages.map(shown),
        Expected::contract(
            "dota_alt_shows_tower_attack_range and dota_alt_shows_neutral_spawn_boxes of build \
             7029, both on. A pointer that leaves the window lets go of no key",
            [
                (true, true),
                (true, true),
                (true, true),
                (false, false),
                (false, false),
                (false, false),
            ],
        ),
    );
}

/// What there is of trees and of what Alt shows, places in whole units.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    felled: usize,
    /// Where each effect of a fall is, one that has yet to start too.
    falls: Vec<[i32; 2]>,
    rings: Vec<[i32; 2]>,
    boxes: Vec<[i32; 2]>,
}

fn seen_by(viewer: &Viewer) -> Seen {
    let places = |is_wanted: &dyn Fn(&str) -> bool| {
        let effects = viewer.presenter.client().live_effects();
        let wanted = effects.filter(|effect| is_wanted(&effect.tree.definition.path));
        let places = wanted.map(|effect| {
            let [x, y, _] = effect.missile_points()[0];
            [x as i32, y as i32]
        });
        let mut places: Vec<_> = places.collect();
        places.sort_unstable();
        places
    };
    let forest = viewer.presenter.shown_forest().expect("a drawn world");
    Seen {
        felled: forest.felled.len(),
        falls: places(&|path| path.starts_with(FALLS_OF_TREES)),
        rings: places(&|path| path == TOWER_RANGE_PARTICLE),
        boxes: places(&|path| path == CAMP_BOX_PARTICLE),
    }
}

#[test]
fn a_match_taken_back_while_alt_is_held_has_its_trees_stand_and_fall_once_again() {
    let native = native_harness();
    let spec = WorldStage::named("tree_falling").spec(attack_pack_dir(native));
    let standing = spec.play_from_tick.expect("ticks before the fall");
    let _gpu = super::gpu_permit();
    let mut viewer = Viewer::of(native, &spec, TREE);
    viewer.seek(standing);
    viewer.hold_alt();
    let watch = |viewer: &mut Viewer| {
        viewer.seek(standing);
        [standing + 1, spec.tick].map(|tick| {
            viewer.play_to(tick, false);
            seen_by(viewer)
        })
    };
    let first = watch(&mut viewer);
    let again = watch(&mut viewer);
    viewer.seek(standing);
    viewer.play_to(spec.tick, true);
    let after_unseen_falls = watch(&mut viewer);

    let [stood, fallen] = &first;
    let places: BTreeSet<_> = fallen.falls.iter().collect();
    expect(
        (
            (stood.felled, stood.falls.len()),
            fallen.felled > 0,
            (fallen.falls.len(), places.len()),
            !stood.rings.is_empty() && !stood.boxes.is_empty(),
            (&fallen.rings, &fallen.boxes) == (&stood.rings, &stood.boxes),
        ),
        Expected::contract(
            "Whirling Death fells trees, each with one effect, and Alt shows the same rings and \
             boxes before and after",
            ((0, 0), true, (fallen.felled, fallen.felled), true, true),
        ),
    );
    expect(
        [again, after_unseen_falls],
        Expected::contract(
            "a match taken back is seen as it was the first time",
            [first.clone(), first],
        ),
    );
}

/// How many pixels are the colour `is` tells in `after` and were not in `before`.
fn new_pixels(before: &FrameCapture, after: &FrameCapture, is: impl Fn([u8; 3]) -> bool) -> usize {
    let is = |pixel: &[u8]| is([pixel[0], pixel[1], pixel[2]]);
    let [before, after] = [before, after].map(|frame| frame.rgba8.as_chunks::<4>().0);
    let pixels = before.iter().zip(after);
    pixels
        .filter(|(before, after)| !is(*before) && is(*after))
        .count()
}

#[test]
fn the_ring_of_a_tower_is_in_the_colour_of_its_side_and_the_box_of_a_camp_yellow() {
    let [held, let_go, camp_held, camp] =
        ["alt_tower", "alt_tower_let_go", "alt_camp", "camp"].map(frame);
    let is_green = |[r, g, b]: [u8; 3]| g > 150 && g > r.saturating_add(30) && g > b;
    let is_red =
        |[r, g, b]: [u8; 3]| r > 110 && r > g.saturating_add(50) && r > b.saturating_add(50);
    let is_yellow = |[r, g, b]: [u8; 3]| r > 200 && g > 200 && b < 130;
    let counts = (
        new_pixels(let_go, held, is_green),
        new_pixels(camp, camp_held, is_red),
        new_pixels(camp, camp_held, is_yellow),
    );
    println!("green, red and yellow pixels: {counts:?}");
    expect(
        (counts.0 > 500, counts.1 > 200, counts.2 > 1_500),
        Expected::contract(
            "build 7029 while Alt is held: a green ring around a tower of one's own, a red one \
             around a tower of the other side and a yellow box around a camp",
            (true, true, true),
        ),
    );
}

#[test]
fn a_hero_is_tried_out_without_lane_creeps_until_its_player_asks_for_them() {
    let shown = |id| {
        let frame = frame(id);
        let units = frame.world.units.iter();
        let templates = units.filter_map(|unit| unit.template.as_deref());
        let creeps = templates.filter(|name| name.starts_with("npc_dota_creep_"));
        let mut panels = frame.ui.panels.iter();
        let switch = panels.find(|panel| panel.id == DemoStage::SWITCH);
        (switch.expect("the switch").selected, creeps.count() > 0)
    };
    expect(
        DEMO_STAGES.map(|stage| shown(stage.id)),
        Expected::contract(
            "a demo has no creeps for as long as a wave takes to come, its switch is off, and one \
             click brings them and the next sends them away",
            [(false, false), (true, true), (false, false)],
        ),
    );
}

#[test]
fn a_portrait_is_filmed_from_where_the_game_films_it_in_the_pose_it_is_filmed_in() {
    let portraits = PORTRAIT_STAGES.iter().flat_map(|stage| {
        let regions = frame(stage.id).ui.scene_panel_regions.iter();
        let bodies = regions.filter(|region| !region.activities.is_empty());
        bodies.map(|body| {
            let eye = body.eye_q16.map(|axis| (axis + (1 << 15)) >> 16);
            (stage.id, body.activities.join(" "), eye)
        })
    });
    expect(
        portraits.collect::<Vec<_>>(),
        Expected::contract(
            "portraits.txt of build 7029: DefaultActivity ACT_DOTA_CAPTURE, which \
             CannotChangeActivity, and PortraitPosition of the model of each. A tower has no such \
             sequence, and while it runs the game shows it at rest",
            [
                ("portrait_antimage", [29, -147, 156]),
                ("portrait_broodmother", [194, -51, -4]),
                ("portrait_spirit_breaker", [247, -62, 152]),
                ("portrait_snapfire", [161, -80, 271]),
                ("portrait_wisp", [314, -150, 108]),
                ("portrait_pudge", [162, 64, 145]),
                ("portrait_puck", [177, -45, 135]),
                ("portrait_tiny", [243, -10, 65]),
                ("portrait_creep_melee", [284, -97, 148]),
                ("portrait_creep_ranged", [246, -70, 185]),
                ("portrait_tower", [234, -80, 230]),
                ("portrait_dire_tower", [-363, -180, 120]),
            ]
            .map(|(id, eye)| {
                let is_tower = id.ends_with("_tower");
                let activity = ["ACT_DOTA_CAPTURE", "ACT_DOTA_IDLE"][usize::from(is_tower)];
                (id, activity.to_owned(), eye)
            })
            .to_vec(),
        ),
    );
}

#[test]
fn an_acorn_hidden_out_of_the_reach_of_a_shader_leaves_the_match_on_screen() {
    let throws = THROWN.map(|id| {
        let frame = frame(id);
        let [thrower, target] = ["npc_dota_hero_hoodwink", "npc_dota_hero_axe"]
            .map(|template| unit(frame, template, [-3900, -3500]));
        let clip = thrower.sequence.as_deref().unwrap_or_default();
        let is_whole = thrower.drawn && target.drawn && frame.gpu.refused_poses == 0;
        (clip, is_whole)
    });
    let clips: BTreeSet<_> = throws.iter().map(|&(clip, _)| clip).collect();
    expect(
        (clips, throws.map(|(_, is_whole)| is_whole)),
        Expected::contract(
            "build 7029 shows a throw with either clip, and mouse_acorn hides the acorn 47,177 \
             units away, where a shader counts to 32,767",
            (
                BTreeSet::from(["mouse_acorn", "mouse_acorn1"]),
                [true; THROWS],
            ),
        ),
    );
}

/// Where a point of the world is in the picture.
fn on_picture(frame: &FrameCapture, point: [f32; 3]) -> [f32; 2] {
    let to_clip = &frame.camera.view_projection;
    let [x, y, z] = point;
    let clip = [0, 1, 2, 3].map(|row| {
        let of = |column: usize| to_clip[column][row];
        of(0) * x + of(1) * y + of(2) * z + of(3)
    });
    let [width, height] = [0, 1].map(|axis| frame.meta.viewport[axis] as f32);
    [
        (clip[0] / clip[3] + 1.0) / 2.0 * width,
        (1.0 - clip[1] / clip[3]) / 2.0 * height,
    ]
}

/// The brightest a colour is within a pixel of a point of the world.
fn brightness(frame: &FrameCapture, point: [f32; 3]) -> u8 {
    let [width, height] = [0, 1].map(|axis| frame.meta.viewport[axis] as i32);
    let [x, y] = on_picture(frame, point).map(|at| at as i32);
    let around = (-1..=1).flat_map(|down| (-1..=1).map(move |right| [x + right, y + down]));
    let inside = around.filter(|&[x, y]| (0..width).contains(&x) && (0..height).contains(&y));
    let colours = inside.map(|[x, y]| {
        let at = (y * width + x) as usize * 4;
        frame.rgba8[at..at + 3].iter().copied().max().unwrap_or(0)
    });
    colours.max().unwrap_or(0)
}

/// How far above the feet of the selected unit its ring looks to be, to the nearest eight units.
fn ring_height(frame: &FrameCapture) -> i32 {
    const DIRECTIONS: usize = 72;
    let mut rings = frame.effects.iter();
    let ring = rings.find(|effect| effect.root == SELECTION_SELECTED_RING_PARTICLE);
    let ring = ring.expect("the ring of the selected unit");
    let [feet, _, size, ..] = ring.points;
    // Its layers are 70 to 100 wide for a size of 60 to 150.
    let radius = 70.0 + (size[0].clamp(60.0, 150.0) - 60.0) / 3.0;
    let lit = |above: i32| {
        let is_lit = |direction: &usize| {
            let angle = *direction as f32 / DIRECTIONS as f32 * std::f32::consts::TAU;
            let across = |share: f32| {
                let [x, y] = [angle.cos(), angle.sin()].map(|part| part * radius * share);
                brightness(frame, [feet[0] + x, feet[1] + y, feet[2] + above as f32])
            };
            across(1.0) > across(0.88).max(across(1.12)).saturating_add(8)
        };
        (0..DIRECTIONS).filter(is_lit).count()
    };
    let heights = (-40..=80).step_by(8);
    let heights = heights.map(|above| (lit(above), above));
    heights.max().expect("a height").1
}

#[test]
fn the_ring_of_a_selected_unit_lies_on_the_ground_and_on_the_water_of_the_river() {
    let stages = [
        "portrait_antimage",
        "portrait_spirit_breaker",
        "portrait_creep_melee",
        "portrait_creep_ranged",
        "portrait_tower",
        "portrait_pudge",
    ];
    expect(
        stages.map(|id| ring_height(frame(id))),
        Expected::contract(
            "build 7029 while it runs: a ring lies eight units over the ground, or over the river, \
             whose water is 16 above the feet of who wades through it",
            [8, 8, 8, 8, 8, 24],
        ),
    );
}

/// Pixels of the pictures of build 7029 that show what is behind a portrait and none of its light.
const BACKDROPS: [(&str, [usize; 2], [u8; 3]); 11] = [
    ("portrait_antimage", [555, 947], [26, 35, 100]),
    ("portrait_antimage", [555, 952], [29, 37, 103]),
    ("portrait_pudge", [573, 949], [158, 232, 31]),
    ("portrait_pudge", [555, 959], [135, 190, 22]),
    ("portrait_pudge", [609, 943], [143, 182, 14]),
    ("portrait_snapfire", [564, 942], [69, 114, 154]),
    ("portrait_snapfire", [602, 944], [91, 141, 185]),
    ("portrait_creep_ranged", [630, 954], [122, 158, 139]),
    ("portrait_creep_ranged", [613, 1011], [44, 52, 16]),
    ("portrait_dire_tower", [622, 951], [146, 28, 6]),
    ("portrait_dire_tower", [605, 994], [144, 25, 5]),
];

#[test]
fn a_portrait_stands_before_the_colours_the_game_puts_behind_it() {
    /// A pixel of the game is up to nine levels off its neighbours.
    const TOLERANCE: u8 = 8;
    let far = BACKDROPS.iter().filter_map(|&(stage, [x, y], game)| {
        let frame = frame(stage);
        let at = 4 * (y * frame.meta.viewport[0] as usize + x);
        let drawn = [0, 1, 2].map(|channel| frame.rgba8[at + channel]);
        let is_near = drawn
            .iter()
            .zip(game)
            .all(|(a, b)| a.abs_diff(b) <= TOLERANCE);
        (!is_near).then_some((stage, [x, y], drawn, game))
    });
    expect(
        far.collect::<Vec<_>>(),
        Expected::contract(
            "build 7029 while it runs: the tints of a backdrop go from its bottom left corner on \
             clockwise, are sRGB and are blended in linear light over two triangles",
            Vec::new(),
        ),
    );
}

/// How much of the legs and the belly of the mount of Snapfire, which her saddle keeps the sun from,
/// is all but black, in hundredths, and their colour on the whole.
fn mount_in_the_shade(frame: &FrameCapture) -> (usize, [usize; 3]) {
    const ACROSS: std::ops::Range<usize> = 935..988;
    const DOWN: std::ops::Range<usize> = 537..573;
    let width = frame.meta.viewport[0] as usize;
    let pixels = DOWN.flat_map(|y| ACROSS.map(move |x| 4 * (y * width + x)));
    let skin: Vec<_> = pixels.map(|at| &frame.rgba8[at..at + 3]).collect();
    let black = skin
        .iter()
        .filter(|pixel| pixel.iter().all(|&level| level < 24));
    let colour = [0, 1, 2].map(|channel| {
        let sum: usize = skin.iter().map(|pixel| usize::from(pixel[channel])).sum();
        sum / skin.len()
    });
    (100 * black.count() / skin.len(), colour)
}

#[test]
fn a_mount_is_no_blacker_in_the_shade_of_its_rider_than_in_the_game() {
    let (black, [red, green, blue]) = mount_in_the_shade(frame("portrait_snapfire"));
    println!("{black} hundredths of the mount are black, on the whole it is {red} {green} {blue}");
    expect(
        (black <= 5, red > 70, red > 3 * green / 2, red > 2 * blue),
        Expected::contract(
            "build 7029 while it runs: hero.vfx lights what the sun does not reach by the sky and \
             the ground, so that its red skin shows on the near legs and the belly too",
            (true, true, true, true),
        ),
    );
}

/// Saves every frame, for whoever wants to look at them beside those of the game.
#[test]
fn every_stage_can_be_looked_at() {
    let Some(out) = capture_out_dir() else {
        return;
    };
    for (stage, frame) in stages().zip(frames()) {
        let path = out.join("world").join(stage).with_extension("png");
        std::fs::create_dir_all(path.parent().expect("a directory")).expect("make a directory");
        let [width, height] = [frame.meta.viewport[0], frame.meta.viewport[1]];
        save_png(&path, width, height, &frame.rgba8).expect("write a frame");
        save_json(&path.with_extension("json"), frame).expect("write what is known of a frame");
    }
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn the_world_looks_alike_on_native_vulkan_and_chromium_webgpu() {
        let native = native_harness();
        let specs = specs(native);
        let frames = frames();
        let out = capture_out_dir();
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web
            .capture_batch(&specs)
            .expect("capture the world in the browser");
        let mut failures = Vec::new();
        for ((id, native), web) in stages().zip(frames).zip(&web) {
            let compared = compare_captures(native, web, &ParityPolicy::native_vs_web());
            if let Some(out) = &out {
                save_comparison_artifacts(out, &format!("world_{id}"), native, web, &compared)
                    .expect("write the comparison");
            }
            failures.extend(compared.failures.iter().map(|why| format!("{id}: {why}")));
        }
        expect(
            failures,
            Expected::contract(
                "the browser draws the same units, trees, effects and pixels as the desktop",
                Vec::<String>::new(),
            ),
        );
    }
}

fn light_distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3)
        .map(|band| (a[band] - b[band]).powi(2))
        .sum::<f64>()
        .sqrt()
}

fn full_map_lanes() -> super::bodies::stage::Stage {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId};
    use gemdota_engine::api::Action;

    let mut stage = Stage::on_map(HeroId::LINA);
    stage.cheat(Cheat::StartGame);
    stage.cheat(Cheat::AllVision { on: true });
    stage.cheat(Cheat::Invulnerable { on: true });
    stage.order(Action::Hold);
    stage.ticks(8);
    stage
}

fn go_beside_unit(stage: &mut super::bodies::stage::Stage, key: &str, offset: [i32; 2]) {
    use dotaoss_proto::{Cheat, Vec2};

    let target = stage
        .unit_by_key(key)
        .unwrap_or_else(|| panic!("unit {key} on the map"));
    let spot = target.pos + Vec2::from_ints(offset[0], offset[1]);
    stage.cheat(Cheat::Teleport { at: spot });
    stage.focus(target.pos);
    stage.ticks(8);
}

fn between_mid_towers() -> super::bodies::stage::Stage {
    let mut stage = full_map_lanes();
    go_beside_unit(&mut stage, "npc_dota_goodguys_tower1_mid", [1000, 900]);
    let pos = stage.own().pos;
    stage.focus(pos);
    stage.ticks(8);
    stage.forget();
    stage
}

fn send_siege_wave(stage: &mut super::bodies::stage::Stage) {
    use dotaoss_proto::{Cheat, CheatGameTime};

    let seconds = CheatGameTime::new(305).expect("fifth minute");
    stage.cheat(Cheat::SetGameTime { seconds });
    stage.ticks(3);
    stage.cheat(Cheat::SpawnCreeps);
    stage.ticks(5);
    stage.forget();
}

fn in_roshan_pit() -> (super::bodies::stage::Stage, dotaoss_proto::UnitView) {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId, UnitKind, Vec2};

    let mut stage = Stage::in_practice(HeroId::MAGNATAUR);
    let pit = dotaoss_core::ROSHAN_DAY_PIT;
    stage.cheat(Cheat::Wtf { on: false });
    stage.cheat(Cheat::Invulnerable { on: true });
    stage.cheat(Cheat::Teleport {
        at: pit + Vec2::from_ints(-250, -150),
    });
    stage.focus(pit);
    stage.ticks(60);
    stage.forget();
    let boss = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::Roshan)
        .expect("Roshan is in his pit");
    (stage, boss)
}

fn fight_roshan(
    stage: &mut super::bodies::stage::Stage,
    boss: dotaoss_proto::EntityId,
    seconds: usize,
) -> super::bodies::stage::Film {
    use super::bodies::stage::Film;
    use dotaoss_proto::Target;
    use gemdota_engine::api::Action;

    let own = stage.own().id;
    let max_hp = stage.own().max_hp;
    let mut film = Film::default();
    for _ in 0..seconds {
        stage.set_hp(own, max_hp);
        stage.order(Action::Attack(Target::Unit(boss)));
        stage.record_ticks(30, &mut film);
    }
    film
}

fn beside_tormentor() -> (super::bodies::stage::Stage, dotaoss_proto::UnitView) {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, CheatGameTime, HeroId, UnitKind, Vec2};

    let mut stage = Stage::in_practice(HeroId::MARS);
    stage.cheat(Cheat::StartGame);
    stage.cheat(Cheat::AllVision { on: true });
    let seconds = CheatGameTime::new(1_200).expect("twenty minutes");
    stage.cheat(Cheat::SetGameTime { seconds });
    for night in [true, false] {
        stage.cheat(Cheat::TimeOfDay { night });
    }
    let chasm = dotaoss_core::TORMENTOR_DAY_CHASM;
    stage.cheat(Cheat::Teleport {
        at: chasm + Vec2::from_ints(-350, 0),
    });
    stage.focus(chasm);
    stage.ticks(150);
    let cube = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::Tormentor)
        .expect("Tormentor is at its chasm");
    stage.cheat(Cheat::Teleport {
        at: cube.pos + Vec2::from_ints(-350, 0),
    });
    stage.focus(cube.pos);
    stage.ticks(20);
    stage.forget();
    (stage, cube)
}

#[test]
fn a_planted_tree_comes_up_and_falls_with_its_sounds() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};

    let mut stage = Stage::alone(HeroId::SVEN);
    stage.give("item_branches");
    stage.give("item_quelling_blade");
    stage.forget();
    let spot = stage.spot([180, 0]);
    let [cx, cy] = stage.pixel_of(spot, 80);
    let [width, height] = stage.screen.size;
    let before = stage.screen.picture();
    stage.cast("item_branches", Target::Pos(spot));
    stage.ticks(20);
    let grown = stage.screen.picture();
    let mut green = 0usize;
    for y in cy.saturating_sub(40)..(cy + 40).min(height) {
        for x in cx.saturating_sub(40)..(cx + 40).min(width) {
            let at_px = ((y * width + x) * 4) as usize;
            if grown[at_px + 1].abs_diff(before[at_px + 1]) > 20 {
                green += 1;
            }
        }
    }
    expect(
        (green > 800, stage.heard("Tree.GrowBack"), green),
        Expected::contract(
            "planting Iron Branch grows a visible tree and plays Tree.GrowBack once",
            (true, 1, green),
        ),
    );
    stage.cast("item_quelling_blade", Target::Pos(spot));
    let film = stage.film_ticks(12);
    stage.expect_aloud(0.05);
    expect(
        (film.saw("tree_destroy.vpcf"), stage.heard("Tree.CutDown")),
        Expected::contract(
            "felling the planted tree draws tree_destroy leaves and plays Tree.CutDown once",
            (true, 1),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-031: ironwood grass and flowers grow around the planter instead of the tree"]
fn a_planted_tree_comes_up_in_grass_and_flowers_of_its_own() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};

    let mut stage = Stage::alone(HeroId::SVEN);
    stage.give("item_branches");
    stage.forget();
    let spot = stage.spot([180, 0]);
    stage.cast("item_branches", Target::Pos(spot));
    let film = stage.film_ticks(20);
    stage.expect_heard(&[("Tree.GrowBack", 1)]);
    let points = film.points_of("ironwood_tree.vpcf");
    let away = points
        .first()
        .map_or(i32::MAX, |pts| pts[0][0] as i32 - spot.x.to_int());
    expect(
        (away.abs() < 32, away),
        Expected::contract(
            "ironwood_tree grass and flowers spawn within 32 units of the planted tree",
            (true, away),
        ),
    );
}

#[test]
fn night_darkens_the_map_and_both_turns_are_heard() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId};

    let mut stage = Stage::alone(HeroId::AXE);
    stage.ticks(30);
    stage.forget();
    let day = stage.mean_world_light();
    stage.cheat(Cheat::TimeOfDay { night: true });
    stage.ticks(120);
    let night = stage.mean_world_light();
    stage.cheat(Cheat::TimeOfDay { night: false });
    stage.ticks(120);
    let again = stage.mean_world_light();
    stage.expect_heard(&[("General.Night", 1), ("General.Morning", 1)]);
    let sum = |light: [f64; 3]| light.iter().sum::<f64>();
    let blue = |light: [f64; 3]| light[2] / sum(light);
    expect(
        (
            sum(night) < 0.9 * sum(day),
            blue(night) > blue(day),
            light_distance(again, day) < 6.0,
        ),
        Expected::contract(
            "night is darker and bluer than day, and morning restores daylight",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-012: forced time-of-day turns snap to night within one frame"]
fn a_turn_to_night_takes_its_time() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId};

    let mut stage = Stage::alone(HeroId::AXE);
    stage.ticks(30);
    stage.forget();
    let day = stage.mean_world_light();
    stage.cheat(Cheat::TimeOfDay { night: true });
    let mut light = Vec::with_capacity(150);
    for _ in 0..150 {
        stage.ticks(1);
        light.push(stage.mean_world_light());
    }
    stage.expect_heard(&[("General.Night", 1)]);
    let settled = *light.last().expect("recorded frames");
    let whole = light_distance(settled, day);
    expect(
        whole > 15.0,
        Expected::contract("night settles noticeably darker than day", true),
    );
    let gone = |idx: usize| light_distance(light[idx], day) / whole;
    let first = (0..light.len())
        .find(|&idx| gone(idx) > 0.05)
        .expect("lighting begins turning to night");
    let soon = gone((first + 6).min(light.len() - 1));
    expect(
        (soon < 0.6, soon),
        Expected::contract(
            "night blends smoothly rather than completing in a single tick",
            (true, soon),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-027: the wheels of a siege engine turn without a sound"]
fn a_siege_engine_is_seen_and_heard_to_roll() {
    const ENGINE: &str = "npc_dota_goodguys_siege";
    let mut stage = full_map_lanes();
    send_siege_wave(&mut stage);
    stage.ticks(60);
    go_beside_unit(&mut stage, ENGINE, [400, 150]);
    stage.forget();
    let before = stage.unit_by_key(ENGINE).expect("Radiant siege engine");
    let hero_dist = |unit: &dotaoss_proto::UnitView, own: dotaoss_proto::Vec2| {
        (unit.pos.x.to_f32() - own.x.to_f32()).hypot(unit.pos.y.to_f32() - own.y.to_f32())
    };
    let first = hero_dist(&before, stage.own().pos);
    stage.ticks(45);
    let after = stage.unit_by_key(ENGINE).expect("same siege engine");
    let second = hero_dist(&after, stage.own().pos);
    stage.expect_aloud(0.05);
    expect(
        (
            after.id == before.id,
            after.pos != before.pos,
            first < 600.0 && second < 600.0,
            stage.heard("Creep_Radiant.Footstep") > 0,
        ),
        Expected::contract(
            "the siege engine rolls past within earshot alongside marching creeps",
            (true, true, true, true),
        ),
    );
    expect(
        stage.heard("Creep_Good_Engine.Move") > 0,
        Expected::contract(
            "the rolling siege engine plays Creep_Good_Engine.Move",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-023: a siege engine breaks with a crash and none of its splinters"]
fn a_siege_engine_splinters_where_it_is_heard_to_break() {
    use dotaoss_proto::{Cheat, CreepTier, DemoUnit, LaneCreepKind, Target, Team};

    let mut stage = full_map_lanes();
    go_beside_unit(&mut stage, "npc_dota_goodguys_tower1_mid", [-420, -420]);
    let engines = [
        (Team::Radiant, "npc_dota_goodguys_siege", "good", "Radiant"),
        (Team::Dire, "npc_dota_badguys_siege", "bad", "Dire"),
    ];
    for (team, key, kind, side) in engines {
        let at = stage.spot([-300, 200]);
        stage.cheat(Cheat::SpawnUnit {
            unit: DemoUnit::LaneCreep {
                kind: LaneCreepKind::SIEGE,
                tier: CreepTier::Normal,
            },
            team,
            at,
        });
        stage.ticks(15);
        stage.forget();
        let engine = stage.unit_by_key(key).expect("spawned siege engine").id;
        stage.cheat(Cheat::Destroy {
            target: Target::Unit(engine),
        });
        let film = stage.film_ticks(20);
        stage.ticks(40);
        let crash = format!("Creep_Siege_{side}.Destruction");
        stage.expect_heard(&[(crash.as_str(), 1)]);
        let system = format!("siege_{kind}_death_01");
        expect(
            (key, film.drawn_whole(&system) > 0, film.copies(&system)),
            Expected::contract(
                "the destroyed siege engine draws its splinter burst whole once",
                (key, true, 1),
            ),
        );
    }
}

#[test]
fn creeps_of_both_sides_are_seen_and_heard_to_fight() {
    use dotaoss_proto::Cheat;

    let mut stage = between_mid_towers();
    for (enemy, offset) in [(false, [-350, -350]), (true, [300, 300])] {
        let at = stage.spot(offset);
        stage.cheat(Cheat::CreateCreeps { enemy, at });
    }
    stage.ticks(45);
    let film = stage.film_ticks(75);
    stage.expect_aloud(0.05);
    expect(
        (
            film.drawn_whole("ranged_goodguy") > 0,
            film.drawn_whole("ranged_badguy") > 0,
        ),
        Expected::contract(
            "both Radiant and Dire ranged creeps draw bolts whole",
            (true, true),
        ),
    );
    let mut missing = Vec::new();
    for side in ["Good", "Bad"] {
        for blow in [
            "Melee.PreAttack",
            "Melee.Attack",
            "Range.Attack",
            "Range.ProjectileImpact",
        ] {
            let event = format!("Creep_{side}_{blow}");
            if stage.heard(&event) == 0 {
                missing.push(event);
            }
        }
    }
    expect(
        missing,
        Expected::contract(
            "every melee and ranged creep fight sound plays",
            Vec::<String>::new(),
        ),
    );
}

#[test]
fn creeps_that_throw_bolts_are_seen_and_heard_to_fall() {
    use dotaoss_proto::{Cheat, Target};

    let mut stage = between_mid_towers();
    for (enemy, side) in [(false, "goodguys"), (true, "badguys")] {
        let at = stage.spot([-200, 150]);
        stage.cheat(Cheat::CreateCreeps { enemy, at });
        stage.ticks(10);
        stage.forget();
        let key = format!("npc_dota_creep_{side}_ranged");
        let creep = stage.unit_by_key(&key).expect("ranged creep").id;
        stage.cheat(Cheat::Destroy {
            target: Target::Unit(creep),
        });
        stage.ticks(12);
        let corpses = stage.screen.presenter.client().cast().active_corpse_count();
        expect(
            (side, corpses),
            Expected::contract("the fallen ranged creep leaves one corpse", (side, 1)),
        );
        stage.ticks(33);
        stage.expect_aloud(0.05);
        expect(
            (side, stage.heard("BodyImpact_Lanecreeps.Light") > 0),
            Expected::contract("the falling creep body is heard", (side, true)),
        );
        stage.ticks(150);
    }
}

#[test]
fn siege_engines_are_seen_and_heard_to_fire() {
    use super::bodies::stage::Film;

    let mut stage = between_mid_towers();
    send_siege_wave(&mut stage);
    let mut film = Film::default();
    let sounds = [
        "Creep_Good_Engine.Attack",
        "Creep_Good_Engine.ProjectileImpact",
        "Creep_Bad_Engine.Attack",
        "Creep_Bad_Engine.ProjectileImpact",
    ];
    for _ in 0..40 {
        stage.record_ticks(20, &mut film);
        if film.drawn_whole("ranged_siege_good") > 0
            && film.drawn_whole("ranged_siege_bad") > 0
            && sounds.iter().all(|event| stage.heard(event) > 0)
        {
            break;
        }
    }
    stage.expect_aloud(0.05);
    expect(
        (
            film.drawn_whole("ranged_siege_good") > 0,
            film.drawn_whole("ranged_siege_bad") > 0,
        ),
        Expected::contract(
            "both Radiant and Dire siege engines draw their projectiles whole",
            (true, true),
        ),
    );
    let missing: Vec<_> = sounds
        .into_iter()
        .filter(|event| stage.heard(event) == 0)
        .collect();
    expect(
        missing,
        Expected::contract(
            "both sides' siege engine attack and impact sounds are heard",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
fn a_cheese_and_a_banner_are_seen_and_heard_to_be_used() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId, Target, Vec2};

    let mut stage = Stage::on_map(HeroId::MAGNATAUR);
    let lane = Vec2::from_ints(9216, 9216);
    stage.cheat(Cheat::StartGame);
    stage.cheat(Cheat::Teleport { at: lane });
    stage.focus(lane);
    stage.ticks(15);
    stage.give("item_cheese");
    stage.forget();
    stage.cast("item_cheese", Target::None);
    stage.ticks(15);
    stage.expect_heard(&[("DOTA_Item.Cheese.Activate", 1)]);

    stage.give("item_roshans_banner");
    stage.forget();
    let spot = stage.spot([150, 0]);
    stage.cast("item_roshans_banner", Target::Pos(spot));
    let film = stage.film_ticks(90);
    stage.expect_heard(&[("Item.RoshansBanner.Cast", 1)]);
    expect(
        film.drawn_whole("roshans_banner_aura.vpcf") > 0,
        Expected::contract(
            "Roshan's Banner draws its aura system whole with zero refused operators",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-019: an Aegis gives a life back without its clock, blaze, gravestone, or sound"]
fn an_aegis_is_seen_and_heard_to_count_down_and_to_give_a_life_back() {
    use super::bodies::stage::Film;
    use dotaoss_proto::{Cheat, Vec2};
    use gemdota_engine::api::Action;

    let (mut stage, _) = in_roshan_pit();
    stage.order(Action::Stop);
    stage.give("item_aegis");
    let away = dotaoss_core::ROSHAN_DAY_PIT + Vec2::from_ints(-1_500, -1_500);
    stage.cheat(Cheat::Teleport { at: away });
    stage.focus(away);
    stage.ticks(30);
    stage.forget();
    stage.cheat(Cheat::Invulnerable { on: false });
    stage.cheat(Cheat::Suicide);
    let mut film = Film::default();
    stage.record_ticks(60, &mut film);
    let marker_during = stage.screen.presenter.client().cast().active_corpse_count() > 0
        || film.drawn_whole("aegis_respawn_timer.vpcf") > 0;
    stage.record_ticks(120, &mut film);
    stage.expect_aloud(0.05);
    expect(
        stage.own().hp > 0,
        Expected::contract("Aegis brings its bearer back alive", true),
    );
    let mut missing = Vec::new();
    if stage.heard("Aegis.Timer") == 0 {
        missing.push("Aegis.Timer");
    }
    if film.drawn_whole("aegis_respawn_timer.vpcf") == 0 {
        missing.push("aegis_respawn_timer.vpcf");
    }
    if film.drawn_whole("aegis_respawn.vpcf") == 0 {
        missing.push("aegis_respawn.vpcf");
    }
    if !marker_during {
        missing.push("corpse_or_timer_marker");
    }
    expect(
        missing,
        Expected::contract(
            "Aegis plays its countdown timer, draws timer and respawn blaze whole, and marks the body",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-018: Roshan falls without the light that he leaves"]
fn roshan_is_seen_and_heard_to_fall() {
    use dotaoss_proto::{Cheat, Target};

    let (mut stage, boss) = in_roshan_pit();
    stage.cheat(Cheat::Destroy {
        target: Target::Unit(boss.id),
    });
    let film = stage.film_ticks(90);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Roshan.Death") > 0,
            stage.heard("announcer_announcer_roshan_fallen_rad") > 0,
        ),
        Expected::contract("Roshan's death and announcement are heard", (true, true)),
    );
    expect(
        film.drawn_whole("roshan_death.vpcf") > 0,
        Expected::contract("roshan_death draws whole when Roshan falls", true),
    );
}

#[test]
fn roshan_is_seen_and_heard_to_fight_back() {
    use dotaoss_proto::Cheat;

    let (mut stage, boss) = in_roshan_pit();
    stage.cheat(Cheat::Invulnerable { on: false });
    let film = fight_roshan(&mut stage, boss.id, 14);
    stage.expect_aloud(0.05);
    let sounds = [
        "Roshan.PreAttack",
        "Roshan.Grunt",
        "Roshan.Attack",
        "Roshan.Attack.Post",
        "Roshan.Bash",
    ];
    let missing: Vec<_> = sounds
        .into_iter()
        .filter(|event| stage.heard(event) == 0)
        .collect();
    expect(
        (
            missing,
            film.played(boss.id, "attack"),
            film.drawn_whole("generic_bashed.vpcf") > 0,
        ),
        Expected::contract(
            "Roshan swings, grunts, and bashes with generic_bashed drawn whole",
            (Vec::<&str>::new(), true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-028: Roshan roars without the waves of his roar"]
fn roshan_is_seen_and_heard_to_roar_at_who_has_slain_him() {
    use dotaoss_proto::{Cheat, CheatGameTime, DamageKind, UnitKind};

    let (mut stage, first) = in_roshan_pit();
    stage.hit(first.id, 100_000, DamageKind::Pure, true);
    stage.ticks(30);
    let seconds = CheatGameTime::new(12 * 60).expect("twelve minutes");
    stage.cheat(Cheat::SetGameTime { seconds });
    stage.ticks(60);
    let boss = stage
        .units()
        .into_iter()
        .find(|unit| unit.kind == UnitKind::Roshan)
        .expect("Roshan has respawned");
    stage.forget();
    stage.cheat(Cheat::Invulnerable { on: false });
    stage.set_hp(boss.id, boss.max_hp / 2);
    let film = fight_roshan(&mut stage, boss.id, 6);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Roshan.RevengeRoar") > 0,
        Expected::contract("Roshan's revenge roar is heard", true),
    );
    expect(
        film.drawn_whole("roshan_roar.vpcf") > 0,
        Expected::contract("roshan_roar waves draw whole when Roshan roars", true),
    );
}

fn slay_tormentor() -> (super::bodies::stage::Stage, super::bodies::stage::Film) {
    use dotaoss_proto::{Cheat, DamageKind};

    let (mut stage, cube) = beside_tormentor();
    stage.cheat(Cheat::Invulnerable { on: true });
    for _ in 0..30 {
        let alive = stage
            .units()
            .into_iter()
            .any(|unit| unit.id == cube.id && unit.hp > 0);
        if !alive {
            break;
        }
        stage.hit(cube.id, 50_000, DamageKind::Physical, true);
        stage.ticks(2);
    }
    let film = stage.film_ticks(60);
    stage.expect_heard(&[("Miniboss.Tormenter.Death", 1)]);
    (stage, film)
}

#[test]
fn the_tormentor_is_seen_to_fall_apart() {
    let (_stage, film) = slay_tormentor();
    expect(
        film.drawn_whole("miniboss_death") > 0,
        Expected::contract(
            "Tormentor falls apart with miniboss_death drawn whole",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-015a: Tormentor leaves no healing ground because the server never emits it"]
fn the_tormentor_leaves_ground_that_heals() {
    let (_stage, film) = slay_tormentor();
    expect(
        film.drawn_whole("seeds_of_serenity") > 0,
        Expected::contract(
            "Tormentor leaves healing ground seeds_of_serenity drawn whole",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-015b: Tormentor shield is not drawn whole around it"]
fn the_tormentor_wears_its_shield_while_it_is_heard_to_throw_back_what_hurts_it() {
    use dotaoss_proto::DamageKind;

    let (mut stage, cube) = beside_tormentor();
    stage.hit(cube.id, 400, DamageKind::Physical, true);
    let film = stage.film_ticks(20);
    stage.expect_heard(&[("Miniboss.Tormenter.Target", 1)]);
    expect(
        film.saw("miniboss_damage_reflect"),
        Expected::contract("reflected damage arcs back from the Tormentor", true),
    );
    expect(
        film.drawn_whole("miniboss_shield") > 0,
        Expected::contract("Tormentor's shield draws whole around it", true),
    );
}

#[test]
#[ignore = "red: GD-G21-020: wading through the river plays no water footsteps and draws no splashes"]
fn whoever_wades_through_the_river_splashes_and_is_heard_to() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, CheatGameTime, HeroId, Vec2};
    use gemdota_engine::api::Action;

    const MIDDLE: i32 = 9216;
    let map_pos = |[x, y]: [i32; 2]| Vec2::from_ints(x + MIDDLE, y + MIDDLE);
    let mut stage = Stage::on_map(HeroId::SVEN);
    stage.cheat(Cheat::StartGame);
    stage.cheat(Cheat::SetGameTime {
        seconds: CheatGameTime::new(150).expect("noon"),
    });
    stage.cheat(Cheat::Teleport {
        at: map_pos([-2100, 1750]),
    });
    stage.focus(map_pos([-1800, 1500]));
    stage.ticks(20);
    stage.forget();
    stage.order(Action::Move(map_pos([-1500, 1250])));
    let film = stage.film_ticks(75);
    stage.expect_aloud(0.05);
    let steps = stage.heard("Hero_Sven.Footsteps");
    let wades = stage.heard("Hero_Shared.WaterFootsteps");
    expect(
        steps >= 4,
        Expected::contract(
            "Sven takes at least four footsteps wading through the river",
            true,
        ),
    );
    let splashes = film.saw("water_splash");
    expect(
        (wades >= 4, splashes, wades, steps),
        Expected::contract(
            "wading footsteps trigger Hero_Shared.WaterFootsteps and draw water_splash",
            (true, true, wades, steps),
        ),
    );
}
