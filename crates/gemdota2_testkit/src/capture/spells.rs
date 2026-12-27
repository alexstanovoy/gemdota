//! Spells as they are cast, each in a match of its own on the stage build 7029 was filmed on, and
//! places of the map with effects and grass of their own.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec,
    attacks::{order, settle, setup, teleport},
    combat::COMBAT_STAGES,
    world_actors::on_map,
};
use crate::{Client, Server};
use dotaoss_proto::{
    AbilitySlot, Cheat, ControlKind, DemoUnit, EventKind, HeroId, ItemSlot, ModifierSpec,
    NeutralId, Target, Team, UnitView, Vec2,
};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

const VIEWPORT: [u32; 2] = [1920, 1080];
/// The middle of the stage, in the coordinates of the map.
pub const STAGE: [i32; 2] = [-3900, -3500];
/// Out of sight of the stage.
const AWAY: [i32; 2] = [-6200, -5600];
/// Who the spells are cast on.
const VICTIM: &str = "npc_dota_hero_axe";
/// Who a player is that commands a creep.
const COMMANDER: &str = "npc_dota_hero_sven";
/// Long enough for a hero to turn right around, and to stand still after.
const TURN_TICKS: u32 = 20;
/// Ticks played before the order.
const LEAD_TICKS: u32 = 10;
const TICKS_A_SECOND: u32 = 30;
/// When a caster that aimed at the ground by a victim is told to stay: once it has cast.
const STAY_TICKS: u32 = 13;
/// How long before the order something is cast that is to be there by then.
const READY_TICKS: u32 = 90;
/// How long an order to learn takes to come about.
const LEARN_TICKS: u32 = 3;
/// How many ticks later than its own a moment of the game's pictures is looked at. A screen is two
/// ticks behind the latest one of a match. The game was filmed with a server of its own, and by its
/// own list an effect began there 10 to 74 ms later than here, a tick on average over all stages.
const SHOWN_AFTER: u32 = 1;
/// The game was filmed at a fifth of its speed.
const FRAMES_PER_TICK: u8 = 5;

/// Who of a stage is told over and over to do nothing once the spell is cast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Still {
    Nobody,
    Caster,
    Victim,
    Everybody,
}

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
    /// At the first of those that nobody plays.
    Bystander,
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
    /// The caster attacks the enemy.
    Attack,
    /// The enemy walks to a place of the stage.
    Approach([i32; 2]),
}

