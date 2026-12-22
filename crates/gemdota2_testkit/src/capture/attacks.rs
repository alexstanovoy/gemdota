//! Auto-attack stages: one attacker and one target on a clear mid-lane mark, recorded from a
//! real server match and sampled at windup, flight and impact.
//!
//! The windup, launch and impact ticks are read from the authoritative view, never assumed, so
//! a stage stays valid when attack timings change.
use super::{CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec};
use crate::{Client, Server, capture::cases::MID_CENTER};
use dotaoss_proto::{
    Cheat, EntityId, HeroId, Target, Team, UnitActionPhase, UnitKind, Vec2, WorldView,
};
use gemdota2_engine::api::{Action, Input, Phase};
use std::{
    env, fs,
    path::Path,
    sync::{Mutex, OnceLock},
};

/// Longest wait for the staged attack to land, in ticks.
const MAX_ATTACK_TICKS: u32 = 150;
/// Ticks recorded after the hit, so the impact effects have a future to play into.
const AFTERMATH_TICKS: u32 = 36;
/// Ticks of the aftermath a review strip shows.
const STRIP_AFTERMATH_TICKS: u32 = 8;
/// Ticks played before the windup: the attacker is not on its mark yet.
const LEAD_TICKS: u32 = 4;
/// Long enough for a hero to turn right around.
const TURN_TICKS: u32 = 15;
/// Open ground by the middle of the map, out of every tower's reach.
const OPEN_GROUND: [i32; 2] = [MID_CENTER - 240, MID_CENTER - 350];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attacker {
    Hero(HeroId),
    MidTower(Team),
}

#[derive(Clone, Copy, Debug)]
pub struct AttackStage {
    pub id: &'static str,
    pub attacker: Attacker,
    /// From the attacker to its target, in world units.
    reach: [i32; 2],
}

/// Towers, a dark-smoke caster, a fire caster, a modelled arrow, a bullet, a windup that glows in
/// the hand, a missile of plain light, a bolt that covers its target in sparks and the weapon a
/// hero has in a slot: between them they draw every renderer class and every blend an attack
/// uses, and read every point an attack is given.
pub const ATTACK_STAGES: [AttackStage; 10] = [
    AttackStage {
        id: "radiant_tower",
        attacker: Attacker::MidTower(Team::Radiant),
        reach: [360, 340],
    },
    AttackStage {
        id: "dire_tower",
        attacker: Attacker::MidTower(Team::Dire),
        reach: [-360, -340],
    },
    AttackStage {
        id: "shadow_fiend",
        attacker: Attacker::Hero(HeroId::SHADOW_FIEND),
        reach: [500, 0],
    },
    AttackStage {
        id: "lina",
        attacker: Attacker::Hero(HeroId::LINA),
        reach: [560, 0],
    },
    AttackStage {
        id: "drow_ranger",
        attacker: Attacker::Hero(HeroId::DROW_RANGER),
        reach: [560, 0],
    },
    AttackStage {
        id: "muerta",
        attacker: Attacker::Hero(HeroId::MUERTA),
        reach: [560, 0],
    },
    AttackStage {
        id: "lone_druid",
        attacker: Attacker::Hero(HeroId::LONE_DRUID),
        reach: [500, 0],
    },
    AttackStage {
        id: "bex",
        attacker: Attacker::Hero(HeroId::BEX),
        reach: [560, 0],
    },
    AttackStage {
        id: "razor",
        attacker: Attacker::Hero(HeroId::RAZOR),
        reach: [460, 0],
    },
    AttackStage {
        id: "huskar",
        attacker: Attacker::Hero(HeroId::HUSKAR),
        reach: [400, 0],
    },
];

/// Every hero a stage draws, by its asset key.
#[must_use]
pub fn staged_heroes() -> Vec<String> {
    ATTACK_STAGES
        .iter()
        .filter_map(|stage| match stage.attacker {
            Attacker::Hero(hero) => Some(hero),
            Attacker::MidTower(_) => None,
        })
        .chain([HeroId::AXE])
        .filter_map(dotaoss_core::hero_def)
        .map(|def| def.key.to_owned())
        .collect()
}

/// A recorded stage and the ticks its first attack went through.
#[derive(Clone, Debug)]
pub struct AttackRecording {
    pub replay: Vec<u8>,
    pub focus: [i32; 2],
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
            let stamp = player.frame().presented();
            player.act(Input::Play(stamp, action));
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

    /// A picture a tick from windup to aftermath, for review beside the real game: that was filmed
    /// at 60 frames a second and a fifth of its speed, ten frames a tick. Played from the windup
    /// itself, who has two attacks throws with the arm the film shows.
    #[must_use]
    pub fn strip(&self, pack: &Path) -> Vec<FrameSpec> {
        let recording = self.recording();
        (recording.windup_tick..recording.impact_tick + STRIP_AFTERMATH_TICKS)
            .map(|tick| FrameSpec {
                scene: CaptureScene::Playback {
                    frames_per_tick: 10,
                },
                play_from_tick: Some(recording.windup_tick),
                viewport: [1920, 1080],
                ..self.spec_at(&recording, tick, pack)
            })
            .collect()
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
            viewport: super::cases::DEFAULT_VIEWPORT,
            camera: CameraTarget::FocusPoint(recording.focus),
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
        let (focus, [windup_tick, launch_tick, impact_tick]) = self.play(&path, watch);
        let replay = fs::read(&path).expect("read the attack recording");
        fs::remove_file(&path).expect("remove the attack recording");
        AttackRecording {
            replay,
            focus,
            windup_tick,
            launch_tick,
            impact_tick,
        }
    }

