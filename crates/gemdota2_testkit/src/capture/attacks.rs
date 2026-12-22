//! Auto-attack stages: one attacker and one target on a clear mid-lane mark, recorded from a
//! real server match and sampled at windup, flight and impact.
//!
//! The windup, launch and impact ticks are read from the authoritative view, never assumed, so
//! a stage stays valid when attack timings change.
use super::{CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec};
use crate::{Client, Server, capture::cases::MID_CENTER};
use dotaoss_proto::{
    Cheat, EntityId, HeroId, Target, Team, Ticks, UnitActionPhase, UnitKind, UnitView, Vec2,
    WorldView,
};
use gemdota2_engine::api::{Action, Input, Phase};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

/// The size the game was filmed at.
const VIEWPORT: [u32; 2] = [1920, 1080];
/// Longest wait for the staged attack to land, in ticks.
const MAX_ATTACK_TICKS: u32 = 150;
/// Ticks recorded after the hit, so the impact effects have a future to play into.
const AFTERMATH_TICKS: u32 = 36;
/// Ticks played before the windup: the attacker is not on its mark yet.
const LEAD_TICKS: u32 = 4;
/// The game was filmed at a fifth of its speed or less. What is to be looked at beside that is drawn
/// as often: some streaks are as long as their particle flies in a frame.
const FILMED_FRAMES_PER_TICK: u8 = 10;
/// Ticks everyone filmed had stood idle by the windup, as told from how the target breathes.
const FILMED_IDLE_TICKS: u32 = 51;
/// Ticks until what was asked for has come to pass.
const SETTLE_TICKS: u32 = 3;
/// Long enough for a hero to turn right around.
const TURN_TICKS: u32 = 15;
/// Longer than any staged attack takes.
const STUN_TICKS: u32 = 2 * MAX_ATTACK_TICKS;
/// Open ground by the middle of the map, out of every tower's reach.
const OPEN_GROUND: [i32; 2] = [MID_CENTER - 240, MID_CENTER - 350];

/// Who is on a side of a staged attack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fighter {
    Hero(HeroId),
    /// The outermost tower of a lane.
    Tower(Team, Lane),
    /// A melee creep, stunned where it stands.
    Creep(Team),
}

/// By the index the map gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Lane {
    Middle,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug)]
pub struct AttackStage {
    pub id: &'static str,
    pub attacker: Fighter,
    pub target: Fighter,
    /// From the attacker to its target, in world units.
    pub reach: [i32; 2],
    /// Ticks the last one takes longer to come to its mark: the hero that attacks, or whom a tower
    /// does. The attack begins there and then, and which of its swings a hero shows hangs on when.
    wait: u32,
    pub pictures: Option<GamePictures>,
}