/// What the caster has at hand before the order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ready {
    Nothing,
    Learned(&'static str),
    /// Cast by itself with every attack.
    Autocast(&'static str),
    Carried(&'static str),
    /// Cast a few seconds before.
    Cast(&'static str, Aim),
}

/// A hero that nobody plays.
#[derive(Clone, Copy, Debug)]
pub(super) struct Bystander {
    pub hero: &'static str,
    pub is_enemy: bool,
    pub stands: [i32; 2],
}

/// What else it takes to look at who is on a stage, and not at what they cast. They face the camera
/// then, unless they [look away](SpellStage::looks_away), as the game was filmed for that.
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
    /// Nothing itself, but the enemy walks to a place of the stage.
    WalkOff([i32; 2]),
}

/// What the moments of a stage are counted from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Beginning {
    Order,
    /// The blow that sets off the item the caster carries, which is one of many by chance.
    ItemProc,
}

/// Someone casts something, perhaps with an enemy about. Places are from the middle of the stage.
#[derive(Clone, Copy, Debug)]
pub struct SpellStage {
    /// Also what the folder of the game's pictures is called.
    pub id: &'static str,
    /// A hero, or a creep of the jungle on the side of the first player.
    pub(super) caster: &'static str,
    pub(super) deed: Deed,
    pub(super) stands: [i32; 2],
    pub(super) aim: Aim,
    pub(super) victim: Option<[i32; 2]>,
    /// How fast the victim walks, if not as fast as it does by itself.
    pub(super) pace: Option<i32>,
    /// The victim is put back in its place on every tick. What hangs on it pushes it away here, and
    /// does not in the game.
    pub(super) is_pinned: bool,
    pub(super) begins: Beginning,
    /// So many ticks after the order.
    pub(super) then: Option<(u32, Then)>,
    /// How much of the match is recorded after the order.
    pub(super) recorded: u32,
    /// The caster only stands there, ready to do it.
    pub(super) is_idle: bool,
    pub(super) showing: Option<Showing>,
    pub(super) slow_wave: Option<SlowWave>,
    pub(super) ready: Ready,
    pub(super) bystanders: &'static [Bystander],
    /// Which of them dies of the next blow.
    pub(super) frail: Option<usize>,
    /// The victim turns its back on the caster, so that both of them face east.
    pub(super) looks_away: bool,
    /// Who does nothing but what they are there for.
    pub(super) still: Still,
    /// All others are of the same level as the caster, and live through it.
    pub(super) is_even: bool,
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
        pace: None,
        is_pinned: false,
        begins: Beginning::Order,
        then: None,
        recorded: SpellStage::RECORDED_TICKS,
        is_idle: false,
        showing: None,
        slow_wave: None,
        ready: Ready::Nothing,
        bystanders: &[],
        frail: None,
        looks_away: false,
        still: Still::Nobody,
        is_even: false,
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
    /// The one the moments of the stage are counted from.
    pub began: u32,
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

/// Turns the hero of whoever says so away from a caster.
fn face_east() -> Cheat {
    face([STAGE[0] + 5000, STAGE[1]])
}

fn face_camera() -> Cheat {
    face([STAGE[0], STAGE[1] - 5000])
}

fn face(place: [i32; 2]) -> Cheat {
    let [x, y] = on_map(place);
    Cheat::SetFacing {
        target: Target::None,
        toward: Vec2::from_ints(x, y),
    }
}

impl SpellStage {
    /// How much of a match is recorded after the order: a little more than is looked at.
    pub const RECORDED_TICKS: u32 = 170;
    pub(super) const VICTIM: &str = VICTIM;

    #[must_use]
    pub fn named(id: &str) -> &'static Self {
        let stages = SPELL_STAGES.iter().chain(&LATE_STAGES);
        let mut stages = stages.chain(&PASSING_STAGES).chain(&COMBAT_STAGES);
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

    /// What the picture of a moment that is looked at is called, below a directory of pictures.
    #[must_use]
    pub fn picture(&self, after: u32) -> PathBuf {
        let mut filmed = self.filmed.iter();
        let index = filmed.position(|own| *own == after);
        let number = index.expect("a moment that was filmed") + 1;
        Path::new(self.id).join(format!("{number:02}_{after:04}ms.png"))
    }

    /// The game's picture of that moment, below the directory of its film. The game was filmed at
    /// more moments than are looked at, so the number a picture begins with is not the same there.
    #[must_use]
    pub fn picture_of_the_game(&self, film: &Path, after: u32) -> PathBuf {
        let ends = format!("_{after:04}ms.png");
        let pictures = fs::read_dir(film.join(self.id)).into_iter().flatten();
        let mut pictures = pictures.flatten().map(|picture| picture.path());
        let found = pictures.find(|path| path.to_string_lossy().ends_with(&ends));
        found.unwrap_or_else(|| film.join(self.picture(after)))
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
        type Done = BTreeMap<(&'static str, bool), Arc<OnceLock<SpellRecording>>>;
        static RECORDINGS: OnceLock<Mutex<Done>> = OnceLock::new();
        let own = {
            let done = RECORDINGS.get_or_init(Mutex::default).lock();
            let mut done = done.unwrap_or_else(std::sync::PoisonError::into_inner);
            Arc::clone(done.entry((self.id, self.is_idle)).or_default())
        };
        // Those of other stages may be recorded meanwhile.
        let recording = own.get_or_init(|| {
            let scratch = Scratch::new(&format!("spell_{}", self.id));
            let path = scratch.join("match.drp");
            let [ordered, began] = self.play(&path);
            let replay = fs::read(&path).expect("read the recording of a spell");
            SpellRecording {
                replay,
                ordered,
                began,
            }
        });
        recording.clone()
    }

    /// With all in their places and nothing cast.
    #[must_use]
    pub fn spec_before(&self, pack: &Path) -> FrameSpec {
        let recording = self.recording();
        self.spec_at(&recording, recording.ordered - 1, pack)
    }

    /// So many milliseconds after it began.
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
                recording.began + SHOWN_AFTER + (sixteenths >> 16) as u32,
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

    /// Records the match and tells the tick the order came on, and the one it all begins with.
    fn play(&self, path: &Path) -> [u32; 2] {
        let server = Server::solo_cheats_recording(path.to_path_buf());
        let is_creep = dotaoss_core::hero_by_key(self.caster).is_none();
        let player = if is_creep { COMMANDER } else { self.caster };
        let mut players = server.playing([hero(player), hero(VICTIM)]);
        let [caster, victim] = &mut players;
        self.set_up(caster, victim, is_creep);
        self.make_ready(caster, victim);
        let deed = if self.is_idle {
            Action::Stop
        } else {
            self.deed(caster)
        };
        let turned = [
            own_unit(caster, self.caster).facing,
            own_unit(victim, VICTIM).facing,
        ];
        // What is cast straight ahead lands elsewhere for a hero that stands a few degrees off.
        assert_eq!(
            turned.map(|facing| facing.brads),
            [0, 1 << 15],
            "the caster faces due east and the victim due west"
        );
        if self.looks_away {
            setup(victim, face_east());
            settle(caster, victim);
        } else if self.showing.is_some() {
            setup(caster, face_camera());
            setup(victim, face_camera());
            settle(caster, victim);
        }
        let is_victims = matches!(self.deed, Deed::Approach(_));
        order(
            if is_victims {
                &mut *victim
            } else {
                &mut *caster
            },
            deed,
        );
        let ordered = caster.frame().header().tick + 1;
        let began = self.go_on(caster, victim, deed, ordered);
        caster.act(Input::Leave);
        victim.act(Input::EndTurn);
        caster.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        [ordered, began.expect("a blow sets off the item")]
    }

    /// Has both heroes in their places, facing each other, with all they have learned and carry.
    fn set_up(&self, caster: &mut Client, victim: &mut Client, is_creep: bool) {
        setup(caster, Cheat::StartGame);
        setup(caster, Cheat::AllVision { on: true });
        setup(caster, Cheat::CreepSpawning { on: false });
        setup(caster, Cheat::TimeOfDay { night: false });
        setup(caster, Cheat::Levels { count: 24 });
        if self.is_even {
            setup(victim, Cheat::Levels { count: 24 });
        }
        settle(caster, victim);
        if !is_creep {
            self.prepare(caster, victim);
        }
        turn(caster, victim);
        if is_creep {
            self.bring_creep(caster, victim);
        } else {
            setup(caster, teleport(on_stage(self.stands)));
        }
        setup(victim, teleport(self.place_of_victim()));
        order(caster, Action::Stop);
        order(victim, Action::Stop);
        for _ in 0..TURN_TICKS {
            Client::step(caster, victim);
        }
        setup(caster, Cheat::Refresh);
        settle(caster, victim);
    }

    fn place_of_victim(&self) -> [i32; 2] {
        self.victim.map_or(on_map(AWAY), on_stage)
    }

    /// Brings whoever else is about, and casts what is to be there before the order.
    fn make_ready(&self, caster: &mut Client, victim: &mut Client) {
        self.bring_bystanders(caster, victim);
        self.set_pace(caster, victim);
        let Ready::Cast(key, aim) = self.ready else {
            return;
        };
        let aim = self.target_of(aim, caster);
        let slot = slot_of(own_unit(caster, self.caster), key);
        order(caster, Action::Cast(slot, aim));
        for _ in 0..READY_TICKS {
            Client::step(caster, victim);
        }
        setup(caster, Cheat::Refresh);
        settle(caster, victim);
    }

    fn deed(&self, caster: &mut Client) -> Action {
        let aim = self.target_of(self.aim, caster);
        match self.deed {
            Deed::Ability(key) => Action::Cast(slot_of(own_unit(caster, self.caster), key), aim),
            Deed::Item(key) => Action::Use(pocket_of(own_unit(caster, self.caster), key), aim),
            Deed::Learn(key) => Action::Learn(slot_of(own_unit(caster, self.caster), key)),
            Deed::Nightfall => Action::Setup(Cheat::TimeOfDay { night: true }),
            Deed::Hex => Action::Setup(Cheat::Control {
                target: Target::Unit(own_unit(caster, VICTIM).id),
                control: ControlKind::Hex,
                ticks: dotaoss_proto::ModifierTicks::new(self.recorded).expect("modifier ticks"),
            }),
            Deed::Attack => Action::Attack(aim),
            Deed::Approach(place) => walk_to(place),
        }
    }

    /// Plays on after the order, and tells the tick it all begins with, if it does.
    fn go_on(
        &self,
        caster: &mut Client,
        victim: &mut Client,
        deed: Action,
        ordered: u32,
    ) -> Option<u32> {
        let mut began = (self.begins == Beginning::Order).then_some(ordered);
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
                Some((at, Then::WalkOff(place))) if at == tick => order(victim, walk_to(place)),
                _ => {}
            }
            let is_off = matches!(self.then, Some((at, Then::WalkOff(_))) if at <= tick);
            if self.is_pinned && !is_off {
                self.pin(victim);
            }
            if tick > STAY_TICKS {
                self.keep_still(caster, victim, is_off);
            }
            self.go_on_showing(caster, tick);
            Client::step(caster, victim);
            if began.is_none() {
                if self.has_gone_off(caster.events()) {
                    began = Some(caster.frame().header().tick);
                } else {
                    self.weaken(caster);
                }
            }
        }
        began
    }

    /// Puts the victim back in its place, and turns it the way it is to look: an idle hero turns to
    /// whoever is near.
    fn pin(&self, victim: &mut Client) {
        setup(victim, teleport(self.place_of_victim()));
        if self.looks_away {
            setup(victim, face_east());
        }
    }

    /// An idle hero turns to whoever is near and goes for them. A victim that walks off is not to
    /// stop.
    fn keep_still(&self, caster: &mut Client, victim: &mut Client, is_off: bool) {
        let is_still = matches!(self.still, Still::Caster | Still::Everybody);
        let caster = (caster, self.caster, is_still);
        let is_still = matches!(self.still, Still::Victim | Still::Everybody) && !is_off;
        let victim = (victim, VICTIM, is_still);
        for (player, key, _) in [caster, victim].into_iter().filter(|own| own.2) {
            let units = &player.frame().snapshot().units;
            let acts = units.iter().any(|unit| {
                unit.action
                    .is_some_and(|act| act.phase == dotaoss_proto::ActionPhase::Channel)
            });
            // One that has died takes no orders.
            if !acts && units.iter().any(|unit| is_called(unit, key)) {
                order(player, Action::Stop);
            }
        }
    }

    fn has_gone_off(&self, events: &[EventKind]) -> bool {
        let Ready::Carried(key) = self.ready else {
            return false;
        };
        let carried = dotaoss_core::item_by_key(key);
        let mut events = events.iter();
        events.any(|event| {
            matches!(
                event,
                EventKind::Proc {
                    inflictor: dotaoss_proto::Inflictor::Item(item),
                    ..
                } if Some(*item) == carried
            )
        })
    }

    /// Puts the creep that is the caster in its place, facing east, for the player to command.
    fn bring_creep(&self, commander: &mut Client, other: &mut Client) {
        let id = NeutralId::from_key(self.caster).expect("a creep of the jungle");
        let [x, y] = on_stage(self.stands);
        let unit = DemoUnit::Neutral { id };
        let (team, at) = (Team::Radiant, Vec2::from_ints(x, y));
        setup(commander, Cheat::SpawnUnit { unit, team, at });
        settle(commander, other);
        let creep = own_unit(commander, self.caster).id;
        let target = Target::Unit(creep);
        let [x, y] = on_stage([5000, self.stands[1]]);
        let toward = Vec2::from_ints(x, y);
        setup(commander, Cheat::SetFacing { target, toward });
        let stamp = commander.frame().presented();
        commander.act(Input::Select(stamp, creep));
    }

    /// Has the victim walk as fast as it does in the game's pictures.
    fn set_pace(&self, caster: &mut Client, victim: &mut Client) {
        let Some(pace) = self.pace else {
            return;
        };
        let own = own_unit(victim, VICTIM).move_speed.to_int();
        let lasting = Cheat::ApplyModifier {
            target: Target::None,
            spec: dotaoss_proto::BoundedModifierSpec::new(ModifierSpec {
                move_speed: pace * 10_000 / own,
                ..ModifierSpec::NOMINAL
            })
            .expect("bounded modifier"),
            ticks: dotaoss_proto::ModifierTicks::new(2 * READY_TICKS + self.recorded)
                .expect("modifier ticks"),
        };
        setup(victim, lasting);
        settle(caster, victim);
        let walks = own_unit(victim, VICTIM).move_speed.to_int();
        assert!(walks.abs_diff(pace) <= 2, "it walks at {walks} for {pace}");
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
            let slot = slot_of(own_unit(caster, self.caster), key);
            order(caster, Action::Learn(slot));
        }
        if let Some((faller, at)) = showing.falls
            && at == tick
        {
            let own = match faller {
                Faller::Caster => own_unit(caster, self.caster).id,
                Faller::Victim => own_unit(caster, VICTIM).id,
            };
            let target = Target::Unit(own);
            setup(caster, Cheat::Destroy { target });
        }
    }

    /// Gives the caster what it casts.
    fn prepare(&self, caster: &mut Client, victim: &mut Client) {
        let boons = self.showing.map_or(&[][..], |showing| showing.boons);
        for key in boons {
            give(key, caster, victim);
        }
        match self.deed {
            Deed::Ability(key) => self.learn(key, caster, victim),
            Deed::Item(key) => give(key, caster, victim),
            _ => {}
        }
        match self.ready {
            Ready::Nothing => {}
            Ready::Learned(key) | Ready::Cast(key, _) => self.learn(key, caster, victim),
            Ready::Carried(key) => give(key, caster, victim),
            Ready::Autocast(key) => {
                self.learn(key, caster, victim);
                let unit = own_unit(caster, self.caster);
                let slot = slot_of(unit, key);
                if !unit.abilities[slot.index() as usize].on {
                    order(caster, Action::ToggleAuto(slot));
                }
                settle(caster, victim);
            }
        }
    }

    fn learn(&self, key: &str, caster: &mut Client, victim: &mut Client) {
        let slot = slot_of(own_unit(caster, self.caster), key);
        let levels = self.showing.map_or(u8::MAX, |showing| showing.levels);
        let is_left = |hero: &UnitView| {
            let ability = &hero.abilities[slot.index() as usize];
            ability.learnable() == Some(true) && ability.level < Some(levels)
        };
        while is_left(own_unit(caster, self.caster)) {
            order(caster, Action::Learn(slot));
            settle(caster, victim);
        }
    }

    fn bring_bystanders(&self, caster: &mut Client, victim: &mut Client) {
        for bystander in self.bystanders {
            let [x, y] = on_stage(bystander.stands);
            let created = Cheat::CreateHero {
                hero: hero(bystander.hero),
                enemy: bystander.is_enemy,
                at: Vec2::from_ints(x, y),
            };
            setup(caster, created);
            settle(caster, victim);
        }
        if self.is_even && !self.bystanders.is_empty() {
            setup(caster, Cheat::LevelBots { count: 24 });
            settle(caster, victim);
        }
        if self.frail.is_some() {
            self.weaken(caster);
            settle(caster, victim);
        }
    }

    /// Leaves whoever is to die of the next blow a single health, which grows back.
    fn weaken(&self, caster: &mut Client) {
        let Some(frail) = self.frail else {
            return;
        };
        let vitals = Cheat::SetVitals {
            target: Target::Unit(own_unit(caster, self.bystanders[frail].hero).id),
            vitals: dotaoss_proto::CheatVitals::Hp(dotaoss_proto::CheatHp::of::<1>()),
        };
        setup(caster, vitals);
    }

    fn target_of(&self, aim: Aim, caster: &mut Client) -> Target {
        match aim {
            Aim::Nothing => Target::None,
            Aim::Victim => Target::Unit(own_unit(caster, VICTIM).id),
            Aim::Caster => Target::Unit(own_unit(caster, self.caster).id),
            Aim::Bystander => Target::Unit(own_unit(caster, self.bystanders[0].hero).id),
            Aim::At(place) => {
                let [x, y] = on_stage(place);
                Target::Pos(Vec2::from_ints(x, y))
            }
        }
    }
}

