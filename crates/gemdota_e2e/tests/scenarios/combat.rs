//! Fights as a player sees them: blows that sweep, bolts that leap, links between units, traps on
//! the ground and what attacks carry, drawn from the assets of build 7029 on native Vulkan and in
//! headless Chromium WebGPU.
use super::{
    attack_projectiles::summary,
    change::{Area, Picture, beside, changes, expect_alike, of_file, of_pixels, rounded},
    deterministic_capture::{capture_out_dir, native_harness},
    pack_cache::ensure_dual_pack,
    viewer::Viewer,
};
mod known;
use gemdota_cooker::{HeroSelection, options_from_replay};
use gemdota_engine::api::UnitSample;
use gemdota_particles::CpIndex;
use gemdota_testkit::{
    Expected,
    capture::{
        CaptureBackend, CaptureScene, EffectSnapshot, FrameSpec, NativeHarness, ParityPolicy,
        WebHarness,
        combat::{COMBAT_STAGES, WALK_TICKS, WALKS_OFF, staged_heroes},
        compare_captures, save_comparison_artifacts, save_png,
        spells::{STAGE, SpellStage},
        world_actors::on_map,
    },
    expect, resolve_dota_dir,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// The pack of these stages. Each binding derives its particle RNG seed from its own causal
/// identity rather than its index in the pack, so adding or removing unrelated bindings leaves
/// every other stage bit-identical.
fn combat_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let told = std::thread::scope(|scope| {
            let stages = COMBAT_STAGES.iter().map(|stage| {
                let tell = || summary(stage.id, &stage.recording().replay);
                (stage.id, scope.spawn(tell))
            });
            let stages: Vec<_> = stages.collect();
            let told = stages.into_iter().map(|(id, told)| {
                let told = told.join();
                told.unwrap_or_else(|_| panic!("the match of {id} is played"))
            });
            told.collect::<Vec<_>>()
        });
        let mut stages = told.into_iter();
        let first = stages.next().expect("a stage");
        let mut options = options_from_replay(resolve_dota_dir(), &first);
        for stage in stages {
            options.extra_templates.extend(stage.templates);
            options.extra_items.extend(stage.items);
            options.extra_abilities.extend(stage.abilities);
        }
        let heroes: BTreeSet<_> = staged_heroes().into_iter().collect();
        options.heroes = HeroSelection::List(heroes.into_iter().collect());
        options.include_audio = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

/// A moment of a fight.
struct Shot {
    picture: Picture,
    effects: Vec<EffectSnapshot>,
    bodies: Vec<Body>,
}

/// The body of a unit.
struct Body {
    unit: String,
    /// The sequence of its model that it plays.
    plays: Option<String>,
    /// At how many percent of its own pace.
    pace: Option<u32>,
    /// The status effect it is painted by.
    paint: Option<String>,
}

impl Shot {
    /// The effects that grow from a system of this name.
    fn effects_of(&self, root: &str) -> impl Iterator<Item = &EffectSnapshot> {
        let file = format!("/{root}.vpcf");
        let effects = self.effects.iter();
        effects.filter(move |effect| effect.root.ends_with(&file))
    }

    fn ends(&self, root: &str) -> Vec<[[f32; 2]; 2]> {
        ends_of(&self.effects, root)
    }

    fn body_of(&self, unit: &str) -> Option<&Body> {
        self.bodies.iter().find(|body| body.unit == unit)
    }
}

/// Between which two places of the stage each effect of this name runs: control points 0 and 1.
fn ends_of(effects: &[EffectSnapshot], root: &str) -> Vec<[[f32; 2]; 2]> {
    let middle = on_map(STAGE).map(|along| along as f32);
    let file = format!("/{root}.vpcf");
    let own = effects.iter().filter(|effect| effect.root.ends_with(&file));
    let ends = own.map(|effect| {
        let [from, to, ..] = effect.points;
        [from, to].map(|point| [0, 1].map(|axis| point[axis] - middle[axis]))
    });
    ends.collect()
}

/// A stage that was watched once, from before the order to the last moment the game was filmed at.
struct Film {
    stage: &'static SpellStage,
    before: Shot,
    /// One for each moment.
    shots: Vec<Shot>,
}

/// Every stage, each watched once for all the tests that look at it.
fn films() -> &'static [Film] {
    static FILMS: OnceLock<Vec<Film>> = OnceLock::new();
    /// At a time. They hardly wait for the GPU.
    const TOGETHER: usize = 3;
    FILMS.get_or_init(|| {
        let native = native_harness();
        combat_pack_dir(native);
        let film_all = |stages: &'static [SpellStage]| {
            let _gpu = super::gpu_permit();
            stages.iter().map(|stage| film(native, stage)).collect()
        };
        std::thread::scope(|scope| {
            let parts = COMBAT_STAGES.chunks(COMBAT_STAGES.len().div_ceil(TOGETHER));
            let parts: Vec<_> = parts
                .map(|part| scope.spawn(move || film_all(part)))
                .collect();
            let films = parts
                .into_iter()
                .map(|part| -> Vec<Film> { part.join().expect("a part of the stages is watched") });
            films.flatten().collect()
        })
    })
}

fn film_of(id: &str) -> &'static Film {
    let mut films = films().iter();
    films.find(|film| film.stage.id == id).expect("a stage")
}

/// Saves each picture of it too, for whoever wants to look at them beside those of the game.
fn film(native: &NativeHarness, stage: &'static SpellStage) -> Film {
    let pack = combat_pack_dir(native);
    let before = stage.spec_before(pack);
    let mut viewer = Viewer::with_screen(native, &before, STAGE, before.viewport);
    viewer.seek(before.play_from_tick.expect("ticks before the order"));
    let mut take = |spec: &FrameSpec, picture: PathBuf| {
        viewer.film_to(spec, |_| {});
        let pixels = viewer.pixels(native);
        let effects = viewer.presenter.effect_snapshots();
        if let Some(out) = capture_out_dir() {
            save(&out.join("combat").join(picture), spec, &pixels, &effects);
        }
        Shot {
            picture: of_pixels(spec.viewport, &pixels),
            effects,
            bodies: bodies_of(&viewer),
        }
    };
    Film {
        stage,
        before: take(&before, before_of(stage)),
        shots: stage
            .filmed
            .iter()
            .map(|after| take(&stage.spec_after(*after, pack), stage.picture(*after)))
            .collect(),
    }
}

fn bodies_of(viewer: &Viewer) -> Vec<Body> {
    let paints = viewer.presenter.paints();
    let cast = viewer.presenter.client().cast();
    let frame = viewer.frame();
    let bodies = frame.units().map(|unit| {
        let seen = unit.observation();
        let name = seen.template.and_then(|template| template.key());
        Body {
            unit: name.unwrap_or_default().to_owned(),
            plays: cast.sequence(seen.id).map(str::to_owned),
            pace: cast
                .sequence_rate(seen.id)
                .map(|rate| rate.clip * 100 / rate.game),
            paint: paints.get(&unit.key()).map(|&effect| effect.to_owned()),
        }
    });
    bodies.collect()
}

fn before_of(stage: &SpellStage) -> PathBuf {
    Path::new(stage.id).join("00_before.png")
}

/// The picture, and what runs on it.
fn save(path: &Path, spec: &FrameSpec, pixels: &[u8], effects: &[EffectSnapshot]) {
    fs::create_dir_all(path.parent().expect("a directory")).expect("make a directory");
    let [width, height] = spec.viewport;
    save_png(path, width, height, pixels).expect("write a picture");
    let runs = effects.iter().map(|effect| {
        let draws = effect.draws.iter().filter(|draw| draw.count > 0);
        let draws = draws.map(|draw| format!("\n    {} {}", draw.system, draw.count));
        let points = effect.points.map(|point| point.map(f32::round));
        format!("{} {points:?}{}\n", effect.root, draws.collect::<String>())
    });
    fs::write(path.with_extension("txt"), runs.collect::<String>()).expect("write what runs");
}