    fn play(
        &self,
        path: &Path,
        watch: impl FnOnce(&mut Client, &mut Client, EntityId) -> (u32, u32, u32),
    ) -> ([i32; 2], [u32; 3]) {
        let server = Server::solo_cheats_recording(path.to_path_buf());
        // The target sits on the side the attacker is against.
        let [mut radiant, mut dire] = server.playing(match self.attacker {
            Attacker::Hero(hero) => [hero, HeroId::AXE],
            Attacker::MidTower(Team::Dire) => [HeroId::AXE, HeroId::SHADOW_FIEND],
            Attacker::MidTower(_) => [HeroId::SHADOW_FIEND, HeroId::AXE],
        });
        setup(&mut radiant, Cheat::StartGame);
        setup(&mut radiant, Cheat::AllVision { on: true });
        setup(&mut radiant, Cheat::CreepSpawning { on: false });
        Client::step(&mut radiant, &mut dire);
        self.turn_target(&mut radiant, &mut dire);

        let from = match self.attacker {
            Attacker::Hero(_) => {
                let [x, y] = OPEN_GROUND;
                let at = [x - self.reach[0] / 2, y - self.reach[1] / 2];
                setup(&mut radiant, teleport(at));
                at
            }
            Attacker::MidTower(team) => mid_tower(radiant.frame().snapshot(), team),
        };
        let to = [from[0] + self.reach[0], from[1] + self.reach[1]];
        let target_side = self.target_side(&mut radiant, &mut dire);
        setup(target_side, teleport(to));
        let stamp = target_side.frame().presented();
        target_side.act(Input::Play(stamp, Action::Stop));
        for _ in 0..3 {
            Client::step(&mut radiant, &mut dire);
        }
        let view = radiant.frame().snapshot();
        let attacker = self.attacker_id(view);
        let target = hero_id(view, HeroId::AXE);
        self.assert_turned(view, target);
        if matches!(self.attacker, Attacker::Hero(_)) {
            let stamp = radiant.frame().presented();
            radiant.act(Input::Play(stamp, Action::Attack(Target::Unit(target))));
        }
        let (windup, launch, impact) = watch(&mut radiant, &mut dire, attacker);
        for _ in 0..AFTERMATH_TICKS {
            Client::step(&mut radiant, &mut dire);
        }
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        let focus = [(from[0] + to[0]) / 2, (from[1] + to[1]) / 2];
        (focus, [windup, launch, impact])
    }

    /// The player of the unit attacked.
    fn target_side<'a>(&self, radiant: &'a mut Client, dire: &'a mut Client) -> &'a mut Client {
        if self.attacker == Attacker::MidTower(Team::Dire) {
            radiant
        } else {
            dire
        }
    }

    /// Turns the target along the map's X, as units are created, out of everyone's reach. It keeps
    /// facing there when it is put on its mark.
    fn turn_target(&self, radiant: &mut Client, dire: &mut Client) {
        let target = self.target_side(radiant, dire);
        setup(target, teleport(OPEN_GROUND));
        let stamp = target.frame().presented();
        let ahead = Vec2::from_ints(OPEN_GROUND[0] + 500, OPEN_GROUND[1]);
        target.act(Input::Play(stamp, Action::Move(ahead)));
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

    fn attacker_id(&self, view: &WorldView) -> EntityId {
        match self.attacker {
            Attacker::Hero(hero) => hero_id(view, hero),
            Attacker::MidTower(team) => {
                let at = mid_tower(view, team);
                view.units
                    .iter()
                    .find(|u| u.kind == UnitKind::Tower && whole(u.pos) == at)
                    .expect("the mid tower")
                    .id
            }
        }
    }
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

fn setup(client: &mut Client, cheat: Cheat) {
    let stamp = client.frame().presented();
    client.act(Input::Play(stamp, Action::Setup(cheat)));
}

fn teleport([x, y]: [i32; 2]) -> Cheat {
    Cheat::Teleport {
        at: Vec2::from_ints(x, y),
    }
}

fn whole(pos: Vec2) -> [i32; 2] {
    [pos.x.raw >> 16, pos.y.raw >> 16]
}

fn hero_id(view: &WorldView, hero: HeroId) -> EntityId {
    view.units
        .iter()
        .find(|u| u.hero == Some(hero))
        .expect("the staged hero")
        .id
}

/// The outermost mid tower of `team`: its tower nearest the centre of the map.
fn mid_tower(view: &WorldView, team: Team) -> [i32; 2] {
    view.units
        .iter()
        .filter(|u| u.kind == UnitKind::Tower && u.team == team)
        .map(|u| whole(u.pos))
        .min_by_key(|[x, y]| (x - MID_CENTER).pow(2) + (y - MID_CENTER).pow(2))
        .expect("a standing mid tower")
}