fn give(key: &str, caster: &mut Client, victim: &mut Client) {
    let item = dotaoss_core::item_by_key(key).expect("a stock item");
    setup(caster, Cheat::Item { item });
    settle(caster, victim);
}

fn hero(key: &str) -> HeroId {
    dotaoss_core::hero_by_key(key).expect("a stock hero")
}

/// Whether a unit is of that name, be it a hero or a creep.
fn is_called(unit: &UnitView, key: &str) -> bool {
    let own = unit.template.and_then(|template| template.key());
    own == Some(key)
}

fn own_unit<'a>(player: &'a mut Client, key: &str) -> &'a UnitView {
    let mut units = player.frame().snapshot().units.iter();
    let own = units.find(|unit| is_called(unit, key));
    own.unwrap_or_else(|| panic!("no {key} is there"))
}

/// A place of the stage as one of the map.
fn on_stage([x, y]: [i32; 2]) -> [i32; 2] {
    on_map([STAGE[0] + x, STAGE[1] + y])
}

fn walk_to(place: [i32; 2]) -> Action {
    let [x, y] = on_stage(place);
    Action::Move(Vec2::from_ints(x, y))
}

pub(super) fn slot_of(hero: &UnitView, key: &str) -> AbilitySlot {
    let mut abilities = hero.abilities.iter();
    let slot = abilities
        .position(|own| dotaoss_core::ability_def(own.id).is_some_and(|def| def.key == key))
        .unwrap_or_else(|| panic!("the hero has no {key}"));
    AbilitySlot::new(u8::try_from(slot).expect("a slot")).expect("ability slot")
}

fn pocket_of(hero: &UnitView, key: &str) -> ItemSlot {
    let item = dotaoss_core::item_by_key(key);
    let mut items = hero.items.iter();
    let slot = items.position(|own| own.as_ref().map(|own| own.id) == item);
    ItemSlot::new(u8::try_from(slot.expect("an item of the hero")).expect("a slot"))
        .expect("item slot")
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