/// Each stage that was filmed at each of its moments, in milliseconds after the order.
fn moments() -> impl Iterator<Item = (&'static SpellStage, u32)> {
    let stages = COMBAT_STAGES.iter();
    stages.flat_map(|stage| stage.filmed.iter().map(move |after| (stage, *after)))
}

/// The name of each picture and the place of its stage among those that were filmed.
fn taken() -> Vec<(String, usize)> {
    let mut stages = COMBAT_STAGES
        .iter()
        .filter(|stage| !stage.filmed.is_empty())
        .map(|stage| stage.id);
    let place: BTreeMap<_, _> = stages.by_ref().zip(0..).collect();
    let taken = moments().map(|(stage, after)| {
        let name = stage.picture(after).with_extension("");
        (name.to_string_lossy().into_owned(), place[stage.id])
    });
    taken.collect()
}

#[test]
fn a_fight_changes_as_much_of_the_picture_as_in_the_game_and_to_the_same_colour() {
    let films = || films().iter().filter(|film| !film.shots.is_empty());
    let shots = films().flat_map(|film| &film.shots);
    let pictures: Vec<_> = shots.map(|shot| shot.picture.clone()).collect();
    let stages: Vec<_> = films().map(|film| film.before.picture.clone()).collect();
    let ours = changes(&taken(), &pictures, &stages, known::AREAS);
    expect_alike(&ours, &known::of_the_game(), known::KNOWN);
}

/// Where the pictures of build 7029 are, if they are at hand.
fn game_pictures() -> Option<PathBuf> {
    env::var_os("GEMDOTA_FIGHT_PICTURES").map(PathBuf::from)
}

/// So that what is asked of ours is what is on the pictures.
#[test]
fn what_a_fight_changes_in_the_game_is_what_is_on_its_pictures() {
    let Some(at) = game_pictures() else {
        return;
    };
    let game = moments().map(|(stage, after)| of_file(&stage.picture_of_the_game(&at, after)));
    let stages = COMBAT_STAGES.iter().filter(|own| !own.filmed.is_empty());
    let stages = stages.map(|stage| of_file(&at.join(before_of(stage))));
    let measured = changes(
        &taken(),
        &game.collect::<Vec<_>>(),
        &stages.collect::<Vec<_>>(),
        known::AREAS,
    );
    expect(
        rounded(&measured),
        Expected::contract(
            "the numbers of the table are measured on the pictures of build 7029",
            known::of_the_game(),
        ),
    );
}

/// How far from the ground under a body its hand, its chest or its health bar may be drawn.
const ABOUT_A_BODY: f32 = 90.0;

fn is_near(one: [f32; 2], other: [f32; 2]) -> bool {
    (one[0] - other[0]).hypot(one[1] - other[1]) < ABOUT_A_BODY
}

/// Soulbind binds two enemies to one another. Who casts it has no part in it.
#[test]
fn a_link_runs_between_the_two_it_binds() {
    let links = [
        (
            "grimstroke_soul_chain",
            "grimstroke_soulchain",
            [[100.0, 150.0], [400.0, -150.0]],
        ),
        ("wisp_tether", "wisp_tether", [[-300.0, 0.0], [250.0, 60.0]]),
        (
            "pugna_life_drain",
            "pugna_life_drain",
            [[-300.0, 0.0], [250.0, 60.0]],
        ),
        (
            "razor_static_link",
            "razor_static_link",
            [[-250.0, 0.0], [200.0, 60.0]],
        ),
    ];
    let found = links.map(|(id, root, bound)| {
        let shots = film_of(id).shots.iter();
        let ends: Vec<_> = shots.map(|shot| shot.ends(root)).collect();
        let is_theirs = |[from, to]: [[f32; 2]; 2]| {
            let [one, other] = bound;
            is_near(from, one) && is_near(to, other) || is_near(from, other) && is_near(to, one)
        };
        let runs = ends
            .iter()
            .all(|ends| ends.len() == 1 && is_theirs(ends[0]));
        (id, runs, (!runs).then_some(ends))
    });
    expect(
        found.to_vec(),
        Expected::contract(
            "one link all the while, from one of them to the other",
            links.map(|(id, ..)| (id, true, None)).to_vec(),
        ),
    );
}

/// Plays a stage on for as many ticks as are asked for after it began, one frame a tick, and has a
/// `look` at each of them.
fn watch(id: &str, ticks: std::ops::Range<u32>, mut look: impl FnMut(&Viewer)) {
    let native = native_harness();
    let pack = combat_pack_dir(native);
    let stage = SpellStage::named(id);
    let recording = stage.recording();
    let spec_at = |tick| FrameSpec {
        scene: CaptureScene::Playback { frames_per_tick: 1 },
        ..stage.spec_at(&recording, tick, pack)
    };
    let _gpu = super::gpu_permit();
    let first = recording.began + ticks.start;
    let mut viewer = Viewer::of(native, &spec_at(first), STAGE);
    viewer.seek(first - 1);
    for tick in first..recording.began + ticks.end {
        viewer.film_to(&spec_at(tick), |_| {});
        look(&viewer);
    }
}

/// The systems by name that drew something at any time within so many ticks after it began.
fn seen_within(id: &str, ticks: u32) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    watch(id, 0..ticks, |viewer| {
        let effects = viewer.presenter.effect_snapshots().into_iter();
        let draws = effects.flat_map(|effect| effect.draws);
        let drawn = draws.filter(|draw| draw.count > 0);
        seen.extend(drawn.filter_map(|draw| {
            let name = draw.system.rsplit('/').next()?;
            Some(name.strip_suffix(".vpcf")?.to_owned())
        }));
    });
    seen
}

/// What a match does not tell of by itself, and the film shows at other moments than ours.
#[test]
fn what_comes_of_an_attack_or_a_trap_is_seen() {
    let shown = [
        // The missile of the orb goes up in flames on whom it hits.
        ("jakiro_liquid_fire", 60, "jakiro_liquid_fire_explosion"),
        // It leaps on from the first it strikes.
        ("item_mjollnir_chain", 40, "chain_lightning"),
        ("techies_land_mines_blast", 150, "techies_land_mine_explode"),
        // Health goes to an ally on a beam of its own.
        ("pugna_life_give", 60, "pugna_life_drain_beam_2b_give"),
    ];
    let found = shown.map(|(id, ticks, system)| {
        let seen = seen_within(id, ticks);
        let is_there = seen.contains(system);
        (id, is_there, (!is_there).then_some(seen))
    });
    expect(
        found.to_vec(),
        Expected::contract(
            "each is drawn",
            shown.map(|(id, ..)| (id, true, None)).to_vec(),
        ),
    );
}

/// Whom each bolt strikes one after another, but for the first: that one stands closer to whoever
/// attacks it.
const LEAPS_TO: [[f32; 2]; 3] = [[200.0, 200.0], [550.0, 120.0], [350.0, -150.0]];
/// The system of each bolt, and where it strikes first.
const BOLTS: [(&str, &str, [f32; 2]); 5] = [
    ("zuus_arc_lightning", "zuus_arc_lightning", [0.0, 0.0]),
    ("rubick_fade_bolt", "rubick_fade_bolt", [0.0, 0.0]),
    (
        "harpy_storm_chain_lightning",
        "harpy_chain_lightning",
        [0.0, 0.0],
    ),
    ("item_maelstrom_chain", "chain_lightning", [-90.0, 0.0]),
    ("item_mjollnir_chain", "chain_lightning", [-90.0, 0.0]),
];

