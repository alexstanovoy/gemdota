//! What becomes of the looks of units: forms that modifiers give them, bodies that are gone for a
//! while, faces that move, and what the world shows of last hits and of marks on the map. Each is
//! recorded once and looked at in Playback, as every other match.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec,
    attacks::{order, settle, setup, teleport},
    spells::{Aim, STAGE, SpellStage, against, spell},
    world_actors::{hero, on_map, select_unit},
};
use crate::{Client, Server};
use dotaoss_proto::{Cheat, EventKind, Ping, PingAt, PingKind, Target, UnitKind, Vec2, WorldView};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use std::{fs, path::Path, sync::OnceLock};

pub mod copies;
pub mod rows;
pub mod worn;

const VIEWPORT: [u32; 2] = [1920, 1080];
/// Ticks played before the one looked at. As many each time, for what stands around to have come as
/// far.
const LEAD_TICKS: u32 = 6;
/// The seats of who casts and of who stands by.
const SEATS: [u8; 2] = [0, 1];
/// How far above the middle of the view the body is of who the camera looks at, in pixels.
const BODY_PIXELS: u32 = 18;

/// Milliseconds up to which a stage is played from before the order on.
const LONGEST_WATCHED: u32 = 2500;

/// A spell that changes what somebody looks like for a while.
#[derive(Clone, Copy, Debug)]
pub struct LookStage {
    pub spell: SpellStage,
    /// Whether it is the enemy that changes, and not who casts.
    changes_victim: bool,
    /// Milliseconds after the order when it is well under way, and when it is over.
    during: u32,
    after: u32,
    /// Whether the camera stays on the stage, for what is behind the body to be the same each time.
    /// It is on who changes otherwise.
    stays: bool,
}

/// When a [`LookStage`] is looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookMoment {
    Before,
    During,
    After,
}

impl LookMoment {
    pub const ALL: [Self; 3] = [Self::Before, Self::During, Self::After];
}

/// Of a caster by itself, whose spell lasts so many milliseconds in all.
const fn change(id: &'static str, caster: &'static str, during: u32, after: u32) -> LookStage {
    let spell = spell(id, caster, 0, Aim::Nothing, &[]);
    LookStage {
        spell: SpellStage {
            recorded: (after / 1000 + 2) * 30,
            ..spell
        },
        changes_victim: false,
        during,
        after,
        stays: false,
    }
}

/// Of an enemy close by.
const fn change_of_victim(stage: LookStage, stands: [i32; 2]) -> LookStage {
    LookStage {
        spell: against(aimed(stage.spell, Aim::Victim), stands),
        changes_victim: true,
        ..stage
    }
}

const fn aimed(stage: SpellStage, aim: Aim) -> SpellStage {
    SpellStage { aim, ..stage }
}

/// What modifiers turn units into.
pub const FORM_STAGES: [LookStage; 5] = [
    change(
        "dragon_knight_elder_dragon_form",
        "npc_dota_hero_dragon_knight",
        4000,
        62_000,
    ),
    change(
        "terrorblade_metamorphosis",
        "npc_dota_hero_terrorblade",
        4000,
        52_000,
    ),
    ROLLS_AWAY,
    change(
        "lone_druid_true_form",
        "npc_dota_hero_lone_druid",
        4000,
        27_500,
    ),
    change_of_victim(
        change("lion_voodoo", "npc_dota_hero_lion", 1500, 5000),
        [250, 0],
    ),
];

const ROLLS_AWAY: LookStage = change("bex_howling_mass", "npc_dota_hero_bex", 4000, 17_500);

/// What takes a body out of the world for a while, and last what leaves it where all can see it,
/// though nothing can touch it.
pub const BODY_STAGES: [LookStage; 3] = [
    LookStage {
        spell: aimed(RIKI.spell, Aim::At([200, 0])),
        stays: true,
        ..RIKI
    },
    change_of_victim(
        change(
            "obsidian_destroyer_astral_imprisonment",
            "npc_dota_hero_obsidian_destroyer",
            2000,
            6000,
        ),
        [250, 0],
    ),
    LookStage {
        changes_victim: false,
        stays: true,
        ..change_of_victim(
            change(
                "juggernaut_omni_slash",
                "npc_dota_hero_juggernaut",
                1200,
                6000,
            ),
            [250, 0],
        )
    },
];
const RIKI: LookStage = change("riki_tricks_of_the_trade", "npc_dota_hero_riki", 1200, 4000);

impl LookStage {
    /// Of its frame.
    #[must_use]
    pub fn name(&self, moment: LookMoment) -> String {
        format!("look_{}_{moment:?}", self.spell.id).to_lowercase()
    }

