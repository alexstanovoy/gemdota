//! Sample-stamped output is pulled without a render callback. Pass an
//! authorized binding at the logical marker, never a device play cursor.
use crate::api::{Speed, TickRate};
use alloc::sync::Arc;
use core::num::NonZeroU32;
use gemdota2_audio::{
    self as audio, AudioEngine, Catalog, Command, Cue, Epoch, Error, GameTime, Media, Perspective,
    Rate, Request, Sample, Seed, Time,
};

#[derive(Clone, Copy)]
pub struct Marker {
    pub event: audio::EventId,
    pub key: audio::Key,
    pub audience: audio::Audience,
    pub source: Option<audio::Source>,
}

pub struct Soundtrack {
    engine: AudioEngine,
    epoch: Epoch,
    hz: NonZeroU32,
}

impl Soundtrack {
    pub fn new(
        catalog: Arc<Catalog>,
        epoch: Epoch,
        perspective: Perspective,
        seed: Seed,
        rate: TickRate,
        game_tick: i64,
    ) -> Self {
        let hz = NonZeroU32::new(u32::from(rate.hz())).expect("validated tick rate");
        let engine = AudioEngine::new(
            catalog,
            epoch,
            perspective,
            seed,
            Sample(0),
            GameTime::ticks(game_tick, 0, hz),
        );
        Self { engine, epoch, hz }
    }

    pub fn project(&mut self, view: audio::View) -> Result<(), Error> {
        self.engine.project(self.epoch, view)
    }

    pub fn speed(&mut self, speed: Option<Speed>) -> Result<(), Error> {
        let rate = speed.map_or(Rate::PAUSED, |s| {
            Rate::from_millionths(s.quarters() as u32 * 250_000)
        });
        self.engine.set_rate(rate)
    }

    pub fn schedule(&mut self, game_tick: i64, phase: u16, marker: Marker) -> Result<(), Error> {
        self.engine.submit(Cue {
            event: marker.event,
            request: Request {
                epoch: self.epoch,
                key: marker.key,
                at: Time::Game(GameTime::ticks(game_tick, phase, self.hz)),
                audience: marker.audience,
                source: marker.source,
            },
        })
    }

    pub fn commit_until(&mut self, end: Sample, media: &Media) -> Result<(), Error> {
        self.engine.advance(end, media)
    }
    pub fn commands(&self) -> &[Command] {
        self.engine.commands()
    }
    pub fn drain(&mut self) -> impl Iterator<Item = Command> + '_ {
        self.engine.drain()
    }
}
