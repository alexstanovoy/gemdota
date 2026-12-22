//! The buildings the map places, each seen from where build 7029 was filmed and in every state its
//! pose tells. One recorded match goes through all of them.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec,
    attacks::{order, settle, setup, teleport},
};
use crate::{Client, Server, capture::cases::MID_CENTER};
use dotaoss_proto::{Cheat, EntityId, HeroId, Team, UnitView, Vec2, WorldView};
use gemdota2_engine::api::{Action, Input, Phase};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// The size the game was filmed at.
const VIEWPORT: [u32; 2] = [1920, 1080];
/// Ticks played before the one looked at.
const LEAD_TICKS: u32 = 4;
/// Longest wait for a hero to walk up to a Watcher and work it.
const MAX_WAIT_TICKS: u32 = 150;
/// How far from a Watcher a hero is put to work it.
const ARM_LENGTH: i32 = 150;
/// A second before the Shrines first wake, seven minutes past the horn.
const BEFORE_SHRINES_SECONDS: u32 = 419;
/// Longer than a second.
const SHRINES_WAKE_TICKS: u32 = 45;

/// When in the recorded match a building is seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildingMoment {
    BeforeHorn,
    /// After the horn, before anybody has come to one.
    Untouched,
    UntouchedAtNight,
    /// Each side has lit a Watcher.
    Lit,
    LitAtNight,
    /// Dire has put out the one of Radiant.
    PutOut,
    ShrinesReady,
}

impl BuildingMoment {
    const COUNT: usize = 7;
}

#[derive(Clone, Copy, Debug)]
pub struct BuildingStage {
    /// Also what the picture of the game is called.
    pub id: &'static str,
    /// Dota's name of the building it shows.
    pub unit: &'static str,
    /// Where that stands and what the camera looks at, in the coordinates of the map.
    stands: [i32; 2],
    looks: [i32; 2],
    pub moment: BuildingMoment,
}

const fn seen(
    id: &'static str,
    unit: &'static str,
    stands: [i32; 2],
    looks: [i32; 2],
    moment: BuildingMoment,
) -> BuildingStage {
    BuildingStage {
        id,
        unit,
        stands,
        looks,
        moment,
    }
}

const WATCHER: &str = "npc_dota_lantern";
const SHRINE: &str = "npc_dota_xp_fountain";
/// The Watcher Radiant lights and the one Dire does.
const WATCHERS: [[i32; 2]; 2] = [[2718, -657], [-3484, 34]];

/// A Watcher lit for a side, off the middle of the picture, where the game's cursor is.
const fn watcher(id: &'static str, side: usize, moment: BuildingMoment) -> BuildingStage {
    let [x, y] = WATCHERS[side];
    seen(id, WATCHER, [x, y], [x + 150, y + 70], moment)
}

