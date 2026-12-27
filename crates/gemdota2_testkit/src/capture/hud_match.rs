//! One recorded match with a unit of each kind that the HUD marks, for the bars over them, the
//! icons of the minimap and the feed of kills. Its open ground is where build 7029 was filmed.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec,
    attacks::{order, settle, setup, teleport},
    world_actors::{hero, on_map},
};
use crate::{Client, Server};
use dotaoss_proto::{
    AbilitySlot, Cheat, HeroId, ItemId, ItemSlot, Target, Team, UnitKind, Vec2, WorldView,
};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use std::{fs, path::Path, sync::OnceLock};

const LONE_DRUID: &str = "npc_dota_hero_lone_druid";
const UNDYING: &str = "npc_dota_hero_undying";
const VIEWPORT: [u32; 2] = [1920, 1080];
/// Between the lanes of Radiant, where nothing stands.
const OPEN_GROUND: [i32; 2] = on_map([-3900, -3500]);
/// The seconds of a match after which the first day begins that has a Tormentor. It comes by night.
const DAY_WITH_TORMENTOR: u32 = 20 * 60;
/// Where a Tormentor is by day.
const CHASM: [i32; 2] = {
    let at = dotaoss_core::TORMENTOR_DAY_CHASM;
    [at.x.to_int(), at.y.to_int()]
};
/// Ticks in which a cast is done and what it made stands.
const CAST_TICKS: u32 = 45;
/// Ticks played before the ones looked at, so that what happens in them is told.
const LEAD_TICKS: u32 = 8;
const MAX_WAIT_TICKS: u32 = 300;
/// Ticks in which light and sight turn to those of the night, and a Tormentor goes to the place it
/// has at this time of day.
const TURN_TICKS: u32 = 150;

struct Recording {
    replay: Vec<u8>,
    /// Everything stands and nobody fights.
    calm: u32,
    /// A hero has just killed the other.
    killed: u32,
    night: u32,
    /// By day again, with all towers of Radiant gone.
    open: u32,
    /// The hero of Radiant is where a Tormentor hangs in its chasm.
    tormentor: u32,
    /// Creeps of both sides have come to the open ground.
    creeps: u32,
    roshan: [i32; 2],
    courier: [i32; 2],
    barracks: [i32; 2],
    ancient: [i32; 2],
}

/// A place and a moment of the match that is looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudStage {
    /// The heroes, a bear, a tombstone and a ward.
    Units,
    Roshan,
    /// The base of Radiant, where nothing can be hurt yet, with a courier.
    Base,
    /// The feed after a kill.
    Feed,
    /// The open ground by night.
    Night,
    /// What stands in the base of Radiant and can be hurt.
    Barracks,
    Ancient,
    Tormentor,
    /// The open ground with a wave of either side.
    Creeps,
}

impl HudStage {
    pub const ALL: [Self; 9] = [
        Self::Units,
        Self::Roshan,
        Self::Base,
        Self::Feed,
        Self::Night,
        Self::Barracks,
        Self::Ancient,
        Self::Tormentor,
        Self::Creeps,
    ];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Units => "hud_units",
            Self::Roshan => "hud_roshan",
            Self::Base => "hud_base",
            Self::Feed => "hud_feed",
            Self::Night => "hud_night",
            Self::Barracks => "hud_barracks",
            Self::Ancient => "hud_ancient",
            Self::Tormentor => "hud_tormentor",
            Self::Creeps => "hud_creeps",
        }
    }

    #[must_use]
    pub fn spec(self, pack: &Path) -> FrameSpec {
        let recording = recording();
        let (tick, at) = match self {
            Self::Units => (recording.calm, OPEN_GROUND),
            Self::Roshan => (recording.calm, recording.roshan),
            Self::Base => (recording.calm, recording.courier),
            Self::Feed => (recording.killed + LEAD_TICKS, OPEN_GROUND),
            Self::Night => (recording.night, OPEN_GROUND),
            Self::Barracks => (recording.open, recording.barracks),
            Self::Ancient => (recording.open, recording.ancient),
            Self::Tormentor => (recording.tormentor, CHASM),
            Self::Creeps => (recording.creeps, OPEN_GROUND),
        };
        FrameSpec {
            id: self.id().to_owned(),
            scene: CaptureScene::Playback { frames_per_tick: 1 },
            replay_path: None,
            replay_bytes: Some(recording.replay.clone()),
            pack_dir: pack.to_path_buf(),
            tick,
            play_from_tick: Some(tick - 2 * LEAD_TICKS),
            fraction_q16: 0,
            perspective: if self == Self::Roshan {
                CapturePerspective::Spectator
            } else {
                CapturePerspective::Radiant
            },
            viewport: VIEWPORT,
            camera: CameraTarget::FocusPoint(at),
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: CaptureBatching::Indirect,
        }
    }
}

