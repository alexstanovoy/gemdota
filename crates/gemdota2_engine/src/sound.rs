//! Sample-stamped output is pulled without a render callback. Pass an
//! authorized binding at the logical marker, never a device play cursor.
use crate::api::{Speed, TickRate};
use alloc::{collections::BTreeMap, sync::Arc};
use bota_proto::{AbilityId, EntityId, EventKind};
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
    catalog: Arc<Catalog>,
    on_commit: BTreeMap<AbilityId, audio::EventId>,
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
            catalog.clone(),
            epoch,
            perspective,
            seed,
            Sample(0),
            GameTime::ticks(game_tick, 0, hz),
        );
        Self {
            engine,
            epoch,
            hz,
            catalog,
            on_commit: BTreeMap::new(),
        }
    }

    /// The binding program names which abilities use their authored sound
    /// on commitment. Existence of an event name alone does not grant a cue.
    pub fn bind_commit(&mut self, id: AbilityId, npc: &audio::Npc) -> Result<(), Error> {
        let key = bota_core::ability_def(id).ok_or(Error::UnknownAsset)?.key;
        let event = npc
            .ability_sounds
            .get(key)
            .and_then(|name| self.catalog.event(name))
            .ok_or(Error::UnknownAsset)?;
        self.on_commit.insert(id, event);
        Ok(())
    }

    pub fn emitter(id: EntityId, attachment: u16) -> audio::Follow {
        audio::Follow {
            subject: audio::Subject {
                name: u64::from(id.idx),
                generation: id.generation,
            },
            attachment,
        }
    }

    /// The listener's explicit emitter grants are checked by the audio engine
    /// before any selection or side effect, independently of the visible unit.
    pub fn commits(
        &mut self,
        context: &crate::api::TickContext<'_>,
        audience: audio::Audience,
        attachment: u16,
    ) -> Result<(), Error> {
        let Some(game_tick) = context.game_tick() else {
            return Ok(());
        };
        for fact in context.facts() {
            let EventKind::AbilityCast {
                caster, ability, ..
            } = fact.event()
            else {
                continue;
            };
            let Some(&event) = self.on_commit.get(ability) else {
                continue;
            };
            self.schedule(
                game_tick,
                0,
                Marker {
                    event,
                    key: audio::Key {
                        occurrence: fact.occurrence().id(),
                        ..audio::Key::default()
                    },
                    audience,
                    source: Some(audio::Source::Follow(Self::emitter(*caster, attachment))),
                },
            )?;
        }
        Ok(())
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
    /// Sample the logical audio checkpoint shared by world and portrait.
    /// An absent or revoked speech contributor must also clear the previous pose.
    pub fn sample_face(
        &self,
        subject: audio::Subject,
        table: &audio::Phonemes,
        base: Option<&[gemdota2_anim::PoseValue]>,
        pose: &mut gemdota2_anim::face::FacePose<'_>,
    ) -> Result<Option<(audio::VoiceId, u64)>, &'static str> {
        use gemdota2_anim::face::{Channel, Flex};
        let voice = self.engine.face(subject);
        pose.sample(base, |emit| {
            if let Some(voice) = &voice {
                voice.sample(table, |input| {
                    emit(Flex {
                        channel: match input.channel {
                            audio::Channel::Expression => Channel::Expression,
                            audio::Channel::Morph => Channel::Morph,
                            audio::Channel::Viseme => Channel::Viseme,
                        },
                        controller: input.controller,
                        value_millionths: input.value_millionths,
                        weight_millionths: input.weight_millionths,
                    })
                });
            }
        })?;
        Ok(voice.map(|f| (f.voice, f.micros)))
    }

    pub fn commands(&self) -> &[Command] {
        self.engine.commands()
    }
    pub fn drain(&mut self) -> impl Iterator<Item = Command> + '_ {
        self.engine.drain()
    }
}
