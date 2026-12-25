//! Spells as they are cast, each in a match of its own on the stage build 7029 was filmed on, and
//! places of the map with effects and grass of their own.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec,
    attacks::{order, settle, setup, teleport},
    world_actors::on_map,
};
use crate::{Client, Server};
use dotaoss_proto::{
    AbilitySlot, Cheat, ControlKind, HeroId, ItemSlot, Target, Ticks, UnitView, Vec2,
};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const VIEWPORT: [u32; 2] = [1920, 1080];
/// The middle of the stage, in the coordinates of the map.
pub const STAGE: [i32; 2] = [-3900, -3500];
/// Out of sight of the stage.
const AWAY: [i32; 2] = [-6200, -5600];
/// Who the spells are cast on.
const VICTIM: &str = "npc_dota_hero_axe";
/// Long enough for a hero to turn right around, and to stand still after.
const TURN_TICKS: u32 = 20;
/// Ticks played before the order.
const LEAD_TICKS: u32 = 10;
const TICKS_A_SECOND: u32 = 30;
/// When a caster that aimed at the ground by a victim is told to stay: once it has cast.
const STAY_TICKS: u32 = 13;
/// How long an order to learn takes to come about.
const LEARN_TICKS: u32 = 3;
/// How many ticks later than its own a moment of the game's pictures is looked at. A screen is two
/// ticks behind the latest one of a match. The game was filmed with a server of its own, and by its
/// own list an effect began there 10 to 74 ms later than here, a tick on average over all stages.
const SHOWN_AFTER: u32 = 1;
/// The game was filmed at a fifth of its speed.
const FRAMES_PER_TICK: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Aim {
    /// At nothing, or turned on.
    Nothing,
    /// At the enemy.
    Victim,
    /// At the caster itself.
    Caster,
    /// At a place of the stage.
    At([i32; 2]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Deed {
    Ability(&'static str),
    Item(&'static str),
    /// The caster learns an ability that nobody casts.
    Learn(&'static str),
    /// Night falls.
    Nightfall,
    /// The enemy is hexed, by no spell in particular.
    Hex,
}

/// What else it takes to look at who is on a stage, and not at what they cast. They face the camera
/// then, as the game was filmed for that.
#[derive(Clone, Copy, Debug)]
pub(super) struct Showing {
    /// How many levels of its ability the caster has.
    pub levels: u8,
    /// What it has taken in before.
    pub boons: &'static [&'static str],
    /// Which of the two falls so many ticks after the order.
    pub falls: Option<(Faller, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Faller {
    Caster,
    Victim,
}

/// What the caster does later on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Then {
    /// The same once more, which switches off what it had switched on.
    Again,
    /// Lets go of what it channels.
    Stop,
    /// Nothing itself, but day breaks.
    Dawn,
}

/// Someone casts something, perhaps with an enemy about. Places are from the middle of the stage.
#[derive(Clone, Copy, Debug)]
pub struct SpellStage {
    /// Also what the folder of the game's pictures is called.
    pub id: &'static str,
    pub(super) caster: &'static str,
    pub(super) deed: Deed,
    pub(super) stands: [i32; 2],
    pub(super) aim: Aim,
    pub(super) victim: Option<[i32; 2]>,
    /// So many ticks after the order.
    pub(super) then: Option<(u32, Then)>,
    /// How much of the match is recorded after the order.
    pub(super) recorded: u32,
    /// The caster only stands there, ready to do it.
    pub(super) is_idle: bool,
    pub(super) showing: Option<Showing>,
    pub(super) slow_wave: Option<SlowWave>,
    /// When the game was filmed, in milliseconds after the order.
    pub filmed: &'static [u32],
}

/// A wave that is slower here than in build 7029, so that the same distance takes it longer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SlowWave {
    /// Milliseconds after the order.
    leaves: u32,
    speed: u32,
    /// In build 7029, by its distance and its duration there and by its pictures.
    in_the_game: u32,
}

pub(super) const fn spell(
    id: &'static str,
    caster: &'static str,
    stands: i32,
    aim: Aim,
    filmed: &'static [u32],
) -> SpellStage {
    SpellStage {
        id,
        caster,
        deed: Deed::Ability(id),
        stands: [stands, 0],
        aim,
        victim: None,
        then: None,
        recorded: SpellStage::RECORDED_TICKS,
        is_idle: false,
        showing: None,
        slow_wave: None,
        filmed,
    }
}

pub(super) const fn against(stage: SpellStage, victim: [i32; 2]) -> SpellStage {
    SpellStage {
        victim: Some(victim),
        ..stage
    }
}

/// Between them: a missile on a chain, a unit that lies on the ground, bursts, waves, zones, what
/// is worn, what is channelled and what is switched on.
pub const SPELL_STAGES: [SpellStage; 13] = [
    against(
        spell(
            "pudge_meat_hook",
            "npc_dota_hero_pudge",
            -500,
            Aim::At([500, 0]),
            &[450, 600, 750, 900, 1050, 1200],
        ),
        [430, 0],
    ),
    spell(
        "broodmother_spin_web",
        "npc_dota_hero_broodmother",
        -350,
        Aim::At([50, 0]),
        &[450, 700, 1000, 1600, 3000, 5000],
    ),
    SpellStage {
        deed: Deed::Ability("nevermore_shadowraze2"),
        ..spell(
            "nevermore_shadowraze",
            "npc_dota_hero_nevermore",
            -450,
            Aim::Nothing,
            &[600, 700, 800, 950, 1200, 1600],
        )
    },
    SpellStage {
        slow_wave: Some(SlowWave {
            leaves: 400,
            speed: 1200,
            in_the_game: 1564,
        }),
        ..spell(
            "lina_dragon_slave",
            "npc_dota_hero_lina",
            -500,
            Aim::At([500, 0]),
            &[500, 600, 750, 900, 1100, 1300],
        )
    },
    spell(
        "lina_light_strike_array",
        "npc_dota_hero_lina",
        -350,
        Aim::At([100, 0]),
        &[500, 750, 950, 1050, 1200, 1500],
    ),
    against(
        spell(
            "juggernaut_blade_fury",
            "npc_dota_hero_juggernaut",
            0,
            Aim::Nothing,
            &[200, 500, 1000, 1500, 2000],
        ),
        [200, 60],
    ),
    against(
        spell(
            "riki_smoke_screen",
            "npc_dota_hero_riki",
            -350,
            Aim::At([100, 0]),
            &[400, 700, 1200, 2000, 3500],
        ),
        [150, 40],
    ),
    spell(
        "mirana_arrow",
        "npc_dota_hero_mirana",
        -500,
        Aim::At([500, 0]),
        &[550, 700, 900, 1100, 1400],
    ),
    spell(
        "windrunner_powershot",
        "npc_dota_hero_windrunner",
        -500,
        Aim::At([500, 0]),
        &[400, 900, 1100, 1200, 1300, 1450],
    ),
    against(
        spell(
            "faceless_void_chronosphere",
            "npc_dota_hero_faceless_void",
            -350,
            Aim::At([100, 0]),
            &[400, 600, 1000, 2000, 3500],
        ),
        [180, 60],
    ),
    against(
        spell(
            "pudge_rot",
            "npc_dota_hero_pudge",
            0,
            Aim::Nothing,
            &[300, 800, 1500, 2500],
        ),
        [120, 40],
    ),
    against(
        spell(
            "crystal_maiden_freezing_field",
            "npc_dota_hero_crystal_maiden",
            0,
            Aim::Nothing,
            &[400, 1000, 2000, 3000],
        ),
        [250, 60],
    ),
    SpellStage {
        deed: Deed::Item("item_black_king_bar"),
        ..spell(
            "sven_black_king_bar",
            "npc_dota_hero_sven",
            0,
            Aim::Nothing,
            &[200, 600, 1200, 2000],
        )
    },
];

/// Spells that go off a while after they are cast.
pub const LATE_STAGES: [SpellStage; 4] = [
    spell(
        "centaur_hoof_stomp",
        "npc_dota_hero_centaur",
        0,
        Aim::Nothing,
        &[],
    ),
    spell(
        "disruptor_kinetic_field",
        "npc_dota_hero_disruptor",
        -350,
        Aim::At([100, 0]),
        &[],
    ),
    spell(
        "kunkka_torrent",
        "npc_dota_hero_kunkka",
        -350,
        Aim::At([100, 0]),
        &[],
    ),
    spell(
        "sniper_shrapnel",
        "npc_dota_hero_sniper",
        -350,
        Aim::At([100, 0]),
        &[],
    ),
];

/// Spells that are over before their time or are easily left behind.
pub const PASSING_STAGES: [SpellStage; 3] = [
    against(
        SpellStage {
            deed: Deed::Ability("pudge_rot"),
            then: Some((SWITCHED_OFF, Then::Again)),
            ..spell(
                "pudge_rot_switched_off",
                "npc_dota_hero_pudge",
                0,
                Aim::Nothing,
                &[],
            )
        },
        [120, 40],
    ),
    spell(
        "puck_illusory_orb",
        "npc_dota_hero_puck",
        -500,
        Aim::At([500, 0]),
        &[],
    ),
    SpellStage {
        deed: Deed::Ability("windrunner_powershot"),
        then: Some((LET_GO, Then::Stop)),
        ..spell(
            "windrunner_powershot_let_go",
            "npc_dota_hero_windrunner",
            -500,
            Aim::At([500, 0]),
            &[],
        )
    },
];
/// How many ticks after the order the stages of that name do the second thing they do.
pub const SWITCHED_OFF: u32 = 45;
pub const LET_GO: u32 = 12;

/// Places of the map with nobody there, by the folder of their pictures.
pub const PLACES: [(&str, [i32; 2]); 5] = [
    ("river_ambient", [-400, -4300]),
    ("river_ambient_top", [1550, 6550]),
    ("grass_radiant", [-5200, -3000]),
    ("grass_lane", STAGE),
    ("grass_dire", [4600, 3600]),
];

#[derive(Clone, Debug)]
pub struct SpellRecording {
    pub replay: Vec<u8>,
    /// The first tick that has the order.
    pub ordered: u32,
}

/// Every hero a stage draws, by its asset key.
#[must_use]
pub fn staged_heroes() -> Vec<String> {
    let stages = SPELL_STAGES.iter().chain(&LATE_STAGES);
    let stages = stages.chain(&PASSING_STAGES);
    let casters = stages.map(|stage| stage.caster);
    casters.chain([VICTIM]).map(str::to_owned).collect()
}

/// A place of the map as it is a while into a match.
#[must_use]
pub fn place_spec(id: &str, pack: &Path) -> FrameSpec {
    let mut places = PLACES.iter();
    let (id, at) = places.find(|(own, _)| *own == id).expect("a known place");
    let stage = &SPELL_STAGES[0];
    let recording = stage.recording();
    FrameSpec {
        id: format!("place_{id}"),
        camera: CameraTarget::FocusPoint(on_map(*at)),
        ..stage.spec_at(&recording, recording.ordered, pack)
    }
}

impl SpellStage {
    /// How much of a match is recorded after the order: a little more than is looked at.
    pub const RECORDED_TICKS: u32 = 170;
    pub(super) const VICTIM: &str = VICTIM;

    #[must_use]
    pub fn named(id: &str) -> &'static Self {
        let stages = SPELL_STAGES.iter().chain(&LATE_STAGES);
        let mut stages = stages.chain(&PASSING_STAGES);
        stages.find(|stage| stage.id == id).expect("a known stage")
    }

    /// The same with nothing cast.
    #[must_use]
    pub fn untouched(&self) -> Self {
        Self {
            is_idle: true,
            then: None,
            ..*self
        }
    }

    /// How many ticks after the order somebody falls.
    #[must_use]
    pub fn falls_after(&self) -> Option<u32> {
        let (_, at) = self.showing?.falls?;
        Some(at)
    }

    /// The game's picture of a moment it was filmed at, below the directory of the reference set.
    #[must_use]
    pub fn picture(&self, after: u32) -> PathBuf {
        let mut filmed = self.filmed.iter();
        let index = filmed.position(|own| *own == after);
        let number = index.expect("a moment that was filmed") + 1;
        Path::new(self.id).join(format!("{number:02}_{after:04}ms.png"))
    }

    /// The moment at which the game was also asked for all that lives.
    #[must_use]
    pub fn listed(&self) -> u32 {
        self.filmed[self.filmed.len() / 2]
    }

    /// With everything as far as on the game's picture of that moment.
    #[must_use]
    pub fn spec_of_picture(&self, after: u32, pack: &Path) -> FrameSpec {
        let after = match self.slow_wave {
            Some(wave) if after > wave.leaves => {
                wave.leaves + (after - wave.leaves) * wave.in_the_game / wave.speed
            }
            _ => after,
        };
        self.spec_after(after, pack)
    }

    /// The stage's match, recorded once per process.
    #[must_use]
    pub fn recording(&self) -> SpellRecording {
        type Done = Vec<((&'static str, bool), SpellRecording)>;
        static RECORDINGS: OnceLock<Mutex<Done>> = OnceLock::new();
        let own = (self.id, self.is_idle);
        let done = RECORDINGS.get_or_init(Mutex::default).lock();
        let mut done = done.unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, recording)) = done.iter().find(|(known, _)| *known == own) {
            return recording.clone();
        }
        let scratch = Scratch::new(&format!("spell_{}", self.id));
        let path = scratch.join("match.drp");
        let ordered = self.play(&path);
        let replay = fs::read(&path).expect("read the recording of a spell");
        let recording = SpellRecording { replay, ordered };
        done.push((own, recording.clone()));
        recording
    }

    /// With all in their places and nothing cast.
    #[must_use]
    pub fn spec_before(&self, pack: &Path) -> FrameSpec {
        let recording = self.recording();
        self.spec_at(&recording, recording.ordered - 1, pack)
    }

    /// So many milliseconds after the order.
    #[must_use]
    pub fn spec_after(&self, after: u32, pack: &Path) -> FrameSpec {
        let recording = self.recording();
        // The low sixteen bits are the part of a tick.
        let sixteenths = u64::from(after * TICKS_A_SECOND) * (1 << 16) / 1000;
        FrameSpec {
            id: format!("spell_{}_{after:04}", self.id),
            fraction_q16: sixteenths as u16,
            ..self.spec_at(
                &recording,
                recording.ordered + SHOWN_AFTER + (sixteenths >> 16) as u32,
                pack,
            )
        }
    }

    /// Plays from before the order on, so that everything begins when it does.
    #[must_use]
    pub fn spec_at(&self, recording: &SpellRecording, tick: u32, pack: &Path) -> FrameSpec {
        FrameSpec {
            id: format!("spell_{}_t{tick:05}", self.id),
            scene: CaptureScene::Playback {
                frames_per_tick: FRAMES_PER_TICK,
            },
            replay_path: None,
            replay_bytes: Some(recording.replay.clone()),
            pack_dir: pack.to_path_buf(),
            tick,
            play_from_tick: Some(recording.ordered.saturating_sub(LEAD_TICKS)),
            fraction_q16: 0,
            perspective: CapturePerspective::Spectator,
            viewport: VIEWPORT,
            camera: CameraTarget::FocusPoint(on_map(STAGE)),
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: CaptureBatching::Indirect,
        }
    }

    /// Records the match and tells the tick the order came on.
    fn play(&self, path: &Path) -> u32 {
        let server = Server::solo_cheats_recording(path.to_path_buf());
        let mut players = server.playing([hero(self.caster), hero(VICTIM)]);
        let [caster, victim] = &mut players;
        setup(caster, Cheat::StartGame);
        setup(caster, Cheat::AllVision { on: true });
        setup(caster, Cheat::CreepSpawning { on: false });
        setup(caster, Cheat::TimeOfDay { night: false });
        setup(caster, Cheat::Levels { count: 24 });
        settle(caster, victim);
        self.prepare(caster, victim);
        let from = |[x, y]: [i32; 2]| on_map([STAGE[0] + x, STAGE[1] + y]);
        turn(caster, victim);
        setup(caster, teleport(from(self.stands)));
        setup(victim, teleport(self.victim.map_or(on_map(AWAY), from)));
        order(caster, Action::Stop);
        order(victim, Action::Stop);
        for _ in 0..TURN_TICKS {
            Client::step(caster, victim);
        }
        setup(caster, Cheat::Refresh);
        settle(caster, victim);
        let aim = match self.aim {
            Aim::Nothing => Target::None,
            Aim::Victim => Target::Unit(own_hero(caster, VICTIM).id),
            Aim::Caster => Target::Unit(own_hero(caster, self.caster).id),
            Aim::At(place) => {
                let [x, y] = from(place);
                Target::Pos(Vec2::from_ints(x, y))
            }
        };
        let deed = match self.deed {
            Deed::Ability(key) => Action::Cast(slot_of(own_hero(caster, self.caster), key), aim),
            Deed::Item(key) => Action::Use(pocket_of(own_hero(caster, self.caster), key), aim),
            Deed::Learn(key) => Action::Learn(slot_of(own_hero(caster, self.caster), key)),
            Deed::Nightfall => Action::Setup(Cheat::TimeOfDay { night: true }),
            Deed::Hex => Action::Setup(Cheat::Control {
                target: Target::Unit(own_hero(caster, VICTIM).id),
                control: ControlKind::Hex,
                ticks: Ticks::new(self.recorded),
            }),
        };
        let deed = if self.is_idle { Action::Stop } else { deed };
        let turned = [
            own_hero(caster, self.caster).facing,
            own_hero(victim, VICTIM).facing,
        ];
        // What is cast straight ahead lands elsewhere for a hero that stands a few degrees off.
        assert_eq!(
            turned.map(|facing| facing.brads),
            [0, 1 << 15],
            "the caster faces due east and the victim due west"
        );
        if self.showing.is_some() {
            for player in [&mut *caster, &mut *victim] {
                let [x, y] = on_map([STAGE[0], STAGE[1] - 5000]);
                let toward = Vec2::from_ints(x, y);
                let target = Target::None;
                setup(player, Cheat::SetFacing { target, toward });
            }
            settle(caster, victim);
        }
        order(caster, deed);
        let ordered = caster.frame().header().tick + 1;
        let walks_up = self.victim.is_some() && matches!(self.aim, Aim::At(_));
        for tick in 0..self.recorded {
            if walks_up && tick == STAY_TICKS {
                order(caster, Action::Hold);
            }
            match self.then {
                Some((at, Then::Again)) if at == tick => order(caster, deed),
                Some((at, Then::Stop)) if at == tick => order(caster, Action::Stop),
                Some((at, Then::Dawn)) if at == tick => {
                    // A player whose hero has died has nobody to give an order to.
                    setup(victim, Cheat::TimeOfDay { night: false });
                }
                _ => {}
            }
            self.go_on_showing(caster, tick);
            Client::step(caster, victim);
        }
        caster.act(Input::Leave);
        victim.act(Input::EndTurn);
        caster.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        ordered
    }

    /// Learns what is left to learn of an ability that nobody casts, and has whoever is to fall do so.
    fn go_on_showing(&self, caster: &mut Client, tick: u32) {
        let Some(showing) = self.showing else {
            return;
        };
        if let Deed::Learn(key) = self.deed
            && !self.is_idle
            && tick > 0
            && tick.is_multiple_of(LEARN_TICKS)
            && tick / LEARN_TICKS < u32::from(showing.levels)
        {
            let slot = slot_of(own_hero(caster, self.caster), key);
            order(caster, Action::Learn(slot));
        }
        if let Some((faller, at)) = showing.falls
            && at == tick
        {
            let own = match faller {
                Faller::Caster => own_hero(caster, self.caster).id,
                Faller::Victim => own_hero(caster, VICTIM).id,
            };
            let target = Target::Unit(own);
            setup(caster, Cheat::Destroy { target });
        }
    }

    /// Gives the caster what it casts.
    fn prepare(&self, caster: &mut Client, victim: &mut Client) {
        let boons = self.showing.map_or(&[][..], |showing| showing.boons);
        for key in boons {
            let item = dotaoss_core::item_by_key(key).expect("a stock item");
            setup(caster, Cheat::Item { item });
            settle(caster, victim);
        }
        match self.deed {
            Deed::Learn(_) | Deed::Nightfall | Deed::Hex => {}
            Deed::Ability(key) => {
                let slot = slot_of(own_hero(caster, self.caster), key);
                let levels = self.showing.map_or(u8::MAX, |showing| showing.levels);
                let is_left = |hero: &UnitView| {
                    let ability = &hero.abilities[slot.0 as usize];
                    ability.learnable == Some(true) && ability.level < Some(levels)
                };
                while is_left(own_hero(caster, self.caster)) {
                    order(caster, Action::Learn(slot));
                    settle(caster, victim);
                }
            }
            Deed::Item(key) => {
                let item = dotaoss_core::item_by_key(key).expect("a stock item");
                setup(caster, Cheat::Item { item });
                settle(caster, victim);
            }
        }
    }
}

fn hero(key: &str) -> HeroId {
    dotaoss_core::hero_by_key(key).expect("a stock hero")
}

fn own_hero<'a>(player: &'a mut Client, key: &str) -> &'a UnitView {
    let mut units = player.frame().snapshot().units.iter();
    let own = units.find(|unit| unit.hero == Some(hero(key)));
    own.expect("the hero of the player")
}

pub(super) fn slot_of(hero: &UnitView, key: &str) -> AbilitySlot {
    let mut abilities = hero.abilities.iter();
    let slot = abilities
        .position(|own| dotaoss_core::ability_def(own.id).is_some_and(|def| def.key == key))
        .unwrap_or_else(|| panic!("the hero has no {key}"));
    AbilitySlot(u8::try_from(slot).expect("a slot"))
}

fn pocket_of(hero: &UnitView, key: &str) -> ItemSlot {
    let item = dotaoss_core::item_by_key(key);
    let mut items = hero.items.iter();
    let slot = items.position(|own| own.as_ref().map(|own| own.id) == item);
    ItemSlot(u8::try_from(slot.expect("an item of the hero")).expect("a slot"))
}

/// Turns the caster to the east and the victim to the west, out of each other's reach. Both walk
/// along a row of the walking grid with nothing in the way, or they would face a little aside.
fn turn(caster: &mut Client, victim: &mut Client) {
    for (player, from, ahead) in [
        (&mut *caster, [AWAY[0] + 600, AWAY[1]], 600),
        (&mut *victim, AWAY, -600),
    ] {
        setup(player, teleport(on_map(from)));
        let [x, y] = on_map([from[0] + ahead, from[1]]);
        order(player, Action::Move(Vec2::from_ints(x, y)));
    }
    for _ in 0..TURN_TICKS {
        Client::step(caster, victim);
    }
}