    #[must_use]
    pub fn spec(&self, moment: LookMoment, pack: &Path) -> FrameSpec {
        let after = match moment {
            LookMoment::Before => None,
            LookMoment::During => Some(self.during),
            LookMoment::After => Some(self.after),
        };
        let spec = match after {
            None => self.spell.spec_before(pack),
            Some(after) => self.spell.spec_after(after, pack),
        };
        // What a spell begins as it is cast shows only to who has seen that, and a body on the ground
        // only to who saw it fall.
        let from = match (moment, self.spell.falls_after()) {
            (LookMoment::During, _) if self.during <= LONGEST_WATCHED => spec.play_from_tick,
            (LookMoment::After, Some(falls)) => {
                let ordered = spec.tick - self.after * 30 / 1000;
                Some(ordered + falls - LEAD_TICKS)
            }
            _ => Some(spec.tick - LEAD_TICKS),
        };
        let camera = if self.stays {
            spec.camera
        } else {
            CameraTarget::FocusSeat(SEATS[usize::from(self.changes_victim)])
        };
        FrameSpec {
            id: self.name(moment),
            scene: CaptureScene::Playback { frames_per_tick: 1 },
            play_from_tick: from,
            fraction_q16: 0,
            camera,
            ..spec
        }
    }

    /// The bare ground at a place of the stage, long after the one of `FORM_STAGES` that rolls away
    /// has left it.
    #[must_use]
    pub fn ground(id: &str, at: [i32; 2], pack: &Path) -> FrameSpec {
        FrameSpec {
            id: format!("look_ground_{id}"),
            camera: CameraTarget::FocusPoint(at),
            ..ROLLS_AWAY.spec(LookMoment::After, pack)
        }
    }

    /// Whose looks change.
    #[must_use]
    pub fn subject(&self) -> &'static str {
        if self.changes_victim {
            SpellStage::VICTIM
        } else {
            self.spell.caster
        }
    }
}

/// The heroes whose faces are looked at, each by itself: the first ones for Radiant, the others for
/// Dire.
const FACES: [(&str, [i32; 2]); 4] = [
    ("npc_dota_hero_marci", [-4300, -4000]),
    ("npc_dota_hero_templar_assassin", [-3300, -3000]),
    ("npc_dota_hero_windrunner", [3100, 2500]),
    ("npc_dota_hero_vengefulspirit", [2500, 1900]),
];

/// A portrait: of who has just been selected, or of the hero of a player, which has played on.
#[derive(Clone, Copy, Debug)]
pub enum Portrait {
    Selected(&'static str),
    Playing {
        seat: u8,
        /// For so many ticks.
        shown: u32,
    },
}

/// Of the first player's hero.
const fn own(shown: u32) -> Portrait {
    Portrait::Playing {
        seat: SEATS[0],
        shown,
    }
}

/// Of the second player's.
const fn others(shown: u32) -> Portrait {
    Portrait::Playing {
        seat: SEATS[1],
        shown,
    }
}

pub const FACE_STAGES: [(&str, Portrait); 10] = [
    ("marci", Portrait::Selected(FACES[0].0)),
    ("templar_assassin", Portrait::Selected(FACES[1].0)),
    ("windrunner", Portrait::Selected(FACES[2].0)),
    ("vengefulspirit", Portrait::Selected(FACES[3].0)),
    ("bex", others(113)),
    ("bex_blinks", others(118)),
    ("bex_between_blinks", others(145)),
    ("monkey_king", own(170)),
    ("monkey_king_blinks", own(178)),
    ("monkey_king_looks_again", own(190)),
];

/// What the world shows in passing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    /// Just before the last hit, and as its coins fly.
    BeforeCoins,
    Coins,
    /// A mark on the ground, and once it is gone.
    Mark(PingKind),
    MarkGone,
}

pub const NEWS_STAGES: [(&str, News); 6] = [
    ("before_coins", News::BeforeCoins),
    ("coins", News::Coins),
    ("ping", News::Mark(PingKind::Regular)),
    ("ping_danger", News::Mark(PingKind::Danger)),
    ("ping_on_my_way", News::Mark(PingKind::OnMyWay)),
    ("ping_gone", News::MarkGone),
];
const MARKS: [PingKind; 3] = [PingKind::Regular, PingKind::Danger, PingKind::OnMyWay];

/// Where the marks are set, from the middle of the stage.
const MARKED: [i32; 2] = [STAGE[0] + 320, STAGE[1] + 220];
/// Out of sight of the stage.
const OFF_STAGE: [i32; 2] = [-5600, -5600];
/// Who takes the last hit, and has the face that moves the most by itself.
const HITTER: &str = "npc_dota_hero_monkey_king";
/// The second player's hero, whose face moves as much.
const WATCHER: &str = "npc_dota_hero_bex";
/// Ticks after the last hit or a mark at which it is looked at.
const NEWS_TICKS: u32 = 12;
/// Longer than any mark stays.
const MARK_TICKS: u32 = 30 * 8;

