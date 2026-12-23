//! What stands in the world as a player sees it: how large units are and on which ground, the
//! trees a match fells and puts up, and what Alt lays over all of it, drawn from the assets of
//! build 7029 on native Vulkan and in headless Chromium WebGPU.
use super::{
    attack_projectiles::attack_pack_dir,
    deterministic_capture::{capture_out_dir, native_harness, playable_showcase_pack_dir},
};
use dotaoss_proto::Vec2;
use gemdota2_assets::dota_7029_constants::{
    CAMP_BOX_PARTICLE, SELECTION_SELECTED_RING_PARTICLE, TOWER_RANGE_PARTICLE, TREE_FALL_PARTICLE,
};
use gemdota2_engine::api::{Clock, Control, Input, Instant, Perspective, Tick};
use gemdota2_feed::Match;
use gemdota2_present::{HostEvent, Modifiers, Presenter};
use gemdota2_render::Batching;
use gemdota2_testkit::{
    Expected, Manual,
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

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().expect("manual clock")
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

/// Somebody who watches the recorded match on a screen.
struct Viewer {
    presenter: Presenter,
    nanos: u64,
    screen: wgpu::TextureView,
}

impl Viewer {
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
    const SCREEN: [u32; 2] = [640, 360];

    fn of(native: &NativeHarness, spec: &FrameSpec) -> Self {
        let replay = spec.replay_bytes.clone().expect("a recorded match");
        let session = Match::recording(replay, at(0), Perspective::Spectator);
        let mut presenter = Presenter::new(session.expect("open it"), at(0), Self::SCREEN);
        native
            .mount_pack_cached(presenter.client_mut(), at(0), &spec.pack_dir)
            .expect("mount the pack");
        let device = native.render_device();
        presenter
            .attach_render_device(device, Self::FORMAT, Self::SCREEN, Batching::Indirect)
            .expect("attach the device");
        presenter.hydrate_pack(at(0));
        let [width, height] = Self::SCREEN;
        let screen = native.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("screen"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Self {
            presenter,
            nanos: 0,
            screen: screen.create_view(&wgpu::TextureViewDescriptor::default()),
        }
    }

    fn hold_alt(&mut self) {
        let key = HostEvent::Key {
            code: "AltLeft",
            modifiers: Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            down: true,
            repeat: false,
        };
        self.presenter
            .on_event(at(self.nanos), key)
            .expect("hold Alt");
    }

    fn seek(&mut self, tick: u32) {
        let seek = Input::Transport(Control::Seek(Tick::new(tick)));
        self.presenter.input(at(self.nanos), seek).expect("seek");
        let [x, y] = on_map(TREE);
        self.presenter
            .focus_point(at(self.nanos), Vec2::from_ints(x, y));
    }

    /// Plays on up to `tick`. The match goes on with nothing drawn while its window is `covered`.
    fn play_to(&mut self, tick: u32, covered: bool) -> Seen {
        // Two frames for every tick, and as many more as it takes to begin.
        for _ in 0..200 {
            self.nanos += 16_666_667;
            let now = at(self.nanos);
            if covered {
                let client = self.presenter.client_mut();
                client.advance_frame(now).expect("play on unseen");
            } else {
                self.presenter.present(now, &self.screen).expect("present");
            }
            let frame = self.presenter.match_snapshot(now).frame;
            if frame.is_some_and(|frame| frame.header().tick >= tick) {
                return self.sees();
            }
        }
        panic!("tick {tick} is never played");
    }

    fn sees(&self) -> Seen {
        let places = |is_wanted: &dyn Fn(&str) -> bool| {
            let effects = self.presenter.client().live_effects();
            let wanted = effects.filter(|effect| is_wanted(&effect.tree.definition.path));
            let places = wanted.map(|effect| {
                let [x, y, _] = effect.missile_points()[0];
                [x as i32, y as i32]
            });
            let mut places: Vec<_> = places.collect();
            places.sort_unstable();
            places
        };
        let forest = self.presenter.shown_forest().expect("a drawn world");
        Seen {
            felled: forest.felled.len(),
            falls: places(&|path| path.starts_with(FALLS_OF_TREES)),
            rings: places(&|path| path == TOWER_RANGE_PARTICLE),
            boxes: places(&|path| path == CAMP_BOX_PARTICLE),
        }
    }
}

#[test]
fn a_match_taken_back_while_alt_is_held_has_its_trees_stand_and_fall_once_again() {
    let native = native_harness();
    let spec = WorldStage::named("tree_falling").spec(attack_pack_dir(native));
    let standing = spec.play_from_tick.expect("ticks before the fall");
    let _gpu = super::gpu_permit();
    let mut viewer = Viewer::of(native, &spec);
    viewer.seek(standing);
    viewer.hold_alt();
    let watch = |viewer: &mut Viewer| {
        viewer.seek(standing);
        [standing + 1, spec.tick].map(|tick| viewer.play_to(tick, false))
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