/// The pictures of build 7029 a stage is looked at beside.
#[derive(Clone, Copy, Debug)]
pub struct GamePictures {
    /// Of the reference set.
    pub folder: &'static str,
    /// The frame nearest to each of [`AttackMoment::ALL`].
    pub frames: [&'static str; 3],
}

const AXE: Fighter = Fighter::Hero(HeroId::AXE);

/// A hero against Axe on open ground, as it was filmed.
const fn duel(
    id: &'static str,
    hero: HeroId,
    reach: i32,
    wait: u32,
    pictures: GamePictures,
) -> AttackStage {
    AttackStage {
        id,
        attacker: Fighter::Hero(hero),
        target: AXE,
        reach: [reach, 0],
        wait,
        pictures: Some(pictures),
    }
}

/// Towers, a dark-smoke caster, a fire caster, a modelled arrow, a bullet, a windup that glows in
/// the hand, a missile of plain light, a bolt that covers its target in sparks and the weapon a
/// hero has in a slot: between them they draw every renderer class and every blend an attack
/// uses, and read every point an attack is given.
pub const ATTACK_STAGES: [AttackStage; 10] = [
    AttackStage {
        id: "radiant_tower",
        attacker: Fighter::Tower(Team::Radiant, Lane::Middle),
        target: AXE,
        reach: [360, 340],
        wait: 53,
        pictures: Some(GamePictures {
            folder: "01_radiant_tower",
            frames: ["f07_g0580ms", "f11_g0940ms", "f25_g1220ms"],
        }),
    },
    AttackStage {
        id: "dire_tower",
        attacker: Fighter::Tower(Team::Dire, Lane::Middle),
        target: AXE,
        reach: [-360, -340],
        wait: 53,
        pictures: Some(GamePictures {
            folder: "02_dire_tower",
            frames: ["f13_g0620ms", "f11_g0940ms", "f27_g1320ms"],
        }),
    },
    duel(
        "shadow_fiend",
        HeroId::SHADOW_FIEND,
        500,
        53,
        GamePictures {
            folder: "03_shadow_fiend",
            frames: ["f13_g0620ms", "f18_g0870ms", "f13_g1110ms"],
        },
    ),
    duel(
        "lina",
        HeroId::LINA,
        560,
        53,
        GamePictures {
            folder: "04_lina",
            frames: ["f09_g0798ms", "f11_g0990ms", "f14_g1278ms"],
        },
    ),
    duel(
        "drow_ranger",
        HeroId::DROW_RANGER,
        560,
        53,
        GamePictures {
            folder: "05_drow_ranger",
            frames: ["f07_g0570ms", "f10_g0840ms", "f12_g1020ms"],
        },
    ),
    duel(
        "muerta",
        HeroId::MUERTA,
        560,
        60,
        GamePictures {
            folder: "06_muerta",
            frames: ["f16_g0475ms", "f19_g0550ms", "f23_g0650ms"],
        },
    ),
    duel(
        "lone_druid",
        HeroId::LONE_DRUID,
        500,
        56,
        GamePictures {
            folder: "07_lone_druid",
            frames: ["f17_g0500ms", "f23_g0650ms", "f32_g0875ms"],
        },
    ),
    duel(
        "bex",
        HeroId::BEX,
        560,
        53,
        GamePictures {
            folder: "08_bex",
            frames: ["f23_g0650ms", "f33_g0900ms", "f43_g1150ms"],
        },
    ),
    duel(
        "razor",
        HeroId::RAZOR,
        460,
        53,
        GamePictures {
            folder: "09_razor",
            frames: ["f15_g0450ms", "f20_g0575ms", "f25_g0700ms"],
        },
    ),
    duel(
        "huskar",
        HeroId::HUSKAR,
        400,
        53,
        GamePictures {
            folder: "10_huskar",
            frames: ["f19_g0550ms", "f26_g0725ms", "f33_g0900ms"],
        },
    ),
];

/// Attacks to measure rather than look at: by a tower turned another way, and on targets missiles
/// come nearer to and less near than to a hero.
pub const MEASURED_STAGES: [AttackStage; 3] = [
    AttackStage {
        id: "turned_tower",
        attacker: Fighter::Tower(Team::Radiant, Lane::Top),
        target: AXE,
        reach: [360, 340],
        wait: 0,
        pictures: None,
    },
    AttackStage {
        id: "on_tower",
        attacker: Fighter::Hero(HeroId::SHADOW_FIEND),
        target: Fighter::Tower(Team::Dire, Lane::Middle),
        reach: [500, 0],
        wait: 0,
        pictures: None,
    },
    AttackStage {
        id: "on_creep",
        attacker: Fighter::Hero(HeroId::SHADOW_FIEND),
        target: Fighter::Creep(Team::Dire),
        reach: [500, 0],
        wait: 0,
        pictures: None,
    },
];

/// Every hero a stage draws, by its asset key.
#[must_use]
pub fn staged_heroes() -> Vec<String> {
    ATTACK_STAGES
        .iter()
        .flat_map(|stage| [stage.attacker, stage.target])
        .filter_map(|fighter| match fighter {
            Fighter::Hero(hero) => dotaoss_core::hero_def(hero),
            Fighter::Tower(..) | Fighter::Creep(_) => None,
        })
        .map(|def| def.key.to_owned())
        .collect()
}

/// A recorded stage and the ticks its first attack went through.
#[derive(Clone, Debug)]
pub struct AttackRecording {
    pub replay: Vec<u8>,
    /// Where the attacker and its target stand.
    pub from: [f32; 2],
    pub to: [f32; 2],
    pub windup_tick: u32,
    pub launch_tick: u32,
    /// The first tick the missile is gone.
    pub impact_tick: u32,
}

/// What keeps a windup from its release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interruption {
    /// The attacker is told to stop.
    CalledOff,
    AttackerDies,
    TargetDies,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttackMoment {
    /// The last tick before release.
    Windup,
    Flight,
    /// Shortly after the hit, while its end cap plays.
    Impact,
}

impl AttackMoment {
    pub const ALL: [Self; 3] = [Self::Windup, Self::Flight, Self::Impact];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Windup => "windup",
            Self::Flight => "flight",
            Self::Impact => "impact",
        }
    }
}

impl AttackRecording {
    /// The middle of the stage.
    #[must_use]
    pub fn focus(&self) -> [i32; 2] {
        [0, 1].map(|axis| f32::midpoint(self.from[axis], self.to[axis]) as i32)
    }

