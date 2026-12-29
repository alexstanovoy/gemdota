//! What goes on between two snapshots or for a while after one: the fog that closes in as night
//! falls, a walk recorded on every other tick only, and what moves behind a portrait. One recorded
//! match goes through all of it, each where build 7029 was filmed.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec,
    attacks::{order, settle, setup, teleport},
    world_actors::{HOVERING, hero, on_map, select_unit},
};
use crate::{Client, Server};
use dotaoss_proto::{
    Cheat, EventKind, Fixed, FullRecord, ReplayRecord, ServerMsg, SkippedTick, UnitView, Vec2,
    WorldView,
};
use dotaoss_replay::{reader::ReplayPlayer, writer::ReplayWriter};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use std::{fs, io::Cursor, path::Path, sync::OnceLock};

const ENIGMA: &str = "npc_dota_hero_enigma";
const BANE: &str = "npc_dota_hero_bane";
const PUCK: &str = "npc_dota_hero_puck";

const VIEWPORT: [u32; 2] = [1920, 1080];
/// Where the hero of Radiant stands alone in the river as night falls, and where the others stay, in
/// the coordinates of the map.
pub const RIVER: [i32; 2] = [-1800, 1500];
const BANE_STANDS: [i32; 2] = [2500, 1900];
const PUCK_STANDS: [i32; 2] = [3100, 2500];
/// Where the hero walks to from the river, and where it is put in an instant.
const WALK: [i32; 2] = [-1000, 1500];
const PUT: [i32; 2] = [-1800, 1900];
/// Ticks that take longer than any fog to turn.
const SETTLED_TICKS: u32 = 15;
/// Ticks after which a walking hero has turned and goes at its full speed.
const PACE_TICKS: u32 = 20;
/// Ticks played before the ones looked at.
const LEAD_TICKS: u32 = 4;
const MAX_WAIT_TICKS: u32 = 90;
/// Both textures behind a portrait lie as before after 20 seconds.
const BACKDROP_TURN_TICKS: u32 = 20 * TICKS_PER_SECOND;
const TICKS_PER_SECOND: u32 = 30;

/// How many of the parts a tick is made of here.
pub const PARTS: u32 = 16;

struct Recording {
    replay: Vec<u8>,
    /// The first ticks of a night and of a day.
    dusk: u32,
    dawn: u32,
    walking: u32,
    /// The hero is somewhere else on this one.
    put: u32,
    /// Everybody stands still from here on, for as long as a backdrop takes to repeat itself.
    still: u32,
    /// The tick the game clock of the match counts from.
    horn: i64,
    stands: [[i32; 2]; 3],
}

/// Whose portrait is looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Portrayed {
    Enigma,
    Bane,
    Puck,
}

/// When and through whose eyes the match is looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// This many parts of a tick after night fell on Radiant's hero, or day broke, and before if
    /// negative.
    Dusk(i32),
    Dawn(i32),
    /// The same tick as [`Self::Dusk`], but nobody saw the ones before it.
    DuskSoughtOut(i32),
    /// This many parts of a tick into a walk of which every other tick was recorded.
    Walk(i32),
    /// The same with a camera that stays with the hero.
    WalkFollowed(i32),
    /// This many parts after the last recorded tick before the hero was put somewhere else.
    Put(i32),
}

/// The whole match, as its server recorded it.
#[must_use]
pub fn replay() -> &'static [u8] {
    &recording().replay
}

/// The match with every other tick left out.
fn strided() -> &'static [u8] {
    static STRIDED: OnceLock<Vec<u8>> = OnceLock::new();
    STRIDED.get_or_init(|| {
        let recording = recording();
        // The hero is put somewhere else on a tick that is left out.
        let left_out = recording.put % 2;
        leave_out(&recording.replay, |tick| tick % 2 == left_out)
    })
}

/// A recording without the snapshots of some ticks. What happened on them goes with the next one, as
/// in the recordings made from those of the game.
#[must_use]
pub fn leave_out(replay: &[u8], is_left_out: impl Fn(u32) -> bool) -> Vec<u8> {
    let mut skipped = Vec::new();
    let mut has_begun = false;
    rewrite(replay, |mut full| {
        let tick = full.tick;
        if has_begun && is_left_out(tick.index()) {
            let events = std::mem::take(&mut full.events);
            skipped.push(SkippedTick { tick, events });
            return None;
        }
        has_begun = true;
        full.view.skipped_ticks.append(&mut skipped);
        Some(full)
    })
}

