//! What bodies do that no script of the game names: recorded in real matches against the server and
//! drawn on the GPU.
use super::{
    attack_projectiles::summary,
    deterministic_capture::{capture_out_dir, native_harness},
    looks::hold,
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{Cheat, HeroId, SlotId, Target, UnitView};
use gemdota_cooker::{HeroSelection, options_from_replay};
use gemdota_engine::api::{Action, Input, Phase};
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Server,
    capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, CaptureScene,
        FrameCapture, FrameSpec, NativeHarness, UnitSnapshot, save_json, save_png,
        world_actors::on_map,
    },
    expect, resolve_dota_dir,
    stage::{ability_slot_of, item_slot_of, order, settle, setup, teleport},
};
use std::{collections::BTreeMap, fs, path::Path, path::PathBuf, sync::OnceLock};

mod ball;
pub(super) mod couriers;
mod deaths;
mod gestures;
mod sizes;
pub(super) mod stage;

const VIEWPORT: [u32; 2] = [1280, 720];
/// An open spot on the middle lane before the base of Radiant, out of reach of its towers.
const STAGE: [i32; 2] = [-3900, -3500];
/// The heroes of all of these matches. One pack serves them all.
const HEROES: [&str; 6] = [
    "npc_dota_hero_alchemist",
    "npc_dota_hero_axe",
    "npc_dota_hero_bex",
    "npc_dota_hero_centaur",
    "npc_dota_hero_clinkz",
    "npc_dota_hero_ogre_magi",
];

/// A moment of a recorded match, and where the first hero was then.
#[derive(Clone, Copy)]
struct Mark {
    tick: u32,
    spot: [i32; 2],
}

/// A recorded match, and the moments of it by name.
struct Recording {
    replay: Vec<u8>,
    marks: BTreeMap<&'static str, Mark>,
    /// Where the first hero was on each tick, in world units.
    path: BTreeMap<u32, [f64; 2]>,
}

impl Recording {
    /// A picture of the first hero at a moment, watched for `lead` ticks before it. Without any, the
    /// recording jumps right there.
    fn shot(&self, name: &'static str, mark: &str, lead: Option<u32>) -> Shot {
        let Mark { tick, spot } = self.marks[mark];
        Shot {
            name,
            tick,
            lead,
            focus: spot,
            viewer: CapturePerspective::Spectator,
        }
    }
}

/// A match between two heroes.
struct Played {
    first: Client,
    second: Client,
    marks: BTreeMap<&'static str, Mark>,
    path: BTreeMap<u32, [f64; 2]>,
}

impl Played {
    /// Record a match in which `act` happens between these two, both at their last level and
    /// `apart` on either side of the stage.
    fn record(heroes: [HeroId; 2], apart: i32, act: impl FnOnce(&mut Self)) -> Recording {
        Self::record_from_start(heroes, |played| {
            played.go_on_stage(apart);
            act(played);
        })
    }

    /// The same of two that are at home and have learned nothing yet.
    fn record_from_start(heroes: [HeroId; 2], act: impl FnOnce(&mut Self)) -> Recording {
        let scratch = Scratch::new("bodies-recording");
        let path = scratch.path().join("bodies.drp");
        let played = Self::play(&path, heroes, act);
        Recording {
            replay: fs::read(&path).expect("read the recorded match"),
            marks: played.marks,
            path: played.path,
        }
    }

    /// The recording is whole only once its server is gone, as it is when this is done.
    fn play(path: &Path, heroes: [HeroId; 2], act: impl FnOnce(&mut Self)) -> Self {
        let server = Server::match_cheats_recording(path.to_path_buf());
        let [first, second] = server.playing(heroes);
        let mut played = Self {
            first,
            second,
            marks: BTreeMap::new(),
            path: BTreeMap::new(),
        };
        for cheat in [
            Cheat::AllVision { on: true },
            Cheat::StartGame,
            Cheat::CreepSpawning { on: false },
            Cheat::TimeOfDay { night: false },
            Cheat::Wtf { on: true },
        ] {
            setup(&mut played.first, cheat);
        }
        act(&mut played);
        let Self { first, second, .. } = &mut played;
        first.act(Input::Leave);
        second.act(Input::EndTurn);
        first.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        played
    }

    fn go_on_stage(&mut self, apart: i32) {
        let Self { first, second, .. } = self;
        for (player, side) in [(&mut *first, -apart), (&mut *second, apart)] {
            setup(player, Cheat::Levels { count: 29 });
            setup(player, Cheat::MaxAbilities);
            setup(player, teleport(on_map([STAGE[0] + side, STAGE[1]])));
        }
        settle(first, second);
        for player in [&mut *first, &mut *second] {
            order(player, Action::Hold);
        }
        for _ in 0..4 {
            settle(first, second);
        }
    }

