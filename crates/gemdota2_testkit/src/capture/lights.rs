//! Spells that a hero casts from its base at a place in the dark, before and while they light it up. The camera is where build 7029 was filmed.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec,
    attacks::{order, settle, setup},
    spells::slot_of,
    world_actors::{hero, on_map},
};
use crate::{Client, Server};
use dotaoss_proto::{Cheat, Target, Vec2};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use std::{fs, path::Path, sync::OnceLock};

const DARK: [i32; 2] = on_map([1500, 2600]);
const VIEWPORT: [u32; 2] = [1920, 1080];
const LEAD_TICKS: u32 = 8;
/// In which light and sight have long turned to those of the hour.
const TURN_TICKS: u32 = 1200;
/// How long an order to learn or to cast at nothing takes to come about.
const CAST_TICKS: u32 = 4;

/// A spell and when it is looked at, in ticks after the order.
#[derive(Clone, Copy, Debug)]
pub struct LightStage {
    pub key: &'static str,
    hero: &'static str,
    /// What is learned and cast before.
    first: &'static [&'static str],
    shown: u32,
    is_night: bool,
}

pub const LIGHT_STAGES: [LightStage; 2] = [
    LightStage {
        key: "invoker_sun_strike",
        hero: "npc_dota_hero_invoker",
        first: &[
            "invoker_exort",
            "invoker_exort",
            "invoker_exort",
            "invoker_invoke",
        ],
        shown: 120,
        is_night: true,
    },
    LightStage {
        key: "rattletrap_rocket_flare",
        hero: "npc_dota_hero_rattletrap",
        first: &[],
        shown: 240,
        is_night: false,
    },
];

pub struct LightRecording {
    pub replay: Vec<u8>,
    ordered: u32,
}

impl LightStage {
    /// The match of each stage, recorded once.
    #[must_use]
    pub fn recordings() -> &'static [LightRecording; LIGHT_STAGES.len()] {
        static RECORDINGS: OnceLock<[LightRecording; LIGHT_STAGES.len()]> = OnceLock::new();
        RECORDINGS.get_or_init(|| {
            LIGHT_STAGES.map(|stage| {
                let scratch = Scratch::new(&format!("light_{}", stage.key));
                let path = scratch.join("match.drp");
                let ordered = stage.play(&path);
                let replay = fs::read(&path).expect("read the recording");
                LightRecording { replay, ordered }
            })
        })
    }

    /// Before the order, and while the place is lit.
    #[must_use]
    pub fn specs(&self, recording: &LightRecording, pack: &Path) -> [FrameSpec; 2] {
        let ticks = [recording.ordered - 1, recording.ordered + self.shown];
        [("before", ticks[0]), ("lit", ticks[1])].map(|(moment, tick)| FrameSpec {
            id: format!("light_{}_{moment}", self.key),
            scene: CaptureScene::Playback { frames_per_tick: 1 },
            replay_path: None,
            replay_bytes: Some(recording.replay.clone()),
            pack_dir: pack.to_path_buf(),
            tick,
            // Who lit it and with what is told but once.
            play_from_tick: Some(recording.ordered - LEAD_TICKS),
            fraction_q16: 0,
            perspective: CapturePerspective::RadiantPlayer,
            viewport: VIEWPORT,
            camera: CameraTarget::FocusPoint(DARK),
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: CaptureBatching::Indirect,
        })
    }

    fn cast(&self, caster: &mut Client, key: &str, target: Target) {
        let slot = {
            let mut units = caster.frame().snapshot().units.iter();
            let own = units.find(|unit| unit.hero == Some(hero(self.hero)));
            slot_of(own.expect("the caster"), key)
        };
        order(caster, Action::Cast(slot, target));
    }

    /// Tells the tick of the order. The recording is whole once the server is gone.
    fn play(&self, path: &Path) -> u32 {
        let server = Server::match_cheats_recording(path.to_path_buf());
        let [mut caster, mut other] = server.playing([hero(self.hero), hero("npc_dota_hero_axe")]);
        setup(&mut caster, Cheat::StartGame);
        // The hour is that of a match that goes on.
        settle(&mut caster, &mut other);
        setup(
            &mut caster,
            Cheat::TimeOfDay {
                night: self.is_night,
            },
        );
        setup(&mut caster, Cheat::CreepSpawning { on: false });
        setup(&mut caster, Cheat::Levels { count: 24 });
        setup(&mut caster, Cheat::MaxAbilities);
        for _ in 0..TURN_TICKS {
            Client::step(&mut caster, &mut other);
        }
        for key in self.first {
            self.cast(&mut caster, key, Target::None);
            for _ in 0..CAST_TICKS {
                Client::step(&mut caster, &mut other);
            }
        }
        settle(&mut caster, &mut other);
        let [x, y] = DARK;
        self.cast(&mut caster, self.key, Target::Pos(Vec2::from_ints(x, y)));
        assert_eq!(caster.frame().night(), self.is_night, "the hour");
        let ordered = caster.frame().header().tick + 1;
        for _ in 0..self.shown + 2 * LEAD_TICKS {
            Client::step(&mut caster, &mut other);
        }
        caster.act(Input::Leave);
        other.act(Input::EndTurn);
        caster.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        ordered
    }
}