/// A recording of a match that was watched from some tick on.
#[must_use]
pub fn begin_at(replay: &[u8], first: u32) -> Vec<u8> {
    rewrite(replay, |full| (full.tick.index() >= first).then_some(full))
}

/// A recording with what is made of each of its snapshots.
fn rewrite<S>(replay: &[u8], mut remake: S) -> Vec<u8>
where
    S: FnMut(Box<FullRecord>) -> Option<Box<FullRecord>>,
{
    let mut player = ReplayPlayer::from_reader(Cursor::new(replay.to_vec()));
    let mut writer = ReplayWriter::buffered(None, true).expect("write in memory");
    while !player.finished() {
        for record in player.read_through(u32::MAX) {
            match record {
                ReplayRecord::Msg(ServerMsg::Spectate(full)) => {
                    if let Some(full) = remake(full) {
                        writer.record(&ReplayRecord::Msg(ServerMsg::Spectate(full)));
                    }
                }
                other => writer.record(&other),
            }
        }
        assert!(player.error().is_none(), "the recording is whole");
    }
    let (_, buffers) = writer.finish_buffered();
    buffers.expect("a recording in memory").replay
}

fn recording() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(|| {
        let scratch = Scratch::new("transitions");
        let path = scratch.join("match.drp");
        let mut recording = play(&path);
        recording.replay = fs::read(&path).expect("read the recording");
        recording
    })
}

/// The first tick after `tick` that a strided recording has kept.
fn kept(recording: &Recording, tick: u32) -> u32 {
    tick + u32::from(tick % 2 == recording.put % 2)
}

impl Moment {
    #[must_use]
    pub fn spec(self, id: &str, pack: &Path) -> FrameSpec {
        let recording = recording();
        let (from, parts) = match self {
            Self::Dusk(parts) | Self::DuskSoughtOut(parts) => (recording.dusk, parts),
            Self::Dawn(parts) => (recording.dawn, parts),
            Self::Walk(parts) | Self::WalkFollowed(parts) => {
                (kept(recording, recording.walking), parts)
            }
            Self::Put(parts) => (recording.put - 1, parts),
        };
        let parts = i64::from(from) * i64::from(PARTS) + i64::from(parts);
        let tick = u32::try_from(parts / i64::from(PARTS)).expect("a tick of the match");
        let part = (parts % i64::from(PARTS)) as u16;
        let is_fog = matches!(self, Self::Dusk(_) | Self::Dawn(_) | Self::DuskSoughtOut(_));
        let play_from_tick = (!matches!(self, Self::DuskSoughtOut(_))).then_some(from - LEAD_TICKS);
        let scene = match play_from_tick {
            Some(_) => CaptureScene::Playback { frames_per_tick: 2 },
            None => CaptureScene::Match,
        };
        FrameSpec {
            id: id.to_owned(),
            scene,
            replay_path: None,
            replay_bytes: Some(if is_fog { &recording.replay } else { strided() }.to_vec()),
            pack_dir: pack.to_path_buf(),
            tick,
            play_from_tick,
            fraction_q16: part * (u16::MAX / PARTS as u16 + 1),
            perspective: if is_fog {
                CapturePerspective::RadiantPlayer
            } else {
                CapturePerspective::Radiant
            },
            viewport: VIEWPORT,
            camera: match self {
                Self::WalkFollowed(_) => CameraTarget::FocusSeat(0),
                _ => CameraTarget::FocusPoint(on_map(RIVER)),
            },
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: CaptureBatching::Indirect,
        }
    }
}