    #[must_use]
    pub fn tick_of(&self, moment: AttackMoment) -> u32 {
        match moment {
            AttackMoment::Windup => self.launch_tick - 1,
            AttackMoment::Flight => u32::midpoint(self.launch_tick, self.impact_tick),
            AttackMoment::Impact => self.impact_tick + 1,
        }
    }
}

impl AttackStage {
    /// The game's picture of a moment, below the directory of the reference set.
    #[must_use]
    pub fn picture(&self, moment: AttackMoment) -> Option<PathBuf> {
        let pictures = self.pictures?;
        let frame = pictures.frames[moment as usize];
        Some(Path::new(pictures.folder).join(format!("{frame}.png")))
    }

    /// The stage's match, recorded once per process.
    pub fn recording(&self) -> AttackRecording {
        static RECORDINGS: OnceLock<Mutex<Vec<(&'static str, AttackRecording)>>> = OnceLock::new();
        let mut done = RECORDINGS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, recording)) = done.iter().find(|(id, _)| *id == self.id) {
            return recording.clone();
        }
        let recording = self.record("whole", |radiant, dire, attacker| {
            watch_attack(radiant, dire, attacker)
        });
        done.push((self.id, recording.clone()));
        recording
    }

    /// The same match with something in the way of the attack `after` ticks into its windup. The
    /// recording's `launch_tick` is the first tick the attacker winds up no more, its
    /// `impact_tick` the one its missile would have landed by.
    #[must_use]
    pub fn interrupted(&self, by: Interruption, after: u32) -> AttackRecording {
        let whole = self.recording();
        self.record(&format!("{by:?}"), |radiant, dire, attacker| {
            let windup = watch_windup(radiant, dire, attacker);
            for _ in 0..after {
                Client::step(radiant, dire);
            }
            let (player, action) = match by {
                Interruption::CalledOff => (&mut *radiant, Action::Stop),
                Interruption::AttackerDies => (&mut *radiant, Action::Setup(Cheat::Suicide)),
                Interruption::TargetDies => (
                    self.target_side(radiant, dire),
                    Action::Setup(Cheat::Suicide),
                ),
            };
            order(player, action);
            (
                windup,
                watch_windup_end(radiant, dire, attacker),
                whole.impact_tick,
            )
        })
    }

    #[must_use]
    pub fn spec(&self, moment: AttackMoment, pack: &Path) -> FrameSpec {
        let recording = self.recording();
        let mut spec = self.spec_at(&recording, recording.tick_of(moment), pack);
        spec.id = format!("attack_{}_{}", self.id, moment.name());
        spec
    }

    /// A moment to be looked at beside the game's picture of it. An idle starts over when it comes
    /// into view, so the playback starts as long before the windup as everyone had stood by then.
    #[must_use]
    pub fn spec_as_filmed(&self, moment: AttackMoment, pack: &Path) -> FrameSpec {
        let mut spec = self.spec(moment, pack);
        spec.scene = CaptureScene::Playback {
            frames_per_tick: FILMED_FRAMES_PER_TICK,
        };
        let windup = self.recording().windup_tick;
        spec.play_from_tick = Some(windup.saturating_sub(FILMED_IDLE_TICKS));
        spec
    }

    /// Plays from just before the windup, so every effect is born at its own time.
    #[must_use]
    pub fn spec_at(&self, recording: &AttackRecording, tick: u32, pack: &Path) -> FrameSpec {
        FrameSpec {
            id: format!("attack_{}_t{tick:05}", self.id),
            scene: CaptureScene::Playback { frames_per_tick: 1 },
            replay_path: None,
            replay_bytes: Some(recording.replay.clone()),
            pack_dir: pack.to_path_buf(),
            tick,
            play_from_tick: Some(recording.windup_tick.saturating_sub(LEAD_TICKS)),
            fraction_q16: 0,
            perspective: CapturePerspective::Spectator,
            viewport: VIEWPORT,
            camera: CameraTarget::FocusPoint(recording.focus()),
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: CaptureBatching::Indirect,
        }
    }

    /// Records the stage while `watch` steps it through the attack, which it gives the windup,
    /// launch and impact ticks of.
    fn record(
        &self,
        take: &str,
        watch: impl FnOnce(&mut Client, &mut Client, EntityId) -> (u32, u32, u32),
    ) -> AttackRecording {
        let path = env::temp_dir().join(format!(
            "gemdota2_attack_{}_{take}_{}.drp",
            self.id,
            std::process::id()
        ));
        if path.exists() {
            fs::remove_file(&path).expect("clear a stale attack recording");
        }
        let ([from, to], [windup_tick, launch_tick, impact_tick]) = self.play(&path, watch);
        let replay = fs::read(&path).expect("read the attack recording");
        fs::remove_file(&path).expect("remove the attack recording");
        AttackRecording {
            replay,
            from,
            to,
            windup_tick,
            launch_tick,
            impact_tick,
        }
    }

    fn play(
        &self,
        path: &Path,
        watch: impl FnOnce(&mut Client, &mut Client, EntityId) -> (u32, u32, u32),
    ) -> ([[f32; 2]; 2], [u32; 3]) {
        let server = Server::solo_cheats_recording(path.to_path_buf());
        // A hero of either side: the fighter, or whoever fills the seat.
        let [mut radiant, mut dire] = server.playing(match (self.attacker, self.target) {
            (Fighter::Hero(hero), Fighter::Hero(other)) => [hero, other],
            (Fighter::Hero(hero), _) => [hero, HeroId::AXE],
            (_, _) if self.is_against_dire() => [HeroId::SHADOW_FIEND, HeroId::AXE],
            (_, _) => [HeroId::AXE, HeroId::SHADOW_FIEND],
        });
        setup(&mut radiant, Cheat::StartGame);
        setup(&mut radiant, Cheat::AllVision { on: true });
        setup(&mut radiant, Cheat::CreepSpawning { on: false });
        Client::step(&mut radiant, &mut dire);

        let target = self.place_target(&mut radiant, &mut dire);
        if let Fighter::Hero(_) = self.attacker {
            let [x, y] = position(radiant.frame().snapshot(), target).map(|v| v as i32);
            self.wait_for_last(&mut radiant, &mut dire);
            let mark = teleport([x - self.reach[0], y - self.reach[1]]);
            setup(&mut radiant, mark);
            settle(&mut radiant, &mut dire);
            order(&mut radiant, Action::Attack(Target::Unit(target)));
        }
        let view = radiant.frame().snapshot();
        let attacker = find(view, self.attacker);
        let [from, to] = [attacker, target].map(|unit| position(view, unit));
        let (windup, launch, impact) = watch(&mut radiant, &mut dire, attacker);
        for _ in 0..AFTERMATH_TICKS {
            Client::step(&mut radiant, &mut dire);
        }
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        ([from, to], [windup, launch, impact])
    }

    fn is_against_dire(&self) -> bool {
        !matches!(self.attacker, Fighter::Tower(Team::Dire, _))
    }

    /// The player of the unit attacked, or of a hero of its side.
    fn target_side<'a>(&self, radiant: &'a mut Client, dire: &'a mut Client) -> &'a mut Client {
        if self.is_against_dire() {
            dire
        } else {
            radiant
        }
    }

    /// Puts the target on its mark, or finds it where it stands.
    fn place_target(&self, radiant: &mut Client, dire: &mut Client) -> EntityId {
        let [x, y] = match self.attacker {
            Fighter::Tower(..) => {
                let view = radiant.frame().snapshot();
                position(view, find(view, self.attacker)).map(|v| v as i32)
            }
            _ => [0, 1].map(|axis| OPEN_GROUND[axis] - self.reach[axis] / 2),
        };
        let mark = [x + self.reach[0], y + self.reach[1]];
        match self.target {
            Fighter::Hero(_) => {
                self.turn_target(radiant, dire);
                if let Fighter::Tower(..) = self.attacker {
                    order(self.target_side(radiant, dire), Action::Stop);
                    self.wait_for_last(radiant, dire);
                }
                let side = self.target_side(radiant, dire);
                setup(side, teleport(mark));
                order(side, Action::Stop);
                settle(radiant, dire);
                let view = radiant.frame().snapshot();
                self.assert_turned(view, find(view, self.target));
            }
            Fighter::Creep(_) => {
                let at = Vec2::from_ints(mark[0], mark[1]);
                setup(radiant, Cheat::CreateCreeps { enemy: true, at });
                settle(radiant, dire);
                let creep = find(radiant.frame().snapshot(), self.target);
                setup(
                    radiant,
                    Cheat::Stun {
                        target: Target::Unit(creep),
                        ticks: Ticks::new(STUN_TICKS),
                    },
                );
                settle(radiant, dire);
            }
            Fighter::Tower(..) => {}
        }
        find(radiant.frame().snapshot(), self.target)
    }

    fn wait_for_last(&self, radiant: &mut Client, dire: &mut Client) {
        for _ in 0..self.wait {
            Client::step(radiant, dire);
        }
    }

    /// Turns the target along the map's X, as units are created, out of everyone's reach. It keeps
    /// facing there when it is put on its mark.
    fn turn_target(&self, radiant: &mut Client, dire: &mut Client) {
        setup(self.target_side(radiant, dire), teleport(OPEN_GROUND));
        let ahead = Vec2::from_ints(OPEN_GROUND[0] + 500, OPEN_GROUND[1]);
        order(self.target_side(radiant, dire), Action::Move(ahead));
        for _ in 0..TURN_TICKS {
            Client::step(radiant, dire);
        }
    }

    #[track_caller]
    fn assert_turned(&self, view: &WorldView, target: EntityId) {
        let target = view.units.iter().find(|u| u.id == target);
        let brads = target
            .expect("the staged target")
            .facing
            .brads
            .cast_signed();
        let degrees = f32::from(brads) * 360.0 / 65536.0;
        assert!(
            degrees.abs() < 1.0,
            "the {} stage's target faces {degrees}",
            self.id
        );
    }
}

