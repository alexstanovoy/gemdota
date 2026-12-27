//! How large units stand on which ground, the trees between them, and what Alt lays over all of
//! it. One recorded match goes through every stage, each where build 7029 was filmed.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec, KeyStep,
    PointerGesture, PointerStep,
    attacks::{order, settle, setup, teleport},
};
use crate::{Client, Server, capture::cases::MID_CENTER};
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, Target, UnitActionPhase, Vec2, WorldView};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// Who puts trees up and who cuts them down, and the abilities they do it with.
const PROPHET: &str = "npc_dota_hero_furion";
const SPROUT: AbilitySlot = AbilitySlot::of::<0>();
const TIMBERSAW: &str = "npc_dota_hero_shredder";
const WHIRLING_DEATH: AbilitySlot = AbilitySlot::of::<0>();

/// Who throws acorns, and the ability.
const HOODWINK: &str = "npc_dota_hero_hoodwink";
const ACORN_SHOT: AbilitySlot = AbilitySlot::of::<0>();
const AXE: &str = "npc_dota_hero_axe";
/// Of the two clips a throw may be shown with only one hides the acorn farther away than a shader
/// counts. This many throws show both.
pub const THROWS: usize = 6;
/// Ticks into the windup of a throw, which lasts six.
const THROWING_TICKS: u32 = 3;

const VIEWPORT: [u32; 2] = [1920, 1080];
/// Ticks played before the one looked at.
const LEAD_TICKS: u32 = 4;
/// Longest wait for a tree to fall or to be put up.
const MAX_WAIT_TICKS: u32 = 90;
/// Ticks after a tree fell at which its pieces are in the air.
const FALLING_TICKS: u32 = 8;
/// Long enough for them to be gone.
const FALLEN_TICKS: u32 = 150;

/// Where a hero stands beside creeps, where one wades, and the tree that falls, in the coordinates
/// of the map.
const LANE: [i32; 2] = [-3900, -3500];
const RIVER: [i32; 2] = [-1800, 1500];
pub const TREE: [i32; 2] = [-1856, -896];
const PLANTED: [i32; 2] = [-1796, -1016];
/// The middle tower of Radiant.
const TOWER: [i32; 2] = [-1234, -1232];
/// The middle of the camp of neutrals called `neutralcamp_good_2`.
const CAMP: [i32; 2] = [4750, -3904];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Moment {
    /// The heroes and creeps have just come up.
    StandingAbout,
    TreeStanding,
    TreeFalling,
    TreeFelled,
    TreePlanted,
}

impl Moment {
    const COUNT: usize = 5;
}

/// What the camera looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    /// A place of the map.
    At([i32; 2]),
    /// Wherever the unit of this template stands.
    Unit(&'static str),
}

/// What the player does before the picture is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hands {
    Off,
    /// The unit in the middle of the picture was clicked this many pixels over its feet, and the
    /// pointer is elsewhere.
    Selecting(u32),
    OnAlt,
    /// Alt was held and let go of.
    OffAlt,
    /// Alt is held as the pointer leaves the window.
    OnAltAlone,
    /// Alt is held as the window loses its focus.
    Elsewhere,
}

#[derive(Clone, Copy, Debug)]
pub struct WorldStage {
    /// Also what the picture of the game is called.
    pub id: &'static str,
    looks: Look,
    moment: Moment,
    hands: Hands,
}

const fn stage(id: &'static str, looks: [i32; 2], moment: Moment, hands: Hands) -> WorldStage {
    WorldStage {
        id,
        looks: Look::At(looks),
        moment,
        hands,
    }
}

/// A unit selected, with its portrait and its ring.
const fn selected(id: &'static str, template: &'static str) -> WorldStage {
    selected_over(18, id, template)
}

const fn selected_over(pixels: u32, id: &'static str, template: &'static str) -> WorldStage {
    WorldStage {
        id,
        looks: Look::Unit(template),
        moment: Moment::StandingAbout,
        hands: Hands::Selecting(pixels),
    }
}

/// How far over the ground Puck hovers in the picture.
pub(super) const HOVERING: u32 = 40;