/// The leaps of a bolt that were seen, by their place in the row, and every bolt that ends where it
/// begins.
fn leaps_of(id: &str, root: &str, first: [f32; 2]) -> (Vec<bool>, Vec<[[f32; 2]; 2]>) {
    // Three leaps a quarter of a second apart, and some time to cast it before them.
    const LONG_ENOUGH: u32 = 45;
    let mut ends = Vec::new();
    watch(id, 0..LONG_ENOUGH, |viewer| {
        let effects = viewer.presenter.effect_snapshots();
        ends.extend(ends_of(&effects, root));
    });
    let struck: Vec<_> = [first].into_iter().chain(LEAPS_TO).collect();
    let leaps = struck.windows(2).map(|pair| {
        let is_this = |[from, to]: &[[f32; 2]; 2]| is_near(*from, pair[0]) && is_near(*to, pair[1]);
        ends.iter().any(is_this)
    });
    let leaps = leaps.collect();
    ends.retain(|[from, to]| is_near(*from, *to));
    (leaps, ends)
}

/// Each leap sets out from where the one before it struck.
#[test]
fn a_bolt_leaps_from_one_it_struck_to_the_next() {
    let leaps = BOLTS.map(|(id, root, first)| (id, leaps_of(id, root, first)));
    expect(
        leaps,
        Expected::contract(
            "a bolt between every two that follow one another",
            BOLTS.map(|(id, ..)| (id, (vec![true; LEAPS_TO.len()], Vec::new()))),
        ),
    );
}

/// The second it strikes has one health left, and is gone from the match by the time the bolt gets
/// there. The next leap used to begin at the feet of whom it was for, and the one that killed was not
/// drawn at all.
#[test]
fn a_bolt_leaps_on_from_where_the_one_it_killed_stood() {
    let leaps = BOLTS.map(|(id, root, first)| {
        let id = format!("{id}_kill");
        let leaps = leaps_of(&id, root, first);
        (id, leaps)
    });
    expect(
        leaps,
        Expected::contract(
            "a bolt to the one that dies of it and another one on from there",
            BOLTS.map(|(id, ..)| {
                let id = format!("{id}_kill");
                (id, (vec![true; LEAPS_TO.len()], Vec::new()))
            }),
        ),
    );
}

/// It lies there from when it is laid until it is taken away, and nothing of it is there twice.
#[test]
fn a_trap_is_shown_once_for_as_long_as_it_waits() {
    // A Spark Wraith has one system for that of Arc Warden and one for that of his double.
    let traps: [(&str, &[&str]); 3] = [
        (
            "arc_warden_spark_wraith",
            &["arc_warden_wraith", "arc_warden_wraith_tempest"],
        ),
        ("techies_land_mines", &["techies_land_mine"]),
        ("templar_assassin_psionic_trap", &["templar_assassin_trap"]),
    ];
    let found = traps.map(|(id, roots)| {
        let shots = film_of(id).shots.iter();
        let shown = shots.map(|shot| {
            let own = || roots.iter().flat_map(|root| shot.effects_of(root));
            let drawn = own().flat_map(|effect| &effect.draws);
            (
                own().count(),
                drawn.map(|draw| draw.count).any(|count| count > 0),
            )
        });
        (id, shown.collect::<Vec<_>>())
    });
    let wanted = traps.map(|(id, _)| (id, vec![(1, true); film_of(id).shots.len()]));
    expect(
        found,
        Expected::contract("one of it at every moment it was looked at", wanted),
    );
}

/// What build 7029 lets hang on a unit: its ability, its name, how far in front of its host it is,
/// the system that is always with it and how far from the ground under it that system is.
const HANGING: [(&str, &str, f32, &str, RangeInclusive<f32>); 2] = [
    (
        "grimstroke_ink_creature",
        "npc_dota_grimstroke_ink_creature",
        130.0,
        "grimstroke_phantom_ambient",
        // On its `attach_hitloc`, which sways to and fro by this much as it runs on the spot.
        10.0..=100.0,
    ),
    (
        "weaver_the_swarm",
        "npc_dota_weaver_swarm",
        64.0,
        "weaver_swarm_debuff",
        0.0..=1.0,
    ),
];

/// One that hangs on a unit, at one moment.
#[derive(Clone, Copy, Debug)]
struct Hanging {
    host: [f32; 2],
    /// From the host to where it is drawn, along the way that one looks and to the left of it.
    ahead: [f32; 2],
    /// How far it looks past the way back to the host, in degrees.
    turned: f32,
    /// From where the match has it to where its host is.
    apart: f32,
    /// From where it is drawn to its own system.
    to_effect: f32,
}

impl Hanging {
    fn of(viewer: &Viewer, name: &str, root: &str) -> Self {
        let frame = viewer.frame();
        let named = |name: &str| {
            let mut units = frame.units();
            let is_it = |unit: &UnitSample<'_>| {
                let template = unit.observation().template;
                template.and_then(|template| template.key()) == Some(name)
            };
            units.find(is_it).expect("it is there")
        };
        let (host, own) = (named("npc_dota_hero_axe"), named(name));
        let place = |unit: &UnitSample<'_>| {
            let at = unit.position();
            [at.x.to_f32(), at.y.to_f32()]
        };
        let between = |from: [f32; 2], to: [f32; 2]| [to[0] - from[0], to[1] - from[1]];
        let far = |[x, y]: [f32; 2]| x.hypot(y);
        let turn = |unit: &UnitSample<'_>| f32::from(unit.transform().facing) / 65_536.0 * 360.0;
        let (sin, cos) = turn(&host).to_radians().sin_cos();
        let [x, y] = between(place(&host), place(&own));
        let effects = viewer.presenter.effect_snapshots();
        let system = format!("/{root}.vpcf");
        let system = effects.iter().find(|effect| effect.root.ends_with(&system));
        let [from_x, from_y, _] = system.expect("its own system").points[0];
        let [told_host, told] = [&host, &own].map(|unit| {
            let at = unit.observation().pos;
            [at.x.to_f32(), at.y.to_f32()]
        });
        Self {
            host: place(&host),
            ahead: [x * cos + y * sin, y * cos - x * sin],
            turned: (turn(&own) - turn(&host)).rem_euclid(360.0) - 180.0,
            apart: far(between(told_host, told)),
            to_effect: far(between(place(&own), [from_x, from_y])),
        }
    }
}

/// The match has a phantom or a beetle in the very place of its host and pushes the two apart, so
/// both were drawn inside of it and looked any way.
#[test]
fn what_hangs_on_a_unit_is_in_front_of_it_and_looks_back_while_it_stands_and_as_it_walks() {
    let found = HANGING.map(|(id, name, far, root, on)| {
        let walks_off = WALKS_OFF.iter().find(|(own, _)| *own == id);
        let (_, walks_off) = walks_off.expect("a stage that walks off");
        let mut shown = Vec::new();
        watch(id, walks_off - 10..walks_off + WALK_TICKS - 5, |viewer| {
            shown.push(Hanging::of(viewer, name, root));
        });
        let is_off = |own: &&Hanging| {
            let [ahead, aside] = own.ahead;
            let far = [ahead - far, aside, own.turned];
            far.into_iter().any(|by| by.abs() > 1.0) || !on.contains(&own.to_effect)
        };
        let off: Vec<_> = shown.iter().filter(is_off).collect();
        let [first, last] = [&shown[0], &shown[shown.len() - 1]].map(|own| own.host);
        let walked = (last[0] - first[0]).hypot(last[1] - first[1]);
        let is_pushed = shown.iter().any(|own| own.apart > 1.0);
        println!("{id}: its host walks {walked}, and off are {off:?}");
        (id, off.len(), walked > 150.0, is_pushed)
    });
    expect(
        found,
        Expected::contract(
            "at no moment is one off its place, though its host walks and the match pushes it away",
            HANGING.map(|(id, ..)| (id, 0, true, true)),
        ),
    );
}