fn find(view: &WorldView, fighter: Fighter) -> EntityId {
    let is_it = |unit: &&UnitView| match fighter {
        Fighter::Hero(hero) => unit.hero == Some(hero),
        Fighter::Tower(team, lane) => {
            let key = dotaoss_core::tower_key(team, lane as u8, 1);
            unit.template.and_then(|template| template.key()) == key
        }
        Fighter::Creep(team) => unit.kind == UnitKind::CreepMelee && unit.team == team,
    };
    let unit = view.units.iter().find(is_it);
    unit.unwrap_or_else(|| panic!("{fighter:?} is not there"))
        .id
}

fn position(view: &WorldView, unit: EntityId) -> [f32; 2] {
    let unit = view.units.iter().find(|u| u.id == unit);
    let at = unit.expect("a staged unit").pos;
    [at.x, at.y].map(|v| v.raw as f32 / 65536.0)
}

fn is_winding_up(view: &WorldView, attacker: EntityId) -> bool {
    view.units.iter().any(|u| {
        u.id == attacker
            && u.action_phase
                .is_some_and(|p| p.phase == UnitActionPhase::AttackWindup)
    })
}

/// Steps the match to the attacker's first windup.
fn watch_windup(radiant: &mut Client, dire: &mut Client, attacker: EntityId) -> u32 {
    for _ in 0..MAX_ATTACK_TICKS {
        if is_winding_up(radiant.frame().snapshot(), attacker) {
            return radiant.frame().header().tick;
        }
        Client::step(radiant, dire);
    }
    panic!("the staged attack never began");
}