/// Every building of the map that is drawn as a unit has a stage, but for those that differ by
/// their side or lane alone.
#[rustfmt::skip]
pub const BUILDING_STAGES: [BuildingStage; 21] = {
    use BuildingMoment::{BeforeHorn, Lit, LitAtNight, PutOut, ShrinesReady, Untouched, UntouchedAtNight};
    [
        seen("radiant_ancient", "npc_dota_goodguys_fort", [-5920, -5352], [-5700, -5050], Untouched),
        seen("dire_ancient", "npc_dota_badguys_fort", [5528, 5000], [5400, 4800], Untouched),
        seen("radiant_barracks_mid", "npc_dota_goodguys_melee_rax_mid", [-4672, -4552], [-4800, -4400], Untouched),
        // This picture of the Dire barracks also shows a filler. The stage asks for that one, because
        // the map sinks it into the ground and no other stage asks for one.
        seen("dire_barracks_mid", "npc_dota_badguys_fillers", [4894, 4370], [4450, 3950], Untouched),
        seen("tower_mid_45", "npc_dota_goodguys_tower1_mid", [-1234, -1232], [-1234, -1232], Untouched),
        seen("tower_top_90", "npc_dota_goodguys_tower1_top", [-6336, 1856], [-6336, 1856], Untouched),
        seen("tower_bot_30", "npc_dota_goodguys_tower1_bot", [4860, -6379], [4860, -6379], Untouched),
        seen("dire_tower_mid_45", "npc_dota_badguys_tower1_mid", [832, 848], [832, 848], Untouched),
        seen("dire_tower_bot_90", "npc_dota_badguys_tower1_bot", [6269, -2240], [6269, -2240], Untouched),
        seen("outpost_left", "npc_dota_watch_tower", [-4096, -448], [-4096, -448], Untouched),
        seen("gate_top", "npc_dota_unit_twin_gate", [-2829, 8463], [-2829, 8300], Untouched),
        seen("shrine_left", SHRINE, [-8088, 768], [-7950, 768], Untouched),
        seen("shrine_ready", SHRINE, [-8088, 768], [-7950, 768], ShrinesReady),
        watcher("watcher_before_horn", 0, BeforeHorn),
        watcher("watcher_ready", 0, Untouched),
        watcher("watcher_ready_night", 0, UntouchedAtNight),
        watcher("watcher_lit_radiant", 0, Lit),
        watcher("watcher_lit_radiant_night", 0, LitAtNight),
        watcher("watcher_lit_dire", 1, Lit),
        watcher("watcher_lit_dire_night", 1, LitAtNight),
        watcher("watcher_out", 0, PutOut),
    ]
};

struct BuildingRecording {
    replay: Vec<u8>,
    /// Of every [`BuildingMoment`].
    ticks: [u32; BuildingMoment::COUNT],
}

/// The recorded match, which has every building of the map.
#[must_use]
pub fn replay() -> &'static [u8] {
    &recording().replay
}

/// The match, recorded once per process.
fn recording() -> &'static BuildingRecording {
    static RECORDING: OnceLock<BuildingRecording> = OnceLock::new();
    RECORDING.get_or_init(record)
}

const fn on_map([x, y]: [i32; 2]) -> [i32; 2] {
    [x + MID_CENTER, y + MID_CENTER]
}

impl BuildingStage {
    /// Where its building stands in the simulation.
    #[must_use]
    pub const fn place(&self) -> [i32; 2] {
        on_map(self.stands)
    }

    /// The game's picture of it, below the directory of the reference set.
    #[must_use]
    pub fn picture(&self) -> PathBuf {
        PathBuf::from(self.id).with_extension("png")
    }

    #[must_use]
    pub fn spec(&self, pack: &Path) -> FrameSpec {
        let BuildingRecording { replay, ticks } = recording();
        let tick = ticks[self.moment as usize];
        FrameSpec {
            id: format!("building_{}", self.id),
            scene: CaptureScene::Playback { frames_per_tick: 1 },
            replay_path: None,
            replay_bytes: Some(replay.clone()),
            pack_dir: pack.to_path_buf(),
            tick,
            play_from_tick: Some(tick - LEAD_TICKS),
            fraction_q16: 0,
            perspective: CapturePerspective::Spectator,
            viewport: VIEWPORT,
            camera: CameraTarget::FocusPoint(on_map(self.looks)),
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: CaptureBatching::Indirect,
        }
    }
}

fn record() -> BuildingRecording {
    let path = env::temp_dir().join(format!("gemdota2_buildings_{}.drp", std::process::id()));
    if path.exists() {
        fs::remove_file(&path).expect("clear a stale recording of buildings");
    }
    let ticks = play(&path);
    let replay = fs::read(&path).expect("read the recording of buildings");
    fs::remove_file(&path).expect("remove the recording of buildings");
    BuildingRecording { replay, ticks }
}