/// A spell whose reach shows while it waits for its aim, by its hero and the key it is cast with.
#[derive(Clone, Copy, Debug)]
pub struct AimStage {
    pub ability: &'static str,
    pub hero: &'static str,
    pub key: &'static str,
}

const fn aim(ability: &'static str, hero: &'static str, key: &'static str) -> AimStage {
    AimStage { ability, hero, key }
}

/// A line, a wedge and a circle.
pub const AIM_STAGES: [AimStage; 3] = [
    aim("pudge_meat_hook", "npc_dota_hero_pudge", "KeyQ"),
    aim("mars_gods_rebuke", "npc_dota_hero_mars", "KeyW"),
    aim(
        "obsidian_destroyer_sanity_eclipse",
        "npc_dota_hero_obsidian_destroyer",
        "KeyR",
    ),
];

/// Where the camera is when somebody aims, and where they stand.
#[must_use]
pub fn aim_places() -> [Vec2; 2] {
    let caster = [STAGE[0] - 250, STAGE[1]];
    [STAGE, caster].map(|at| {
        let [x, y] = on_map(at);
        Vec2::from_ints(x, y)
    })
}

struct Recording {
    replay: Vec<u8>,
    /// Where the hero of each of [`FACES`] stands.
    stands: [[i32; 2]; FACES.len()],
    faces: u32,
    fell: u32,
    marked: [u32; MARKS.len()],
}

fn recording() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(|| {
        let scratch = Scratch::new("looks");
        let path = scratch.join("match.drp");
        let recorded = play(&path);
        Recording {
            replay: fs::read(&path).expect("read the recording of faces and news"),
            ..recorded
        }
    })
}

/// The recorded match of faces and news.
#[must_use]
pub fn replay() -> &'static [u8] {
    &recording().replay
}

/// The tick on which a creep falls to a last hit in it.
#[must_use]
pub fn last_hit_tick() -> u32 {
    recording().fell
}

/// Every hero the stages need, by the keys their packs are asked for.
#[must_use]
pub fn staged_heroes() -> Vec<String> {
    let spells = FORM_STAGES.iter().chain(&BODY_STAGES);
    let spells = spells.chain(&copies::COPY_STAGES);
    let spells = spells.chain(&copies::COAT_STAGES);
    let spells = spells.chain(&worn::WORN_STAGES);
    let rows = rows::ROW_STAGES.iter().map(|row| &row.look);
    let casters = spells.chain(rows).map(|look| look.spell.caster);
    let faces = FACES.iter().map(|&(hero, _)| hero);
    let aiming = AIM_STAGES.iter().map(|stage| stage.hero);
    let heroes = casters.chain(faces).chain(aiming);
    let heroes = heroes.chain([HITTER, WATCHER, SpellStage::VICTIM]);
    heroes.map(str::to_owned).collect()
}

#[must_use]
pub fn face_spec(id: &str, portrait: Portrait, pack: &Path) -> FrameSpec {
    let recording = recording();
    let spec = match portrait {
        Portrait::Selected(hero) => {
            let index = FACES.iter().position(|&(own, _)| own == hero);
            let stands = recording.stands[index.expect("a hero with a face")];
            FrameSpec {
                pointer_steps: select_unit(BODY_PIXELS),
                ..playback(recording.faces, LEAD_TICKS, stands, pack)
            }
        }
        Portrait::Playing { seat, shown } => FrameSpec {
            camera: CameraTarget::FocusSeat(seat),
            ..playback(recording.faces, shown, on_map(OFF_STAGE), pack)
        },
    };
    FrameSpec {
        id: format!("face_{id}"),
        ..spec
    }
}

/// Places with overlays that lie over others, and with tall grass, by their names.
pub const GROUND_STAGES: [(&str, [i32; 2]); 5] = [
    ("base", [-6300, -5800]),
    ("river", [-1800, 1500]),
    ("lane", [-2500, -2100]),
    ("radiant", [-3900, -3500]),
    ("dire", [3700, 3300]),
];

/// The ground as a recording begins.
#[must_use]
pub fn ground_spec(id: &str, pack: &Path) -> FrameSpec {
    let mut stages = GROUND_STAGES.iter();
    let (id, place) = stages.find(|(own, _)| *own == id).expect("a known stage");
    FrameSpec {
        id: format!("ground_{id}"),
        perspective: CapturePerspective::RadiantPlayer,
        ..playback(recording().fell - 2, LEAD_TICKS, on_map(*place), pack)
    }
}