/// The heroes of [`PORTRAIT_STAGES`], each made to stand by itself: the first half for Radiant, the
/// others for Dire. With the two that players have they are as many as a match may have.
const PORTRAYED: [(&str, [i32; 2]); 8] = [
    ("npc_dota_hero_antimage", [LANE[0] - 300, LANE[1]]),
    ("npc_dota_hero_broodmother", [-4300, -4000]),
    ("npc_dota_hero_spirit_breaker", [-3300, -3000]),
    ("npc_dota_hero_snapfire", [-2900, -2600]),
    ("npc_dota_hero_wisp", [2100, 1500]),
    ("npc_dota_hero_pudge", RIVER),
    ("npc_dota_hero_puck", [2500, 1900]),
    ("npc_dota_hero_tiny", [3100, 2500]),
];

pub const PORTRAIT_STAGES: [WorldStage; 12] = [
    selected("portrait_antimage", PORTRAYED[0].0),
    selected("portrait_broodmother", PORTRAYED[1].0),
    selected("portrait_spirit_breaker", PORTRAYED[2].0),
    selected("portrait_snapfire", PORTRAYED[3].0),
    selected("portrait_wisp", PORTRAYED[4].0),
    selected("portrait_pudge", PORTRAYED[5].0),
    selected_over(HOVERING, "portrait_puck", PORTRAYED[6].0),
    selected("portrait_tiny", PORTRAYED[7].0),
    selected("portrait_creep_melee", "npc_dota_creep_goodguys_melee"),
    selected("portrait_creep_ranged", "npc_dota_creep_goodguys_ranged"),
    selected("portrait_tower", "npc_dota_goodguys_tower1_mid"),
    selected("portrait_dire_tower", "npc_dota_badguys_tower1_mid"),
];

pub const WORLD_STAGES: [WorldStage; 12] = [
    stage("hero_and_creeps", LANE, Moment::StandingAbout, Hands::Off),
    stage("hero_in_river", RIVER, Moment::StandingAbout, Hands::Off),
    stage("tree_standing", TREE, Moment::TreeStanding, Hands::Off),
    stage("tree_falling", TREE, Moment::TreeFalling, Hands::Off),
    stage("tree_felled", TREE, Moment::TreeFelled, Hands::Off),
    stage("tree_planted", TREE, Moment::TreePlanted, Hands::Off),
    stage("alt_tower", TOWER, Moment::TreeStanding, Hands::OnAlt),
    stage(
        "alt_tower_let_go",
        TOWER,
        Moment::TreeStanding,
        Hands::OffAlt,
    ),
    stage(
        "alt_tower_pointer_left",
        TOWER,
        Moment::TreeStanding,
        Hands::OnAltAlone,
    ),
    stage(
        "alt_tower_unfocused",
        TOWER,
        Moment::TreeStanding,
        Hands::Elsewhere,
    ),
    stage("alt_camp", CAMP, Moment::TreeStanding, Hands::OnAlt),
    stage("camp", CAMP, Moment::TreeStanding, Hands::Off),
];

/// A demo of a hero, some time after it was entered.
#[derive(Clone, Copy, Debug)]
pub struct DemoStage {
    /// Also what the picture of the game is called.
    pub id: &'static str,
    ticks: u32,
    /// How often the player clicked on whether creeps come.
    clicks: usize,
}

/// More than there are between two waves of creeps, half a minute apart.
const WAVE_TICKS: u32 = 32 * 30;

pub const DEMO_STAGES: [DemoStage; 3] = [
    DemoStage {
        id: "demo_entered",
        ticks: WAVE_TICKS,
        clicks: 0,
    },
    DemoStage {
        id: "demo_creeps_asked_for",
        ticks: LEAD_TICKS,
        clicks: 1,
    },
    DemoStage {
        id: "demo_creeps_sent_away",
        ticks: LEAD_TICKS,
        clicks: 2,
    },
];

impl DemoStage {
    /// Whether creeps come.
    pub const SWITCH: &'static str = "SpawnCreepsButton";