    fn step(&mut self, ticks: usize) {
        for _ in 0..ticks {
            Client::step(&mut self.first, &mut self.second);
            let tick = self.first.frame().header().tick;
            let spot = self.first_hero().pos;
            let spot = [spot.x, spot.y].map(|v| f64::from(v.raw) / 65536.0);
            self.path.insert(tick, spot);
        }
    }

    /// Call this moment by a name.
    fn mark(&mut self, name: &'static str) {
        let tick = self.first.frame().header().tick;
        let spot = self.first_hero().pos;
        let spot = [spot.x, spot.y].map(|v| v.raw >> 16);
        self.marks.insert(name, Mark { tick, spot });
    }

    /// Have the first hero cast this.
    fn cast(&mut self, ability: &str, target: Target) {
        let slot = ability_slot_of(&self.first_hero(), ability);
        order(&mut self.first, Action::Cast(slot, target));
    }

    fn first_hero(&mut self) -> UnitView {
        let frame = self.first.frame();
        let hero = frame.hero(SlotId::of::<0>()).expect("the first hero");
        hero.observation().clone()
    }

    /// Go on until this is so of the first hero, for fifteen seconds at the most.
    fn until(&mut self, what: &str, is_so: impl Fn(&UnitView) -> bool) {
        for _ in 0..450 {
            if is_so(&self.first_hero()) {
                return;
            }
            self.step(1);
        }
        panic!("the first hero never came to {what}");
    }
}

fn wears(unit: &UnitView, effect: &str) -> bool {
    let effect = dotaoss_proto::EffectId::from_key(effect).expect("an effect");
    unit.effects.iter().any(|worn| worn.id == effect)
}

fn pack(native: &NativeHarness, replay: &[u8]) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let mut options = options_from_replay(resolve_dota_dir(), &summary("bodies", replay));
        options.heroes = HeroSelection::List(HEROES.map(str::to_owned).into_iter().collect());
        options.include_audio = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

struct Shot {
    name: &'static str,
    tick: u32,
    lead: Option<u32>,
    focus: [i32; 2],
    viewer: CapturePerspective,
}

/// Take pictures of a recording from close by.
fn shoot(recording: &Recording, shots: &[Shot]) -> BTreeMap<&'static str, FrameCapture> {
    let native = native_harness();
    let pack = pack(native, &recording.replay);
    let specs: Vec<_> = shots
        .iter()
        .map(|shot| FrameSpec {
            id: shot.name.to_owned(),
            scene: CaptureScene::Playback { frames_per_tick: 2 },
            replay_path: None,
            replay_bytes: Some(recording.replay.clone()),
            pack_dir: pack.clone(),
            tick: shot.tick,
            play_from_tick: shot.lead.map(|lead| shot.tick.saturating_sub(lead)),
            fraction_q16: 0,
            perspective: shot.viewer,
            viewport: VIEWPORT,
            camera: CameraTarget::FocusPoint(shot.focus),
            zoom_steps: 6,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: CaptureBatching::Indirect,
        })
        .collect();
    let _gpu = super::gpu_permit();
    let captures = native.capture_batch(&specs).expect("take the pictures");
    let frames: BTreeMap<_, _> = shots.iter().map(|shot| shot.name).zip(captures).collect();
    if let Some(out) = capture_out_dir().map(|dir| dir.join("bodies")) {
        fs::create_dir_all(&out).expect("a folder for the pictures");
        for (name, frame) in &frames {
            let path = out.join(name).with_extension("png");
            let [width, height] = frame.meta.viewport;
            save_png(&path, width, height, &frame.rgba8).expect("save a picture");
            save_json(&path.with_extension("json"), frame).expect("save what is on it");
        }
    }
    frames
}

fn unit<'a>(frame: &'a FrameCapture, template: &str) -> &'a UnitSnapshot {
    let mut units = frame.world.units.iter();
    units
        .find(|unit| unit.template.as_deref() == Some(template))
        .unwrap_or_else(|| panic!("no {template} in the picture"))
}

/// How many pixels of an area differ between two pictures by more than their noise.
fn changed(
    one: &FrameCapture,
    other: &FrameCapture,
    [left, top, right, bottom]: [u32; 4],
) -> usize {
    let [width, _] = one.meta.viewport;
    let rows = (top..bottom).flat_map(|y| (left..right).map(move |x| (y * width + x) as usize * 4));
    let differs = |at: &usize| {
        let of = |frame: &FrameCapture| [0, 1, 2].map(|part| i32::from(frame.rgba8[at + part]));
        let parts = of(one).into_iter().zip(of(other));
        parts.map(|(one, other)| (one - other).abs()).sum::<i32>() > 48
    };
    rows.filter(differs).count()
}