fn has_missile(view: &WorldView, attacker: EntityId) -> bool {
    let mut missiles = view.projectiles.iter();
    missiles.any(|p| p.source == Some(attacker) && p.inflictor.is_none())
}

/// Steps the match to the end of the attacker's windup, which must not be its release.
fn watch_windup_end(radiant: &mut Client, dire: &mut Client, attacker: EntityId) -> u32 {
    for _ in 0..MAX_ATTACK_TICKS {
        let view = radiant.frame().snapshot();
        assert!(
            !has_missile(view, attacker),
            "the interruption came too late"
        );
        if !is_winding_up(view, attacker) {
            return radiant.frame().header().tick;
        }
        Client::step(radiant, dire);
    }
    panic!("the interrupted windup never ended");
}

/// Steps the match through the attacker's first complete attack.
fn watch_attack(radiant: &mut Client, dire: &mut Client, attacker: EntityId) -> (u32, u32, u32) {
    let (mut windup, mut launch) = (None, None);
    for _ in 0..MAX_ATTACK_TICKS {
        let tick = radiant.frame().header().tick;
        let view = radiant.frame().snapshot();
        let winding = is_winding_up(view, attacker);
        let flying = has_missile(view, attacker);
        match (windup, launch) {
            (None, _) if winding => windup = Some(tick),
            (Some(_), None) if flying => launch = Some(tick),
            (Some(windup), Some(launch)) if !flying => return (windup, launch, tick),
            _ => {}
        }
        Client::step(radiant, dire);
    }
    panic!("the staged attack never landed (windup {windup:?}, launch {launch:?})");
}

pub(super) fn settle(radiant: &mut Client, dire: &mut Client) {
    for _ in 0..SETTLE_TICKS {
        Client::step(radiant, dire);
    }
}

pub(super) fn setup(client: &mut Client, cheat: Cheat) {
    order(client, Action::Setup(cheat));
}

pub(super) fn order(client: &mut Client, action: Action) {
    let stamp = client.frame().presented();
    client.act(Input::Play(stamp, action));
}

pub(super) fn teleport([x, y]: [i32; 2]) -> Cheat {
    Cheat::Teleport {
        at: Vec2::from_ints(x, y),
    }
}