impl Portrayed {
    /// The hero selected, `micros` into the 20 seconds that what is behind it takes to repeat.
    #[must_use]
    pub fn spec(self, id: &str, micros: u32, pack: &Path) -> FrameSpec {
        const MILLION: u64 = 1_000_000;
        let recording = recording();
        let ticks = u64::from(micros) * u64::from(TICKS_PER_SECOND);
        let (whole, rest) = (ticks / MILLION, ticks % MILLION);
        let turn = i64::from(BACKDROP_TURN_TICKS);
        let first = i64::from(recording.still + LEAD_TICKS);
        let ahead = (whole as i64 - (first - recording.horn)).rem_euclid(turn);
        let tick = u32::try_from(first + ahead).expect("a tick of the match");
        let above = if self == Self::Enigma { 18 } else { HOVERING };
        FrameSpec {
            id: id.to_owned(),
            scene: CaptureScene::Playback { frames_per_tick: 1 },
            replay_path: None,
            replay_bytes: Some(recording.replay.clone()),
            pack_dir: pack.to_path_buf(),
            tick,
            play_from_tick: Some(tick - LEAD_TICKS),
            fraction_q16: ((rest << 16) / MILLION) as u16,
            perspective: CapturePerspective::Spectator,
            viewport: VIEWPORT,
            camera: CameraTarget::FocusPoint(recording.stands[self as usize]),
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: select_unit(above),
            batching: CaptureBatching::Indirect,
        }
    }
}

fn unit<'a>(view: &'a WorldView, key: &str) -> &'a UnitView {
    let mut units = view.units.iter();
    let unit = units.find(|unit| unit.hero == Some(hero(key)));
    unit.unwrap_or_else(|| panic!("{key} in sight"))
}

/// Steps on until `done`, and tells the tick on which it was.
fn until(
    players: &mut [Client; 2],
    goal: &str,
    mut done: impl FnMut(&WorldView, &[EventKind]) -> bool,
) -> u32 {
    let [radiant, dire] = players;
    for _ in 0..MAX_WAIT_TICKS {
        Client::step(radiant, dire);
        let events = radiant.events().to_vec();
        let frame = radiant.frame();
        if done(frame.snapshot(), &events) {
            return frame.header().tick;
        }
    }
    panic!("{goal} never came to be");
}

fn wait([radiant, dire]: &mut [Client; 2], ticks: u32) -> u32 {
    for _ in 0..ticks {
        Client::step(radiant, dire);
    }
    radiant.frame().header().tick
}

/// The recording is whole once the server is gone.
fn play(path: &Path) -> Recording {
    let server = Server::match_cheats_recording(path.to_path_buf());
    let mut players = server.playing([hero(ENIGMA), hero(BANE)]);
    let place = |at| {
        let [x, y] = on_map(at);
        Vec2::from_ints(x, y)
    };
    let night = |on| Cheat::TimeOfDay { night: on };
    let [radiant, dire] = &mut players;
    setup(radiant, Cheat::StartGame);
    setup(radiant, Cheat::CreepSpawning { on: false });
    setup(radiant, night(false));
    settle(radiant, dire);
    setup(radiant, teleport(on_map(RIVER)));
    setup(dire, teleport(on_map(BANE_STANDS)));
    let puck = Cheat::CreateHero {
        hero: hero(PUCK),
        enemy: true,
        at: place(PUCK_STANDS),
    };
    setup(radiant, puck);
    wait(&mut players, SETTLED_TICKS);

    let sight = |view: &WorldView| unit(view, ENIGMA).vision_radius().unwrap_or(Fixed::ZERO);
    let by_day = sight(players[0].frame().snapshot());
    setup(&mut players[0], night(true));
    let dusk = until(&mut players, "a night", |view, _| sight(view) < by_day);
    wait(&mut players, SETTLED_TICKS);
    setup(&mut players[0], night(false));
    let dawn = until(&mut players, "a day", |view, _| sight(view) == by_day);
    wait(&mut players, SETTLED_TICKS);

    order(&mut players[0], Action::Move(place(WALK)));
    let walking = wait(&mut players, PACE_TICKS);
    wait(&mut players, SETTLED_TICKS);
    setup(&mut players[0], teleport(on_map(PUT)));
    let put_there = place(PUT);
    let put = until(&mut players, "a hero put elsewhere", |view, _| {
        unit(view, ENIGMA)
            .pos
            .within(put_there, Fixed::from_int(32))
    });
    order(&mut players[0], Action::Stop);
    let still = wait(&mut players, SETTLED_TICKS);
    let [radiant, _] = &mut players;
    let frame = radiant.frame();
    let horn = i64::from(frame.header().tick) - frame.game_tick();
    wait(&mut players, BACKDROP_TURN_TICKS + 2 * SETTLED_TICKS);
    let [radiant, dire] = &mut players;
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    Recording {
        replay: Vec::new(),
        dusk,
        dawn,
        walking,
        put,
        still,
        horn,
        stands: [PUT, BANE_STANDS, PUCK_STANDS].map(on_map),
    }
}