/// The match has a phantom that holds on standing there, and its model has no sequence for one that
/// stands, so it hung there as stiff as it was modelled, with its arms by its sides. The game has it
/// run on the spot.
#[test]
fn a_phantom_that_holds_on_runs_on_the_spot_with_its_claws_out() {
    let mut on_its_way = None;
    watch("grimstroke_ink_creature", 6..7, |viewer| {
        let bodies = bodies_of(viewer);
        let phantom = bodies
            .iter()
            .find(|body| body.unit == "npc_dota_grimstroke_ink_creature")
            .expect("the phantom in flight");
        on_its_way = phantom.plays.clone();
    });
    let film = film_of("grimstroke_ink_creature");
    let holding: Vec<_> = film
        .shots
        .iter()
        .map(|shot| {
            let phantom = shot.body_of("npc_dota_grimstroke_ink_creature");
            let phantom = phantom.expect("the phantom");
            (phantom.plays.as_deref(), phantom.pace)
        })
        .collect();
    expect(
        (on_its_way.as_deref(), holding.as_slice()),
        Expected::contract(
            "what the client of build 7029 plays while flying and once it holds on, as fast as on its pictures",
            (Some("run"), &[(Some("attack_run"), Some(87)); 6][..]),
        ),
    );
}

/// The burn of a mine is seen as the smoke of Veil of Discord, but the item paints its victim too.
#[test]
fn whom_a_mine_burns_has_the_smoke_of_a_veil_and_is_not_painted() {
    let film = film_of("techies_land_mines_blast");
    let burnt = film.shots.iter().map(|shot| {
        let axe = shot.body_of("npc_dota_hero_axe").expect("whom it burns");
        let smoke = shot.effects_of("veil_of_discord_debuff").count();
        (axe.paint.as_deref(), smoke)
    });
    expect(
        burnt.collect::<Vec<_>>(),
        Expected::contract(
            "no status effect at all runs in the client of build 7029, and the smoke from 1.2 seconds on",
            vec![
                (None, 0),
                (None, 1),
                (None, 1),
                (None, 1),
                (None, 1),
                (None, 1),
            ],
        ),
    );
}

/// A sweep of Tidebringer has the shape of itself drawn in red by a system that only runs in the
/// particle editor.
#[test]
fn no_red_outline_of_a_sweep_lies_on_the_ground() {
    /// Bare ground that the outline ran across, by columns and rows of pixels.
    const GROUND: [std::ops::Range<usize>; 2] = [900..1080, 650..760];
    let native = native_harness();
    let stage = SpellStage::named("kunkka_tidebringer");
    let spec = stage.spec_after(400, combat_pack_dir(native));
    let frames = {
        let _gpu = super::gpu_permit();
        native.capture_batch(&[spec]).expect("capture the sweep")
    };
    let red = |rgba8: &[u8]| {
        let [columns, rows] = GROUND;
        let width = frames[0].meta.viewport[0] as usize;
        let places = rows.flat_map(|row| columns.clone().map(move |column| row * width + column));
        let is_red = |place: &usize| {
            let [red, green, blue] = [0, 1, 2].map(|channel| rgba8[place * 4 + channel]);
            red.saturating_sub(green.max(blue)) > 60
        };
        places.filter(is_red).count()
    };
    expect(
        red(&frames[0].rgba8),
        Expected::contract("as many red pixels as on the picture of build 7029", 0),
    );
}

/// The shots of a stage by the milliseconds after its order.
fn shots_at<const COUNT: usize>(id: &str, moments: [u32; COUNT]) -> [&'static Shot; COUNT] {
    let film = film_of(id);
    moments.map(|moment| {
        let place = film.stage.filmed.iter().position(|after| *after == moment);
        &film.shots[place.expect("it was filmed then")]
    })
}

/// The water of Tidebringer runs out along with a front that starts at Kunkka. It was at the end of
/// its way from the first moment on. On the pictures of build 7029 it is about where he stands at a
/// tenth of a second, and at three tenths the furthest of it is 1440 pixels across.
#[test]
fn the_water_of_a_sweep_runs_out_from_the_one_who_strikes() {
    /// Ground to the south, up to the edge of what is looked at.
    const SOUTH: Area = [[1000.0, 640.0], [1680.0, 760.0]];
    let before = &film_of("kunkka_tidebringer").before.picture;
    let reach = shots_at("kunkka_tidebringer", [400, 600]).map(|shot| {
        let squares = beside([before, &shot.picture], SOUTH);
        let lit = squares.filter(|(_, [before, after])| after[1] - before[1] > 4.0);
        lit.map(|(place, _)| place[0]).fold(0.0, f32::max)
    });
    println!("the furthest water is at {reach:?}");
    let [early, late] = reach;
    expect(
        [
            (1120.0..1280.0).contains(&early),
            (1380.0..1520.0).contains(&late),
        ],
        Expected::contract(
            "it is near him at first and halfway to the edge later",
            [true; 2],
        ),
    );
}

/// Ground to the south of a sweep where nobody stands and nothing moves by itself.
const BARE: Area = [[1200.0, 640.0], [1680.0, 760.0]];

/// The water adds to what is behind it, which it bends. It took that away and put a darker copy there.
#[test]
fn the_water_of_a_sweep_only_adds_light_to_the_ground() {
    /// Of 255: what no eye tells apart.
    const SAME: f32 = 3.0;
    let before = &film_of("kunkka_tidebringer").before.picture;
    let found = shots_at("kunkka_tidebringer", [400, 500, 600, 850]).map(|shot| {
        let squares = beside([before, &shot.picture], BARE);
        let by = squares
            .map(|(_, [before, after])| [0, 1, 2].map(|channel| after[channel] - before[channel]));
        let by: Vec<_> = by.collect();
        let darker = by.iter().flatten().filter(|by| **by < -SAME).count();
        let lit = by.iter().filter(|by| by[1] > SAME).count();
        println!("{darker} are darker and {lit} are lit");
        (darker, lit > 100)
    });
    expect(
        found,
        Expected::contract(
            "no channel of any square is darker, and from the second picture on there is water",
            [(0, false), (0, true), (0, true), (0, true)],
        ),
    );
}

/// Known to be too bright: 1.8 times the light of the film here, and 1.5 times over all of the sweep. It
/// is as much with other random numbers, and there are as many cards as in the game, of the same age.
#[test]
fn the_water_of_a_sweep_adds_no_more_than_twice_the_light_that_it_does_in_the_game() {
    /// Of 255 on average over the bare ground: how much more green there is on the film.
    const FILMED: [(u32, f32); 3] = [(500, 3.7), (600, 5.1), (850, 1.9)];
    let before = &film_of("kunkka_tidebringer").before.picture;
    let found = FILMED.map(|(moment, filmed)| {
        let [shot] = shots_at("kunkka_tidebringer", [moment]);
        let by = beside([before, &shot.picture], BARE);
        let by: Vec<_> = by
            .map(|(_, [before, after])| after[1] - before[1])
            .collect();
        let times = by.iter().sum::<f32>() / by.len() as f32 / filmed;
        println!("{moment}: {times} times the light of the film");
        (moment, (1.0..=2.0).contains(&times))
    });
    expect(
        found,
        Expected::contract(
            "as much light as on the picture of build 7029, or up to twice that",
            FILMED.map(|(moment, _)| (moment, true)),
        ),
    );
}