/// The whole match, as its server recorded it.
#[must_use]
pub fn replay() -> &'static [u8] {
    &recording().replay
}

fn recording() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(|| {
        let scratch = Scratch::new("hud_match");
        let path = scratch.join("match.drp");
        let mut recording = play(&path);
        recording.replay = fs::read(&path).expect("read the recording");
        recording
    })
}

fn whole(at: Vec2) -> [i32; 2] {
    [at.x.to_int(), at.y.to_int()]
}

fn beside([x, y]: [i32; 2], across: i32, up: i32) -> Vec2 {
    Vec2::from_ints(x + across, y + up)
}

/// Where the ability with this key is among those of a hero in sight.
fn ability(view: &WorldView, who: HeroId, key: &str) -> AbilitySlot {
    let mut units = view.units.iter();
    let unit = units.find(|unit| unit.hero == Some(who)).expect(key);
    let is_it = |id| dotaoss_core::ability_def(id).is_some_and(|def| def.key == key);
    let place = unit.abilities.iter().position(|ability| is_it(ability.id));
    AbilitySlot::new(place.expect(key) as u8).expect("ability slot")
}

fn cast(client: &mut Client, who: &str, key: &str, target: Target) {
    let slot = ability(client.frame().snapshot(), hero(who), key);
    order(client, Action::Cast(slot, target));
}

fn wait([radiant, dire]: &mut [Client; 2], ticks: u32) -> u32 {
    for _ in 0..ticks {
        Client::step(radiant, dire);
    }
    radiant.frame().header().tick
}

/// Where the first unit of this kind of Radiant is.
fn place(view: &WorldView, kind: UnitKind) -> [i32; 2] {
    let mut units = view.units.iter();
    let unit = units.find(|unit| unit.kind == kind && unit.team == Team::Radiant);
    whole(unit.unwrap_or_else(|| panic!("no {kind:?}")).pos)
}

/// The night, then the day of a later hour at which nothing protects the base of Radiant any more,
/// a visit to the Tormentor, and creeps on the open ground. Tells the last tick of each.
fn later_hours(players: &mut [Client; 2]) -> [u32; 4] {
    setup(&mut players[0], Cheat::TimeOfDay { night: true });
    let night = wait(players, TURN_TICKS);
    let view = players[0].frame().snapshot();
    let towers = view.units.iter();
    let towers = towers.filter(|unit| unit.kind == UnitKind::Tower && unit.team == Team::Radiant);
    let towers: Vec<_> = towers.map(|unit| Target::Unit(unit.id)).collect();
    for target in towers {
        setup(&mut players[0], Cheat::Destroy { target });
    }
    let seconds = dotaoss_proto::CheatGameTime::new(DAY_WITH_TORMENTOR).expect("game time bounds");
    setup(&mut players[0], Cheat::SetGameTime { seconds });
    // What is left of this day could be short, so another one begins.
    for night in [true, false] {
        setup(&mut players[0], Cheat::TimeOfDay { night });
    }
    let open = wait(players, TURN_TICKS);
    setup(&mut players[0], teleport([CHASM[0] - 550, CHASM[1]]));
    let tormentor = wait(players, CAST_TICKS);
    for (enemy, aside) in [(false, -350), (true, 350)] {
        let at = beside(OPEN_GROUND, aside, aside / 2);
        setup(&mut players[0], Cheat::CreateCreeps { enemy, at });
    }
    [night, open, tormentor, wait(players, 2 * LEAD_TICKS)]
}