    #[must_use]
    pub fn spec(&self, pack: &Path) -> FrameSpec {
        let click = [
            (PointerGesture::Move, 16_000_000),
            (PointerGesture::Down, 16_000_000),
            (PointerGesture::Up, 500_000_000),
        ];
        let on_switch = |(gesture, settle_ns)| {
            PointerStep::panel_gesture(&["HudHeroDemoRoot", Self::SWITCH], gesture, settle_ns)
        };
        FrameSpec {
            id: format!("world_{}", self.id),
            scene: CaptureScene::HeroDemo {
                hero_id: HeroId::SHADOW_FIEND.0,
                steps: self.ticks,
            },
            replay_path: None,
            replay_bytes: None,
            pack_dir: pack.to_path_buf(),
            tick: 0,
            play_from_tick: None,
            fraction_q16: 0,
            perspective: CapturePerspective::Radiant,
            viewport: VIEWPORT,
            camera: CameraTarget::KeepInitial,
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: [click; 2][..self.clicks]
                .iter()
                .flatten()
                .copied()
                .map(on_switch)
                .collect(),
            batching: CaptureBatching::Indirect,
        }
    }
}

/// Clicks the unit in the middle of the picture, this many pixels over its feet, and points elsewhere.
pub(super) fn select_unit(pixels: u32) -> Vec<PointerStep> {
    let body = [VIEWPORT[0] / 2, VIEWPORT[1] / 2 - pixels];
    let nobody = [40, VIEWPORT[1] / 3];
    let gestures = [
        (body, PointerGesture::Move),
        (body, PointerGesture::Down),
        (body, PointerGesture::Up),
        (nobody, PointerGesture::Move),
    ];
    let steps = gestures.map(|(at, gesture)| PointerStep::pixel_gesture(at, gesture, 0));
    steps.to_vec()
}

struct WorldRecording {
    replay: Vec<u8>,
    /// Of every [`Moment`].
    ticks: [u32; Moment::COUNT],
    /// Where the first unit of each template stands while the heroes and creeps do.
    stands: BTreeMap<&'static str, [i32; 2]>,
}

/// The recorded match.
#[must_use]
pub fn replay() -> &'static [u8] {
    &recording().replay
}

/// The heroes of both matches, by the keys their packs are asked for.
#[must_use]
pub fn staged_heroes() -> Vec<String> {
    let portrayed = PORTRAYED.iter().map(|&(hero, _)| hero);
    let players = [PROPHET, TIMBERSAW, HOODWINK, AXE];
    let heroes = players.into_iter().chain(portrayed);
    heroes.map(str::to_owned).collect()
}

/// The match, recorded once per process.
fn recording() -> &'static WorldRecording {
    static RECORDING: OnceLock<WorldRecording> = OnceLock::new();
    RECORDING.get_or_init(record)
}

/// Where a place of the map is in the simulation.
#[must_use]
pub const fn on_map([x, y]: [i32; 2]) -> [i32; 2] {
    [x + MID_CENTER, y + MID_CENTER]
}

impl WorldStage {
    /// The stage with this name.
    #[must_use]
    pub fn named(id: &str) -> &'static Self {
        let stage = WORLD_STAGES.iter().find(|stage| stage.id == id);
        stage.expect("a known stage")
    }

    #[must_use]
    pub fn picture(&self) -> PathBuf {
        PathBuf::from(self.id).with_extension("png")
    }

    #[must_use]
    pub fn spec(&self, pack: &Path) -> FrameSpec {
        let WorldRecording {
            replay,
            ticks,
            stands,
        } = recording();
        let looks = match self.looks {
            Look::At(place) => on_map(place),
            Look::Unit(template) => stands[template],
        };
        let tick = ticks[self.moment as usize];
        let lead = match self.moment {
            Moment::TreeFalling => FALLING_TICKS + LEAD_TICKS,
            _ => LEAD_TICKS,
        };
        let alt = |step: KeyStep| KeyStep {
            alt: step.down,
            ..step
        };
        let press = alt(KeyStep::down("AltLeft", 0));
        let key_steps = match self.hands {
            Hands::Off | Hands::Selecting(_) => Vec::new(),
            Hands::OnAlt | Hands::OnAltAlone | Hands::Elsewhere => vec![press],
            Hands::OffAlt => vec![press, alt(KeyStep::up("AltLeft", 0))],
        };
        let point = |pixel, gesture| PointerStep::pixel_gesture(pixel, gesture, 0);
        let pointer_steps = match self.hands {
            Hands::OnAltAlone => vec![point([0, 0], PointerGesture::Lost)],
            Hands::Elsewhere => vec![point([0, 0], PointerGesture::FocusLost)],
            Hands::Selecting(pixels) => select_unit(pixels),
            _ => Vec::new(),
        };
        FrameSpec {
            id: format!("world_{}", self.id),
            scene: CaptureScene::Playback { frames_per_tick: 1 },
            replay_path: None,
            replay_bytes: Some(replay.clone()),
            pack_dir: pack.to_path_buf(),
            tick,
            play_from_tick: Some(tick - lead),
            fraction_q16: 0,
            perspective: CapturePerspective::Spectator,
            viewport: VIEWPORT,
            camera: CameraTarget::FocusPoint(looks),
            zoom_steps: 0,
            key_steps,
            pointer_steps,
            batching: CaptureBatching::Indirect,
        }
    }
}