/// The phantom draws its ink out behind it. While it was hung on the wrong side of its victim, and
/// with the system at its feet, the ink lay under the victim.
#[test]
fn the_ink_of_a_phantom_lies_behind_it_and_not_under_its_victim() {
    /// About the two of them.
    const ABOUT: Area = [[980.0, 430.0], [1330.0, 650.0]];
    /// The phantom is 130 to the right of a victim who stands 60 to the right of the middle, and 100
    /// units are 80 pixels there.
    const PHANTOM: f32 = 960.0 + (60.0 + 130.0) * 0.8;
    let before = &film_of("grimstroke_ink_creature").before.picture;
    let found = shots_at("grimstroke_ink_creature", [2400, 3500]).map(|shot| {
        let squares = beside([before, &shot.picture], ABOUT);
        let black = squares.filter(|(_, [before, after])| {
            let was = before.iter().copied().fold(0.0, f32::max);
            let is = after.iter().copied().fold(0.0, f32::max);
            is < 50.0 && was - is > 50.0
        });
        let black: Vec<_> = black.map(|(place, _)| place[0]).collect();
        let middle = black.iter().sum::<f32>() / black.len() as f32;
        println!("{} are black, about {middle}", black.len());
        (black.len() > 20, middle - PHANTOM > 10.0)
    });
    expect(
        found,
        Expected::contract(
            "on the pictures of build 7029 it is 37 to 44 pixels behind the phantom",
            [(true, true); 2],
        ),
    );
}

/// A wave is a few thin strands from Dazzle to his friend. One of its ropes was drawn 200 units wide
/// where the game has it 6 at most, and the widest of the strands was not drawn at all.
#[test]
fn a_wave_that_mends_is_a_few_strands_and_not_a_sheet() {
    /// Between the two of them.
    const WAY: Area = [[800.0, 400.0], [896.0, 616.0]];
    /// Squares side by side in it.
    const COLUMNS: f32 = 12.0;
    let before = &film_of("dazzle_shadow_wave").before.picture;
    let [shot] = shots_at("dazzle_shadow_wave", [400]);
    let squares = beside([before, &shot.picture], WAY);
    let violet = squares.filter(|(_, [before, after])| after[2] - before[2] > 40.0);
    let tall = violet.count() as f32 / COLUMNS;
    let waves = shot.effects_of("dazzle_shadow_wave");
    let strands = waves.map(|wave| {
        let own = wave.draws.iter().filter(|draw| draw.system == wave.root);
        own.map(|draw| draw.count).sum::<u32>()
    });
    let strands: Vec<_> = strands.collect();
    println!("the wave is {tall} squares tall, of {strands:?} knots");
    expect(
        ((3.0..8.0).contains(&tall), strands),
        Expected::contract(
            "it is 6 squares tall on the picture of build 7029, and has 8 knots each time: from him \
             to himself, to his friend, and from his staff to his friend",
            (true, vec![8; 3]),
        ),
    );
}

/// The shell of a blast is a model whose particle is half opaque. Drawn as an opaque one it was a ball
/// of solid yellow.
#[test]
fn the_ground_shows_through_the_shell_of_a_blast_while_its_particle_is_not_opaque() {
    /// Paving under the lower right of the shell.
    const PAVING: Area = [[1080.0, 520.0], [1240.0, 720.0]];
    let before = &film_of("techies_land_mines_blast").before.picture;
    let [shot] = shots_at("techies_land_mines_blast", [1200]);
    let light = |colour: [f32; 3]| colour.iter().sum::<f32>();
    let squares: Vec<_> = beside([before, &shot.picture], PAVING)
        .map(|(place, colours)| (place, colours.map(light)))
        .collect();
    let pairs = squares
        .windows(2)
        .filter(|pair| pair[0].0[1] == pair[1].0[1]);
    // How much brighter one square is than the one beside it, on both pictures.
    let steps = pairs.map(|pair| [0, 1].map(|of| pair[1].1[of] - pair[0].1[of]));
    let [both, own] = steps.fold([0.0; 2], |[both, own], [was, is]| {
        [both + was * is, own + was * was]
    });
    let left = both / own;
    println!("{left} of the pattern of the ground is left");
    expect(
        left > 0.15,
        Expected::contract(
            "0.24 of it is on the picture of build 7029, 0.05 without",
            true,
        ),
    );
}

/// The particle tells the material of the shell how much of it is gone by now.
#[test]
fn the_shell_of_a_blast_has_worn_away_half_a_second_later() {
    /// Under the upper edge of the shell, with nobody in it.
    const TOP: Area = [[880.0, 320.0], [1280.0, 400.0]];
    let before = &film_of("techies_land_mines_blast").before.picture;
    let [shot] = shots_at("techies_land_mines_blast", [1800]);
    let yellow = |[red, _, blue]: [f32; 3]| red - blue;
    let more: Vec<_> = beside([before, &shot.picture], TOP)
        .map(|(_, [before, after])| yellow(after) - yellow(before))
        .collect();
    let more = more.iter().sum::<f32>() / more.len() as f32;
    println!("the top is more yellow by {more}");
    expect(
        more < 35.0,
        Expected::contract(
            "7 on the picture of build 7029, 63 while the shell is whole",
            true,
        ),
    );
}

/// Where a control point of the one effect of this name is at each tick that it runs.
fn points_of(id: &str, root: &str, index: usize, ticks: u32) -> Vec<[f32; 3]> {
    let index = CpIndex::new(index).expect("a control point");
    let mut seen = Vec::new();
    watch(id, 0..ticks, |viewer| {
        let effects = viewer.presenter.client().live_effects();
        let file = format!("/{root}.vpcf");
        let mut own = effects.filter(|effect| effect.tree.definition.path.ends_with(&file));
        seen.extend(own.next().map(|effect| effect.points[index].pos.to_array()));
    });
    seen
}

/// The client of build 7029 tells the shield of a Lotus Orb how far the corners of the box around
/// the model of its bearer are from each other, and it has the size of the body by that. In the file
/// of Sven's model that is 200.2.
#[test]
fn a_shield_is_told_how_large_the_body_is_that_it_covers() {
    let told = points_of("item_lotus_orb", "lotus_orb_shield", 4, 45);
    let is_his = told.iter().all(|told| *told == [200.0, 1.0, 200.0]);
    expect(
        (is_his, told.len() > 10, told.first()),
        Expected::contract("the same at every tick", (true, true, told.first())),
    );
}

/// What a link takes from one and gives to the other burns at the hands of both. Those are a set of
/// boxes of their own in the models of heroes. The one system that is left out is only a light.
#[test]
fn a_link_burns_at_the_hands_of_the_two_it_binds() {
    let mut seen = seen_within("razor_static_link", 45);
    seen.retain(|name| name.contains("_buff") || name.contains("_debuff"));
    let burning = [
        "razor_static_link_buff",
        "razor_static_link_buff_b",
        "razor_static_link_buff_c",
        "razor_static_link_debuff",
        "razor_static_link_debuff_a",
        "razor_static_link_debuff_b",
        "razor_static_link_debuff_c",
    ];
    let burning = BTreeSet::from(burning.map(str::to_owned));
    expect(
        seen,
        Expected::contract("all systems with particles to see", burning),
    );
}

/// The count over whom the pack hunts showed 0. Each of the pack leaves one mark, and Lycan is alone.
#[test]
fn a_mark_counts_how_many_of_it_there_are() {
    let mut told = points_of("lycan_pack_hunter", "lycan_pack_hunter_overhead", 2, 90);
    told.dedup();
    expect(
        told,
        Expected::contract(
            "the stacks of the modifier, in every component",
            vec![[1.0; 3]],
        ),
    );
}