#[must_use]
pub fn news_spec(id: &str, pack: &Path) -> FrameSpec {
    let recording = recording();
    let mut stages = NEWS_STAGES.iter();
    let (id, news) = stages.find(|(own, _)| *own == id).expect("a known stage");
    let tick = match news {
        News::BeforeCoins => recording.fell - 2,
        News::Coins => recording.fell + NEWS_TICKS,
        News::Mark(kind) => {
            let index = MARKS.iter().position(|own| own == kind);
            recording.marked[index.expect("a mark that is set")] + NEWS_TICKS
        }
        News::MarkGone => recording.marked[MARKS.len() - 1] + MARK_TICKS,
    };
    FrameSpec {
        id: format!("news_{id}"),
        ..playback(tick, NEWS_TICKS + LEAD_TICKS, on_map(STAGE), pack)
    }
}

/// Plays so many ticks up to one of the match, looking at a place of the simulation.
fn playback(tick: u32, lead: u32, looks: [i32; 2], pack: &Path) -> FrameSpec {
    FrameSpec {
        id: String::new(),
        scene: CaptureScene::Playback { frames_per_tick: 1 },
        replay_path: None,
        replay_bytes: Some(recording().replay.clone()),
        pack_dir: pack.to_path_buf(),
        tick,
        play_from_tick: Some(tick - lead),
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport: VIEWPORT,
        camera: CameraTarget::FocusPoint(looks),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

/// The recording is whole once the server is gone.
fn play(path: &Path) -> Recording {
    let server = Server::match_cheats_recording(path.to_path_buf());
    let mut players = server.playing([hero(HITTER), hero(WATCHER)]);
    let [radiant, dire] = &mut players;
    setup(radiant, Cheat::AllVision { on: true });
    setup(radiant, Cheat::StartGame);
    setup(radiant, Cheat::CreepSpawning { on: false });
    setup(radiant, Cheat::TimeOfDay { night: false });
    setup(radiant, Cheat::Levels { count: 24 });
    settle(radiant, dire);
    let place = |at| {
        let [x, y] = on_map(at);
        Vec2::from_ints(x, y)
    };
    for (index, (key, at)) in FACES.into_iter().enumerate() {
        let created = Cheat::CreateHero {
            hero: hero(key),
            enemy: index >= FACES.len() / 2,
            at: place(at),
        };
        setup(radiant, created);
    }
    setup(radiant, teleport(on_map(OFF_STAGE)));
    // As long as the longest look at a face.
    for _ in 0..9 * 30 {
        Client::step(radiant, dire);
    }
    let faces = radiant.frame().header().tick;
    let stands = FACES.map(|(key, _)| stand(radiant.frame().snapshot(), key));

    let marked = MARKS.map(|kind| {
        let ping = Ping {
            kind,
            at: PingAt::Spot(place(MARKED)),
        };
        radiant.act(Input::Ping(ping));
        let tick = radiant.frame().header().tick + 1;
        for _ in 0..MARK_TICKS {
            Client::step(radiant, dire);
        }
        tick
    });
    // Place Monkey King within his 300-unit attack range so he takes the last hit from afar
    // instead of letting the melee creep walk in next to his golden staff.
    setup(radiant, teleport(on_map([STAGE[0] + 320, STAGE[1]])));
    let fell = take_last_hit(radiant, dire, place(STAGE));
    for _ in 0..2 * NEWS_TICKS {
        Client::step(radiant, dire);
    }
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    Recording {
        replay: Vec::new(),
        stands,
        faces,
        fell,
        marked,
    }
}

fn stand(view: &WorldView, key: &str) -> [i32; 2] {
    let mut units = view.units.iter();
    let unit = units.find(|unit| unit.hero == Some(hero(key)));
    let unit = unit.unwrap_or_else(|| panic!("{key} on the stage"));
    [unit.pos.x.to_int(), unit.pos.y.to_int()]
}

/// Has the first player kill a creep in the middle of the stage, and tells the tick it fell on.
fn take_last_hit(radiant: &mut Client, dire: &mut Client, at: Vec2) -> u32 {
    /// Longer than a hero of the highest level takes over one creep.
    const MOST_TICKS: u32 = 300;
    setup(radiant, Cheat::CreateCreeps { enemy: true, at });
    settle(radiant, dire);
    let creep = {
        let mut units = radiant.frame().snapshot().units.iter();
        let creep = units.find(|unit| unit.kind == UnitKind::CreepMelee);
        creep.expect("a creep on the stage").id
    };
    order(radiant, Action::Attack(Target::Unit(creep)));
    for _ in 0..MOST_TICKS {
        let mut fell = false;
        Client::step_observing(radiant, dire, |tick| {
            fell |= tick
                .facts()
                .any(|fact| matches!(fact.event(), EventKind::Died { unit, .. } if *unit == creep));
        });
        if fell {
            order(radiant, Action::Stop);
            return radiant.frame().header().tick;
        }
    }
    panic!("the creep outlived the hero's patience");
}