fn record() -> WorldRecording {
    let scratch = Scratch::new("world_actors");
    let path = scratch.join("match.drp");
    let (ticks, stands) = play(&path);
    let replay = fs::read(&path).expect("read the recording of the world");
    WorldRecording {
        replay,
        ticks,
        stands,
    }
}

fn play(path: &Path) -> ([u32; Moment::COUNT], BTreeMap<&'static str, [i32; 2]>) {
    let server = Server::match_cheats_recording(path.to_path_buf());
    let mut players = server.playing([hero(PROPHET), hero(TIMBERSAW)]);
    let [radiant, dire] = &mut players;
    setup(radiant, Cheat::AllVision { on: true });
    setup(radiant, Cheat::StartGame);
    setup(radiant, Cheat::CreepSpawning { on: false });
    setup(radiant, Cheat::TimeOfDay { night: false });
    settle(radiant, dire);
    for player in [&mut *radiant, &mut *dire] {
        setup(player, Cheat::Levels { count: 5 });
    }
    settle(radiant, dire);
    order(radiant, Action::Learn(SPROUT));
    order(dire, Action::Learn(WHIRLING_DEATH));

    let place = |[x, y]: [i32; 2]| {
        let [x, y] = on_map([x, y]);
        Vec2::from_ints(x, y)
    };
    for (index, (key, at)) in PORTRAYED.into_iter().enumerate() {
        let created = Cheat::CreateHero {
            hero: hero(key),
            enemy: index >= PORTRAYED.len() / 2,
            at: place(at),
        };
        setup(radiant, created);
    }
    // Spawn the lane wave on the flat mid lane rather than straddling the 128/136 side curb.
    let creeps = Cheat::CreateCreeps {
        enemy: false,
        at: place([LANE[0] + 60, LANE[1] - 60]),
    };
    setup(radiant, creeps);
    settle(radiant, dire);
    let standing_about = radiant.frame().header().tick;
    let stands = stands(radiant.frame().snapshot());

    setup(dire, teleport(on_map([TREE[0], TREE[1] - 150])));
    let standing = moment(radiant, dire);
    order(dire, Action::Cast(WHIRLING_DEATH, Target::None));
    until(radiant, dire, "a tree felled", |view| {
        !view.felled_trees.is_empty()
    });
    let fell = radiant.frame().header().tick;
    for _ in 0..FALLEN_TICKS {
        Client::step(radiant, dire);
    }
    let felled = moment(radiant, dire);
    setup(
        radiant,
        teleport(on_map([PLANTED[0] - 400, PLANTED[1] - 200])),
    );
    settle(radiant, dire);
    order(radiant, Action::Cast(SPROUT, Target::Pos(place(PLANTED))));
    until(radiant, dire, "a tree planted", |view| {
        !view.planted_trees.is_empty()
    });
    let planted = moment(radiant, dire);
    settle(radiant, dire);
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    let ticks = [
        standing_about,
        standing,
        fell + FALLING_TICKS,
        felled,
        planted,
    ];
    (ticks, stands)
}

/// Where the first unit of each portrayed template stands.
fn stands(view: &WorldView) -> BTreeMap<&'static str, [i32; 2]> {
    let looks = PORTRAIT_STAGES
        .iter()
        .filter_map(|stage| match stage.looks {
            Look::Unit(template) => Some(template),
            Look::At(_) => None,
        });
    let find = |template| {
        let mut units = view.units.iter();
        let unit = units.find(|unit| unit.template.and_then(|own| own.key()) == Some(template));
        let unit = unit.unwrap_or_else(|| panic!("{template} on the stage"));
        (template, [unit.pos.x.to_int(), unit.pos.y.to_int()])
    };
    looks.map(find).collect()
}