/// The game destroys the glow of who curls up in the moment the shell is there. It hung on for most
/// of a second.
#[test]
fn the_glow_of_a_cast_that_the_game_takes_away_at_once_is_gone_once_it_is_over() {
    let shots = &film_of("pangolier_gyroshell").shots;
    let glows = shots.iter().take(2).map(|shot| {
        let own = shot.effects_of("pangolier_gyroshell_cast");
        let draws = own.flat_map(|effect| &effect.draws);
        draws.map(|draw| draw.count).sum::<u32>() > 0
    });
    expect(
        glows.collect::<Vec<_>>(),
        Expected::contract(
            "it is there 0.6 seconds after the order and not at 1.3, a tenth after the cast",
            vec![true, false],
        ),
    );
}

/// Adding unrelated heroes and bindings to a pack must not shift any existing effect's RNG seed or
/// rendered pixels.
#[test]
fn unrelated_bindings_do_not_change_a_fights_picture() {
    let native = native_harness();
    let stage = COMBAT_STAGES
        .iter()
        .find(|own| own.id == "zuus_arc_lightning")
        .expect("zuus_arc_lightning stage");
    let info = summary(stage.id, &stage.recording().replay);
    let mut base_opts = options_from_replay(resolve_dota_dir(), &info);
    base_opts.include_audio = false;
    base_opts.tier = native.asset_tier();

    let mut extra_opts = base_opts.clone();
    if let HeroSelection::List(ref mut heroes) = extra_opts.heroes {
        heroes.extend(
            [
                "npc_dota_hero_abyssal_underlord",
                "npc_dota_hero_invoker",
                "npc_dota_hero_warlock",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        heroes.sort();
        heroes.dedup();
    }

    let base_pack = ensure_dual_pack(&base_opts);
    let extra_pack = ensure_dual_pack(&extra_opts);
    let _gpu = super::gpu_permit();
    let base_frame = native
        .capture_batch(&[stage.spec_after(stage.listed(), &base_pack)])
        .expect("capture base fight");
    let extra_frame = native
        .capture_batch(&[stage.spec_after(stage.listed(), &extra_pack)])
        .expect("capture fight with extra bindings");
    expect(
        base_frame[0].rgba8 == extra_frame[0].rgba8,
        Expected::contract(
            "unrelated bindings ahead in the pack leave the rendered frame bit-identical",
            true,
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    /// The moment in the middle of each stage.
    fn specs(native: &NativeHarness) -> Vec<(&'static SpellStage, FrameSpec)> {
        let pack = combat_pack_dir(native);
        let filmed = COMBAT_STAGES.iter().filter(|own| !own.filmed.is_empty());
        let specs = filmed.map(|stage| (stage, stage.spec_after(stage.listed(), pack)));
        specs.collect()
    }

    #[test]
    fn fights_look_alike_on_native_vulkan_and_chromium_webgpu() {
        let native = native_harness();
        let (stages, specs): (Vec<&SpellStage>, Vec<_>) = specs(native).into_iter().unzip();
        let _gpu = super::super::gpu_permit();
        let ours = native.capture_batch(&specs).expect("capture the fights");
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web
            .capture_batch(&specs)
            .expect("capture the fights in the browser");
        let mut failures = Vec::new();
        for ((stage, native), web) in stages.into_iter().zip(&ours).zip(&web) {
            let compared = compare_captures(native, web, &ParityPolicy::native_vs_web());
            if let Some(out) = capture_out_dir() {
                save_comparison_artifacts(&out, stage.id, native, web, &compared)
                    .expect("write the comparison");
            }
            let told = compared.failures.iter();
            failures.extend(told.map(|why| format!("{}: {why}", stage.id)));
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

#[derive(Clone, Copy)]
enum CampAim {
    Nothing,
    Itself,
    Foe,
    Ahead(i32),
}

fn camp_stage(
    kind: &str,
) -> (
    super::bodies::stage::Stage,
    dotaoss_proto::EntityId,
    dotaoss_proto::Vec2,
) {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, Team, Vec2};

    let ck = dotaoss_core::hero_by_key("npc_dota_hero_chaos_knight").expect("Chaos Knight");
    let mut stage = Stage::alone(ck);
    stage.cheat(Cheat::AllVision { on: true });
    let middle = stage.own().pos;
    let away = middle + Vec2::from_ints(-700, -500);
    stage.cheat(Cheat::Teleport { at: away });
    stage.ticks(4);
    stage.focus(middle);
    let foe = stage.summon(dotaoss_proto::HeroId::AXE, true, [1000, 500]);
    stage.foe = Some(foe);
    stage.cheat(Cheat::LevelBots { count: 29 });
    stage.order(gemdota_engine::api::Action::Hold);
    let key = format!("npc_dota_neutral_{kind}");
    let creep = stage.summon_unit(&key, Team::Radiant, [700, 500]);
    stage.ticks(30);
    stage.forget();
    (stage, creep, middle)
}

fn cast_camp_spell(
    stage: &mut super::bodies::stage::Stage,
    creep: dotaoss_proto::EntityId,
    middle: dotaoss_proto::Vec2,
    ability: &str,
    aim: CampAim,
    ticks: usize,
) -> super::bodies::stage::Film {
    use dotaoss_proto::{Target, Vec2};

    let target = match aim {
        CampAim::Nothing => Target::None,
        CampAim::Itself => Target::Unit(creep),
        CampAim::Foe => Target::Unit(stage.foe().id),
        CampAim::Ahead(reach) => Target::Pos(middle + Vec2::from_ints(reach, 0)),
    };
    stage.cast_by(creep, ability, target);
    stage.film_ticks(ticks)
}

fn camp_seen_and_heard(
    [kind, ability]: [&str; 2],
    aim: CampAim,
    ticks: usize,
    [system, sound]: [&str; 2],
) -> (u32, usize) {
    let (mut stage, creep, middle) = camp_stage(kind);
    let film = cast_camp_spell(&mut stage, creep, middle, ability, aim, ticks);
    stage.expect_aloud(0.05);
    (film.drawn(system), stage.heard(sound))
}

fn run_ancient_creep(
    kind: dotaoss_core::NeutralKind,
) -> (super::bodies::stage::Stage, super::bodies::stage::Film) {
    use super::bodies::stage::{Film, Stage};
    use dotaoss_proto::{AbilitySlot, Aim, Cheat, DemoUnit, HeroId, Target};
    use gemdota_engine::api::Action;

    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [1000, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.order(Action::Hold);
    stage.select(foe);
    stage.order(Action::Hold);
    stage.select(own);
    stage.cheat(Cheat::DemoSpawnUnit {
        unit: DemoUnit::Neutral { id: kind.id() },
    });
    stage.ticks(20);
    let creep = stage
        .unit_by_key(kind.neutral().unit)
        .expect("spawned ancient creep");
    let foe_view = stage.foe();
    let slot = AbilitySlot::new(0).expect("first ability slot");
    let active = creep.abilities.first().filter(|ab| !ab.passive);
    let action = match active.map(|ab| ab.aim) {
        Some(Aim::Point) => Action::Cast(slot, Target::Pos(foe_view.pos)),
        Some(Aim::Unit) => Action::Cast(slot, Target::Unit(foe_view.id)),
        Some(Aim::Own) => Action::Cast(slot, Target::None),
        _ => Action::Attack(Target::Unit(foe_view.id)),
    };
    stage.forget();
    let mut film = Film::default();
    stage.select(creep.id);
    stage.order(action);
    stage.record_ticks(80, &mut film);
    stage.order(Action::Attack(Target::Unit(foe_view.id)));
    stage.record_ticks(80, &mut film);
    stage.select(own);
    (stage, film)
}

#[test]
fn a_hurricane_of_a_wildkin_is_seen_and_heard() {
    let (drawn, heard) = camp_seen_and_heard(
        ["enraged_wildkin", "enraged_wildkin_hurricane"],
        CampAim::Foe,
        30,
        [
            "wildkin_ripper_hurricane_cast",
            "n_creep_Wildkin.SummonTornado",
        ],
    );
    expect(
        (drawn > 0, heard),
        Expected::contract(
            "Wildkin Hurricane draws wind and plays its sound once",
            (true, 1),
        ),
    );
}

#[test]
fn a_shockwave_of_a_satyr_is_seen_and_heard() {
    let (drawn, heard) = camp_seen_and_heard(
        ["satyr_hellcaller", "satyr_hellcaller_shockwave"],
        CampAim::Ahead(300),
        40,
        ["satyr_hellcaller", "n_creep_SatyrHellcaller.Shockwave"],
    );
    expect(
        (drawn > 0, heard),
        Expected::contract(
            "Satyr Hellcaller Shockwave draws and sounds once",
            (true, 1),
        ),
    );
}

#[test]
fn a_purge_of_a_satyr_is_seen_and_heard() {
    let (drawn, heard) = camp_seen_and_heard(
        ["satyr_trickster", "satyr_trickster_purge"],
        CampAim::Foe,
        30,
        ["generic_purge", "n_creep_SatyrTrickster.Cast"],
    );
    expect(
        (drawn > 0, heard),
        Expected::contract("Satyr Trickster Purge draws and sounds once", (true, 1)),
    );
}

#[test]
fn a_heal_of_a_troll_priest_is_seen_and_heard() {
    let (drawn, heard) = camp_seen_and_heard(
        ["forest_troll_high_priest", "forest_troll_high_priest_heal"],
        CampAim::Itself,
        40,
        ["troll_heal", "n_creep_ForestTrollHighPriest.Heal"],
    );
    expect(
        (drawn > 0, heard),
        Expected::contract(
            "Hill Troll Priest Heal draws light and sounds once",
            (true, 1),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-011: Dark Troll Ensnare leaves no net drawn on its victim"]
fn a_net_of_a_troll_lies_on_whom_it_holds() {
    let (net, heard) = camp_seen_and_heard(
        ["dark_troll", "dark_troll_warlord_ensnare"],
        CampAim::Foe,
        45,
        ["dark_troll_ensnare", "n_creep_TrollWarlord.Ensnare"],
    );
    expect(heard, Expected::contract("Ensnare throw is heard once", 1));
    expect(
        net > 0,
        Expected::contract("dark_troll_ensnare draws on the netted victim", true),
    );
}

#[test]
#[ignore = "red: GD-G04-012: Giant Wolf Intimidate howl is not seen, only its debuff mark"]
fn a_howl_of_a_giant_wolf_rolls_out_from_it() {
    let (mut stage, creep, middle) = camp_stage("giant_wolf");
    let film = cast_camp_spell(
        &mut stage,
        creep,
        middle,
        "giant_wolf_intimidate",
        CampAim::Nothing,
        30,
    );
    expect(
        film.saw("wolf_intimidate_howl_cast_dmg_debuff"),
        Expected::contract("the damage debuff mark draws over the foe", true),
    );
    expect(
        film.saw("wolf_intimidate_howl_cast.vpcf"),
        Expected::contract("wolf_intimidate_howl_cast draws the howl wave", true),
    );
}

#[test]
#[ignore = "red: GD-G04-013: Ogre Frostmage frost armour is heard but not drawn"]
fn a_frost_armour_of_an_ogre_covers_its_bearer() {
    let (ice, heard) = camp_seen_and_heard(
        ["ogre_magi", "ogre_magi_frost_armor"],
        CampAim::Itself,
        45,
        ["ogre_magi_frost_armor", "n_creep_OgreMagi.FrostArmor"],
    );
    expect(
        heard,
        Expected::contract("Frost Armor cast sound is heard once", 1),
    );
    expect(
        ice > 0,
        Expected::contract("ogre_magi_frost_armor draws over its bearer", true),
    );
}

#[test]
#[ignore = "red: GD-G04-014: Ogre Bruiser smash lands unseen and unheard"]
fn a_smash_of_an_ogre_breaks_the_ground_and_is_heard() {
    use dotaoss_proto::Vec2;

    let (mut stage, creep, middle) = camp_stage("ogre_mauler");
    let whole = stage.foe().hp;
    let aim_pos = middle + Vec2::from_ints(250, 0);
    let film = cast_camp_spell(
        &mut stage,
        creep,
        middle,
        "ogre_bruiser_ogre_smash",
        CampAim::Ahead(250),
        100,
    );
    let lost = whole - stage.foe().hp;
    stage.expect_aloud(0.05);
    expect(
        (lost > 150, stage.heard("n_creep_OgreBruiser.Smash.Charge")),
        Expected::contract(
            "Ogre Smash winds up aloud and deals heavy damage",
            (true, 1),
        ),
    );
    let [ax, ay] = [aim_pos.x.to_f32(), aim_pos.y.to_f32()];
    let placed = film.points_of("ogre_bruiser_smash").iter().any(|pts| {
        (pts[0][0] - ax).hypot(pts[0][1] - ay) < 60.0 && (pts[1][0] - 300.0).abs() < 1.0
    });
    expect(
        (
            film.saw("ogre_bruiser_smash"),
            placed,
            stage.heard("n_creep_OgreBruiser.Smash.Stun") > 0,
        ),
        Expected::contract(
            "ogre_bruiser_smash draws at the aim spot with CP1 300 and Smash.Stun plays",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-015: Satyr Mindstealer mana burn is heard but draws no flare"]
fn a_mana_burn_of_a_satyr_flares_on_its_victim() {
    let (flare, heard) = camp_seen_and_heard(
        ["satyr_soulstealer", "satyr_soulstealer_mana_burn"],
        CampAim::Foe,
        30,
        ["generic_manaburn", "n_creep_SatyrSoulstealer.ManaBurn"],
    );
    expect(
        heard,
        Expected::contract("Mana Burn cast sound is heard once", 1),
    );
    expect(
        flare > 0,
        Expected::contract("generic_manaburn flares on the victim", true),
    );
}

#[test]
#[ignore = "red: GD-G04-016a: Dark Troll Summoner Raise Dead plays no cast or per-skeleton spawn sound"]
fn the_dead_that_a_troll_raises_are_heard() {
    let (mut stage, creep, middle) = camp_stage("dark_troll_warlord");
    let film = cast_camp_spell(
        &mut stage,
        creep,
        middle,
        "dark_troll_warlord_raise_dead",
        CampAim::Nothing,
        30,
    );
    let skeletons = stage
        .units()
        .into_iter()
        .filter(|unit| {
            unit.template
                .and_then(|template| template.key())
                .is_some_and(|key| key.contains("skeleton"))
        })
        .count();
    expect(
        (film.copies("skeleton_spawn") > 0, skeletons >= 2),
        Expected::contract(
            "Raise Dead summons skeletons with spawn effects",
            (true, true),
        ),
    );
    let call = stage.heard("n_creep_TrollWarlord.RaiseDead");
    let bones = stage.heard("n_creep_Skeleton.Spawn");
    expect(
        (call > 0, bones >= skeletons, call, bones, skeletons),
        Expected::contract(
            "RaiseDead plays and n_creep_Skeleton.Spawn plays once per raised skeleton",
            (true, true, call, bones, skeletons),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-016b: Wildkin Tornado plays no howl sound as it stands"]
fn a_tornado_of_a_wildkin_howls_as_it_stands() {
    let (wind, howl) = camp_seen_and_heard(
        ["wildkin", "enraged_wildkin_tornado"],
        CampAim::Ahead(250),
        40,
        ["tornado_ambient", "n_creep_Wildkin.Tornado"],
    );
    expect(wind > 0, Expected::contract("tornado_ambient draws", true));
    expect(
        howl,
        Expected::contract("Wildkin Tornado howl plays once", 1),
    );
}

#[test]
#[ignore = "red: GD-G04-017: Wildkin Tornado wears the golden shell of a Black King Bar"]
fn a_tornado_of_a_wildkin_wears_no_golden_shell() {
    let (shell, summoned) = camp_seen_and_heard(
        ["wildkin", "enraged_wildkin_tornado"],
        CampAim::Ahead(250),
        40,
        ["black_king_bar_avatar", "n_creep_Wildkin.SummonTornado"],
    );
    expect(
        summoned,
        Expected::contract("SummonTornado sound plays once", 1),
    );
    expect(
        shell,
        Expected::contract("the tornado draws no black_king_bar_avatar shell", 0),
    );
}

#[test]
fn black_dragon_breathes_fire() {
    let (stage, film) = run_ancient_creep(dotaoss_core::NeutralKind::BlackDragon);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("black_dragon_fireball"),
            stage.heard("n_black_dragon.Fireball.Cast") > 0,
        ),
        Expected::contract(
            "Black Dragon Fireball draws flames and plays its cast roar",
            (true, true),
        ),
    );
}

#[test]
fn ice_shaman_throws_its_bomb() {
    let (stage, film) = run_ancient_creep(dotaoss_core::NeutralKind::IceShaman);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("icefire_bomb"),
            film.saw("icefire_bomb_debuff"),
            stage.heard("n_creep_ice_shaman.IceBomb.Cast"),
            stage.heard("n_creep_ice_shaman.IceBomb.Target"),
        ),
        Expected::contract(
            "Ice Shaman throws its bomb with cast and target sounds and burning debuff",
            (true, true, 1, 1),
        ),
    );
}

#[test]
fn thunderhide_slams_the_ground() {
    let (stage, film) = run_ancient_creep(dotaoss_core::NeutralKind::BigThunderLizard);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("ursa_thunderclap"),
            stage.heard("n_creep_Thunderlizard_Big.Stomp") > 0,
        ),
        Expected::contract(
            "Thunderhide Slam draws its shockwave and plays Stomp",
            (true, true),
        ),
    );
}

#[test]
fn thunderhide_goes_into_a_frenzy() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{AbilitySlot, Cheat, DemoUnit, HeroId, Target};
    use gemdota_engine::api::Action;

    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [1000, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.order(Action::Hold);
    stage.select(foe);
    stage.order(Action::Hold);
    stage.select(own);
    let kind = dotaoss_core::NeutralKind::BigThunderLizard;
    stage.cheat(Cheat::DemoSpawnUnit {
        unit: DemoUnit::Neutral { id: kind.id() },
    });
    stage.ticks(20);
    let creep = stage
        .unit_by_key(kind.neutral().unit)
        .expect("spawned Thunderhide")
        .id;
    let second = AbilitySlot::new(1).expect("Frenzy slot");
    stage.forget();
    stage.select(creep);
    stage.order(Action::Cast(second, Target::Unit(creep)));
    let film = stage.film_ticks(32);
    stage.select(own);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("n_creep_Thunderlizard_Big.Roar") > 0,
            film.saw("thunder_lizard_frenzy"),
        ),
        Expected::contract("Thunderhide roars and glows with Frenzy", (true, true)),
    );
}

#[test]
fn golems_strike_and_are_heard() {
    for kind in [
        dotaoss_core::NeutralKind::GraniteGolem,
        dotaoss_core::NeutralKind::FrostbittenGolem,
    ] {
        let (stage, _) = run_ancient_creep(kind);
        stage.expect_aloud(0.05);
        expect(
            (
                stage.heard("n_creep_Melee.PreAttack") > 0,
                stage.heard("n_creep_Melee.Attack") > 0,
            ),
            Expected::contract("ancient golems swing and strike aloud", (true, true)),
        );
    }
}

#[test]
#[ignore = "red: GD-G24-029: Mud Golem boulder wind-up plays without its warning glow"]
fn the_weapon_of_a_creep_glows_while_it_winds_up_a_spell() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target, Team};

    let mut stage = Stage::alone(HeroId::SVEN);
    let golem = stage.summon_unit("npc_dota_neutral_mud_golem", Team::Radiant, [0, -150]);
    stage.ticks(20);
    stage.forget();
    let spot = stage.spot([450, -100]);
    stage.cast_by(golem, "mud_golem_hurl_big_boulder", Target::Pos(spot));
    let film = stage.film_ticks(18);
    stage.expect_heard(&[("n_creep_OgreBruiser.Smash.Charge", 1)]);
    expect(
        film.played(golem, "cast1_hurl_boulder_copy"),
        Expected::contract("Mud Golem plays its boulder wind-up animation", true),
    );
    expect(
        film.saw("bloodseeker_bloodrage.vpcf"),
        Expected::contract(
            "red warning glow draws at the golem's fist during wind-up",
            true,
        ),
    );
}

#[test]
fn creeps_of_small_camps_stand_and_die_with_their_own_cries() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId, Target, Team};

    let mut stage = Stage::alone(HeroId::SVEN);
    let creeps = [
        ("npc_dota_neutral_ghost", [350, 0]),
        ("npc_dota_neutral_fel_beast", [350, 150]),
        ("npc_dota_neutral_kobold", [450, -120]),
        ("npc_dota_neutral_harpy_storm", [500, 60]),
    ];
    let units: Vec<_> = creeps
        .into_iter()
        .map(|(key, at)| stage.summon_unit(key, Team::Neutral, at))
        .collect();
    let idle = stage.film_ticks(20);
    let silent_models: Vec<_> = units
        .iter()
        .filter(|&&id| idle.sequences_of(id).is_empty())
        .copied()
        .collect();
    expect(
        silent_models,
        Expected::contract(
            "every small-camp neutral plays an animation sequence",
            Vec::new(),
        ),
    );
    stage.forget();
    for unit in units {
        stage.cheat(Cheat::Destroy {
            target: Target::Unit(unit),
        });
    }
    stage.ticks(20);
    stage.expect_heard(&[("n_creep_ghost.Death", 1), ("n_creep_fellbeast.Death", 1)]);
}

#[test]
fn a_harpy_and_a_priest_cast_what_is_seen_and_heard() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target, Team};

    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [500, 0]);
    let harpy = stage.summon_unit("npc_dota_neutral_harpy_storm", Team::Radiant, [100, 150]);
    let priest = stage.summon_unit(
        "npc_dota_neutral_forest_troll_high_priest",
        Team::Radiant,
        [0, 250],
    );
    let axe = stage.foe().id;
    let own = stage.own().id;
    stage.ticks(20);
    stage.forget();
    stage.cast_by(harpy, "harpy_storm_chain_lightning", Target::Unit(axe));
    let lightning = stage.film_ticks(16);
    stage.cast_by(priest, "forest_troll_high_priest_heal", Target::Unit(own));
    let heal = stage.film_ticks(30);
    stage.expect_aloud(0.05);
    expect(
        (
            lightning.saw("harpy_chain_lightning_head.vpcf"),
            heal.saw("troll_heal.vpcf"),
            stage.heard("n_creep_HarpyStorm.ChainLighting") > 0,
            stage.heard("n_creep_ForestTrollHighPriest.Heal") > 0,
        ),
        Expected::contract(
            "Harpy Chain Lightning and Hill Troll Priest Heal draw and play their sounds",
            (true, true, true, true),
        ),
    );
}
