//! Sample-stamped output is pulled without a render callback. Pass an
//! authorized binding at the logical marker, never a device play cursor.
use crate::api::{Speed, TickRate};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    vec::Vec,
};
use core::num::NonZeroU32;
use dotaoss_proto::{AbilityId, EntityId};
use gemdota2_audio::{
    self as audio, AudioEngine, AudioTime, Catalog, Command, Cue, Epoch, Error, Media, Perspective,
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
    casts: Option<(audio::Hooks, audio::RegistryHooks<AbilityId>)>,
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
        let hz = NonZeroU32::new(u32::from(rate.per_second())).expect("validated tick rate");
        let engine = AudioEngine::new(
            catalog.clone(),
            epoch,
            perspective,
            seed,
            Sample(0),
            AudioTime::ticks(game_tick, 0, hz),
        );
        Self {
            engine,
            epoch,
            hz,
            catalog,
            casts: None,
        }
    }

    /// Join the simulator registry to the installed binding set once at load.
    pub fn bind_casts(
        &mut self,
        bindings: &audio::Bindings,
        abilities: &[AbilityId],
    ) -> Result<(), Error> {
        if abilities.len() > dotaoss_core::ABILITY_COUNT {
            return Err(Error::WorkLimit);
        }
        let mut names = BTreeMap::new();
        for &id in abilities {
            let key = dotaoss_core::ability_def(id)
                .ok_or(Error::UnknownAsset)?
                .key;
            if names.insert(key, id).is_some() {
                return Err(Error::DuplicateId);
            }
        }
        let hooks = bindings.bind_selected(&self.catalog, |role, key| {
            role == audio::Trigger::AbilityCast && names.contains_key(key)
        })?;
        let index = hooks.registry(names.into_iter().map(|(key, id)| (id, key)))?;
        self.casts = Some((hooks, index));
        Ok(())
    }

    pub fn emitter(id: EntityId, attachment: u16) -> audio::Follow {
        audio::Follow {
            subject: audio::Subject {
                name: u64::from(id.index()),
                generation: id.generation(),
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
        mut elevation: impl FnMut(dotaoss_proto::Vec2) -> Option<dotaoss_proto::Fixed>,
    ) -> Result<(), Error> {
        let (Some((hooks, index)), Some(game_tick)) = (&self.casts, context.game_tick()) else {
            return Ok(());
        };
        let follow = |id| audio::Source::Follow(Self::emitter(id, attachment));
        for cast in context.casts() {
            let Some(hook) = index.hook(&cast.ability(), audio::Trigger::AbilityCast) else {
                continue;
            };
            let origins = audio::Origins {
                caster: Some(follow(cast.caster())),
                target: cast.target().map(follow),
                point: cast.point().and_then(|p| {
                    let z = elevation(p)?;
                    Some(audio::Point(
                        [p.x, p.y, z].map(|v| ((i64::from(v.raw) * 1000) >> 16) as i32),
                    ))
                }),
            };
            let request = Request {
                epoch: self.epoch,
                key: audio::Key {
                    occurrence: cast.fact().occurrence().id(),
                    ..audio::Key::default()
                },
                at: Time::Game(AudioTime::ticks(game_tick, 0, self.hz)),
                audience,
                source: origins.caster,
            };
            hooks.fire_at(&mut self.engine, hook, request, origins)?;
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
                at: Time::Game(AudioTime::ticks(game_tick, phase, self.hz)),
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

    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    pub fn perspective(&self) -> Perspective {
        self.engine.perspective()
    }

    pub fn routing(&self) -> &Arc<audio::Routing> {
        self.catalog.routing()
    }

    pub fn catalog(&self) -> &Arc<Catalog> {
        &self.catalog
    }

    /// Complete a failed lazy clip decode so waiting speakers unblock cleanly.
    pub fn decode_failed(&mut self, clip: audio::ClipId) -> Result<(), Error> {
        self.engine.decode_failed(self.epoch, clip)
    }

    #[must_use]
    pub fn counts(&self) -> audio::Counts {
        self.engine.counts()
    }

    #[must_use]
    pub fn waiting_count(&self) -> usize {
        self.engine.waiting_clips().count()
    }

    /// Collect clip IDs referenced by currently queued or waiting audio cues that are not yet
    /// resident in `media`, enabling lazy on-demand `.vsnd_c` decoding.
    pub fn needed_clips(&self, media: &Media) -> Vec<audio::ClipId> {
        let mut clips = BTreeSet::new();
        for event in self.engine.pending_events() {
            self.catalog.reachable_clips(event, &mut clips);
        }
        for clip in self.engine.waiting_clips() {
            clips.insert(clip);
        }
        clips
            .into_iter()
            .filter(|&id| media.get(id).is_none())
            .collect()
    }

    /// Drain engine receipts and return any clip IDs reported as `Decision::Waiting`.
    pub fn drain_waiting_clips(&mut self) -> Vec<audio::ClipId> {
        let mut waiting = Vec::new();
        for receipt in self.engine.drain_receipts() {
            if let audio::Decision::Waiting(clip) = receipt.decision
                && !waiting.contains(&clip)
            {
                waiting.push(clip);
            }
        }
        waiting
    }

    /// Re-project the soundtrack onto a fresh epoch and listener perspective
    /// (e.g., perspective switch, seek, or reconnect), preserving bound casts.
    pub fn reset(
        &mut self,
        epoch: Epoch,
        perspective: Perspective,
        seed: Seed,
        at: Sample,
        game_tick: i64,
        reason: audio::End,
    ) -> Result<(), Error> {
        self.engine.reset(
            epoch,
            perspective,
            seed,
            at,
            AudioTime::ticks(game_tick, 0, self.hz),
            reason,
        )?;
        self.epoch = epoch;
        Ok(())
    }

    pub fn commands(&self) -> &[Command] {
        self.engine.commands()
    }
    pub fn drain(&mut self) -> impl Iterator<Item = Command> + '_ {
        self.engine.drain()
    }
    /// Drain exactly the prefix consumed by `Mixer::pull` / `DeviceSupervisor::produce`.
    pub fn drain_consumed(&mut self, count: usize) {
        self.engine.drain_prefix(count);
    }
}