struct Throws {
    replay: Vec<u8>,
    ticks: [u32; THROWS],
}

/// A picture of each throw of a match, with the acorn still in the hand.
#[must_use]
pub fn throws(pack: &Path) -> [FrameSpec; THROWS] {
    static THROWN: OnceLock<Throws> = OnceLock::new();
    let Throws { replay, ticks } = THROWN.get_or_init(record_throws);
    let mut throws = 0..;
    ticks.map(|tick| FrameSpec {
        id: format!("world_throw_{}", throws.next().unwrap_or(0)),
        scene: CaptureScene::Playback { frames_per_tick: 1 },
        replay_path: None,
        replay_bytes: Some(replay.clone()),
        pack_dir: pack.to_path_buf(),
        tick,
        play_from_tick: Some(tick - THROWING_TICKS - LEAD_TICKS),
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport: VIEWPORT,
        camera: CameraTarget::FocusPoint(on_map(LANE)),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    })
}

fn record_throws() -> Throws {
    let scratch = Scratch::new("world_throws");
    let path = scratch.join("match.drp");
    let ticks = play_throws(&path);
    let replay = fs::read(&path).expect("read the recording of the throws");
    Throws { replay, ticks }
}

/// The recording is whole once the server is gone.
fn play_throws(path: &Path) -> [u32; THROWS] {
    let server = Server::solo_cheats_recording(path.to_path_buf());
    let mut players = server.playing([hero(HOODWINK), hero(AXE)]);
    let [radiant, dire] = &mut players;
    setup(radiant, Cheat::StartGame);
    setup(radiant, Cheat::AllVision { on: true });
    setup(radiant, Cheat::CreepSpawning { on: false });
    setup(radiant, Cheat::Levels { count: 5 });
    settle(radiant, dire);
    order(radiant, Action::Learn(ACORN_SHOT));
    setup(radiant, teleport(on_map([LANE[0] - 200, LANE[1]])));
    setup(dire, teleport(on_map([LANE[0] + 200, LANE[1]])));
    settle(radiant, dire);
    let find = |view: &WorldView, key: &str| {
        let hero = Some(hero(key));
        let mut units = view.units.iter();
        let unit = units.find(|unit| unit.hero == hero).expect("a player");
        (unit.id, unit.action_phase)
    };
    let is_throwing = |view: &WorldView| {
        let (_, action) = find(view, HOODWINK);
        action.is_some_and(|action| action.phase == UnitActionPhase::CastPoint)
    };
    let mut throw = || {
        setup(radiant, Cheat::Refresh);
        settle(radiant, dire);
        let (target, _) = find(radiant.frame().snapshot(), AXE);
        order(radiant, Action::Cast(ACORN_SHOT, Target::Unit(target)));
        until(radiant, dire, "an acorn thrown", is_throwing);
        let tick = radiant.frame().header().tick;
        order(dire, Action::Stop);
        until(radiant, dire, "an empty hand", |view| !is_throwing(view));
        settle(radiant, dire);
        settle(radiant, dire);
        tick + THROWING_TICKS
    };
    let ticks = [(); THROWS].map(|()| throw());
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    ticks
}

pub(super) fn hero(key: &str) -> HeroId {
    dotaoss_core::hero_by_key(key).expect("a stock hero")
}

/// The tick to look at what has come to pass, with nothing changing in the ticks before it.
fn moment(radiant: &mut Client, dire: &mut Client) -> u32 {
    for _ in 0..=LEAD_TICKS {
        settle(radiant, dire);
    }
    radiant.frame().header().tick
}

fn until(radiant: &mut Client, dire: &mut Client, goal: &str, done: impl Fn(&WorldView) -> bool) {
    for _ in 0..MAX_WAIT_TICKS {
        if done(radiant.frame().snapshot()) {
            return;
        }
        Client::step(radiant, dire);
    }
    panic!("{goal} never came to be");
}