/// The recording is whole once the server is gone.
fn play(path: &Path) -> Recording {
    let server = Server::match_cheats_recording(path.to_path_buf());
    let mut players = server.playing([hero(LONE_DRUID), hero(UNDYING)]);
    let [radiant, dire] = &mut players;
    setup(radiant, Cheat::StartGame);
    setup(radiant, Cheat::CreepSpawning { on: false });
    for player in [&mut *radiant, &mut *dire] {
        setup(player, Cheat::Levels { count: 24 });
        setup(player, Cheat::MaxAbilities);
    }
    let [x, y] = OPEN_GROUND;
    setup(radiant, teleport([x - 200, y]));
    setup(dire, teleport([x + 250, y + 250]));
    let ward = ItemId::OBSERVER_WARD;
    setup(radiant, Cheat::Item { item: ward });
    settle(radiant, dire);

    cast(radiant, LONE_DRUID, "lone_druid_spirit_bear", Target::None);
    let grave = Target::Pos(beside(OPEN_GROUND, 100, 250));
    cast(dire, UNDYING, "undying_tombstone", grave);
    wait(&mut players, CAST_TICKS);
    let bag = |view: &WorldView| {
        let mut units = view.units.iter();
        let unit = units.find(|unit| unit.hero == Some(hero(LONE_DRUID)));
        let items = &unit.expect("the druid").items;
        let slot = items
            .iter()
            .position(|item| item.is_some_and(|item| item.id == ward));
        ItemSlot::new(slot.expect("a ward") as u8).expect("item slot")
    };
    let slot = bag(players[0].frame().snapshot());
    let spot = Target::Pos(beside(OPEN_GROUND, 0, -200));
    order(&mut players[0], Action::Use(slot, spot));
    let calm = wait(&mut players, 2 * CAST_TICKS);

    let view = players[0].frame().snapshot();
    let [courier, barracks, ancient] =
        [UnitKind::Courier, UnitKind::Barracks, UnitKind::Ancient].map(|kind| place(view, kind));

    setup(
        &mut players[1],
        Cheat::SetPools {
            health: dotaoss_proto::CheatHealthPct::of::<1>(),
            mana: dotaoss_proto::CheatManaPct::of::<100>(),
        },
    );
    wait(&mut players, 2);
    let foe = {
        let view = players[0].frame().snapshot();
        let foe = view
            .units
            .iter()
            .find(|unit| unit.hero == Some(hero(UNDYING)));
        foe.expect("the foe in sight").id
    };
    order(&mut players[0], Action::Attack(Target::Unit(foe)));
    let mut killed = None;
    for _ in 0..MAX_WAIT_TICKS {
        let tick = wait(&mut players, 1);
        let view = players[0].frame().snapshot();
        if view
            .players
            .iter()
            .any(|player| !player.respawn_left.is_zero())
        {
            killed = Some(tick);
            break;
        }
    }
    wait(&mut players, 4 * LEAD_TICKS);
    let [night, open, tormentor, creeps] = later_hours(&mut players);
    let [radiant, dire] = &mut players;
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    Recording {
        replay: Vec::new(),
        calm,
        killed: killed.expect("a kill"),
        night,
        open,
        tormentor,
        creeps,
        roshan: whole(dotaoss_core::ROSHAN_DAY_PIT),
        courier,
        barracks,
        ancient,
    }
}