fn play(path: &Path) -> [u32; BuildingMoment::COUNT] {
    let server = Server::match_cheats_recording(path.to_path_buf());
    let mut players = server.playing([HeroId::SHADOW_FIEND, HeroId::AXE]);
    let [radiant, dire] = &mut players;
    setup(radiant, Cheat::AllVision { on: true });
    by_day(radiant, dire);
    let before_horn = moment(radiant, dire);
    setup(radiant, Cheat::StartGame);
    setup(radiant, Cheat::CreepSpawning { on: false });
    by_day(radiant, dire);
    let untouched = moment(radiant, dire);
    let untouched_night = by_night(radiant, dire);
    work_watcher(
        radiant,
        dire,
        Team::Radiant,
        WATCHERS[0],
        Some(Team::Radiant),
    );
    work_watcher(radiant, dire, Team::Dire, WATCHERS[1], Some(Team::Dire));
    let lit = moment(radiant, dire);
    let lit_night = by_night(radiant, dire);
    work_watcher(radiant, dire, Team::Dire, WATCHERS[0], None);
    let put_out = moment(radiant, dire);
    let seconds = BEFORE_SHRINES_SECONDS;
    setup(radiant, Cheat::SetGameTime { seconds });
    by_day(radiant, dire);
    // No side is told of a Shrine out of its sight.
    for _ in 0..SHRINES_WAKE_TICKS {
        Client::step(radiant, dire);
    }
    let shrines_ready = moment(radiant, dire);
    settle(radiant, dire);
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    [
        before_horn,
        untouched,
        untouched_night,
        lit,
        lit_night,
        put_out,
        shrines_ready,
    ]
}

/// The tick to look at what has come to pass, with nothing changing in the ticks before it.
fn moment(radiant: &mut Client, dire: &mut Client) -> u32 {
    for _ in 0..=LEAD_TICKS {
        settle(radiant, dire);
    }
    radiant.frame().header().tick
}

/// The same by night. It is day again afterwards.
fn by_night(radiant: &mut Client, dire: &mut Client) -> u32 {
    setup(radiant, Cheat::TimeOfDay { night: true });
    let tick = moment(radiant, dire);
    by_day(radiant, dire);
    tick
}

fn by_day(radiant: &mut Client, dire: &mut Client) {
    setup(radiant, Cheat::TimeOfDay { night: false });
    settle(radiant, dire);
}

/// Sends the hero of `side` to a Watcher until that is lit for `wanted`, and home again.
fn work_watcher(
    radiant: &mut Client,
    dire: &mut Client,
    side: Team,
    stands: [i32; 2],
    wanted: Option<Team>,
) {
    let place = on_map(stands);
    let watcher = unit_at(radiant.frame().snapshot(), WATCHER, place).id;
    let hero = |view: &WorldView| {
        let mut heroes = view.units.iter().filter(|unit| unit.hero.is_some());
        let hero = heroes.find(|unit| unit.team == side);
        hero.expect("the hero of a side").pos
    };
    let home = hero(radiant.frame().snapshot());
    let send = |radiant: &mut Client, dire: &mut Client, action| {
        let player = if side == Team::Radiant { radiant } else { dire };
        order(player, action);
    };
    let near = teleport([place[0] - ARM_LENGTH, place[1]]);
    send(radiant, dire, Action::Setup(near));
    settle(radiant, dire);
    send(radiant, dire, Action::Follow(watcher));
    let goal = format!("a Watcher lit for {wanted:?} by {side:?}");
    until(radiant, dire, &goal, |view| {
        lit_for(view, watcher) == wanted
    });
    send(radiant, dire, Action::Setup(Cheat::Teleport { at: home }));
    settle(radiant, dire);
    send(radiant, dire, Action::Stop);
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

fn is_named(unit: &UnitView, name: &str) -> bool {
    unit.template.and_then(|template| template.key()) == Some(name)
}

fn unit_at<'a>(view: &'a WorldView, name: &str, place: [i32; 2]) -> &'a UnitView {
    let place = Vec2::from_ints(place[0], place[1]);
    let near = |unit: &&UnitView| {
        let apart = [(unit.pos.x, place.x), (unit.pos.y, place.y)];
        apart.iter().all(|(a, b)| a.raw.abs_diff(b.raw) >> 16 <= 1)
    };
    let mut named = view.units.iter().filter(|unit| is_named(unit, name));
    named.find(near).expect("a building where the map has it")
}

fn lit_for(view: &WorldView, watcher: EntityId) -> Option<Team> {
    view.unit(watcher).expect("a Watcher in sight").lit_for
}
