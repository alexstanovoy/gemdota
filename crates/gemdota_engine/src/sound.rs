//! Sample-stamped output is pulled without a render callback. Pass an
//! authorized binding at the logical marker, never a device play cursor.
//!
//! Live and Replay reach this one path. [`Soundtrack::commits`] turns the facts and the view of
//! a tick into stock sound, speech and score, and never asks what the viewer was not told.
mod announcer;
mod desk;
mod draft;
mod effects;
mod facts;
mod forecast;
mod interface;
mod projection;
mod scene;
mod score;
mod speech;

use crate::api::{Speed, TickRate};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    vec::Vec,
};
use core::num::NonZeroU32;
use desk::Desk;
use dotaoss_proto::{EntityId, SlotId};
use gemdota_audio::{
    self as audio, AudioEngine, AudioTime, Catalog, Command, Cue, Epoch, Error, MapAmbience, Media,
    Perspective, Rate, Request, Sample, Seed, Time,
};
use scene::{Aftermath, Listeners, Scene};
pub use score::Stage;
pub use speech::Order;

#[derive(Clone, Copy)]
pub struct Marker {
    pub event: audio::EventId,
    pub key: audio::Key,
    pub audience: audio::Audience,
    pub source: Option<audio::Source>,
}

/// Which sound of one occurrence a key names. A single fact may start several.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
enum Part {
    /// The cast itself. Zero, so a key with no role names it.
    Cast,
    Windup,
    Launch,
    Impact,
    Harm,
    Death,
    Purse,
    Use,
    Outcome,
    Side,
    World,
    Notice,
    Loop,
    Speech,
    Announcer,
    Score,
    Ambience,
    Interface,
    Animation,
    /// What a spell does some time after its cast.
    Sequel,
    /// An effect that is put on.
    EffectApplied,
    /// One that goes away, maybe on the tick on which another of its kind is put on.
    EffectRemoved,
}

/// A cue that may start with more clips than this, as the score does, is waited for until it names
/// the one it wants.
const MAX_CHOICES: usize = 16;

/// The occurrence of a change no fact tells, such as an arm raised or the sun gone down. The top
/// bit sets it apart from the number of every fact.
fn change(tick: dotaoss_proto::Tick, index: u32) -> u64 {
    (1 << 63) | (u64::from(tick.index()) << 32) | u64::from(index)
}

fn hertz(rate: TickRate) -> NonZeroU32 {
    NonZeroU32::new(u32::from(rate.per_second())).expect("validated tick rate")
}

/// How much units say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnitSpeech {
    Nothing,
    /// What happens to them, and no answers to their player.
    OfEvents,
    #[default]
    All,
}

pub struct Soundtrack {
    engine: AudioEngine,
    /// The catalogue of the pack, and the same with every voice that has joined.
    bank: Arc<Catalog>,
    catalog: Arc<Catalog>,
    desk: Option<Desk>,
    voices: speech::Voices,
    ambience: Arc<BTreeMap<u16, MapAmbience>>,
    phonemes: Arc<audio::Phonemes>,
    /// Goes on until the match is left.
    listeners: Listeners<Aftermath>,
    /// Everything below forgets with the epoch. A new viewer inherits nothing.
    scene: Scene,
    grants: projection::Grants,
    announcer: announcer::Queue,
    score: score::Score,
    draft: draft::Heard,
    forecast: forecast::Forecast,
    presses: u64,
    speech: UnitSpeech,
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
        let hz = hertz(rate);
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
            bank: catalog.clone(),
            catalog,
            desk: None,
            voices: speech::Voices::default(),
            ambience: Arc::default(),
            phonemes: Arc::default(),
            listeners: Listeners::none(),
            scene: Scene::default(),
            grants: projection::Grants::default(),
            announcer: announcer::Queue::default(),
            score: score::Score::default(),
            draft: draft::Heard::default(),
            forecast: forecast::Forecast::default(),
            presses: 0,
            speech: UnitSpeech::All,
        }
    }

    pub fn set_unit_speech(&mut self, speech: UnitSpeech) {
        self.speech = speech;
    }

    /// Join the simulator's registries to everything the cook bound, once at load.
    pub fn bind(&mut self, bindings: &audio::Bindings) -> Result<(), Error> {
        self.desk = Some(Desk::new(bindings, &self.catalog)?);
        self.expect_always();
        Ok(())
    }

    /// The soundscapes of every map, by map number.
    pub fn set_ambience(&mut self, ambience: Arc<BTreeMap<u16, MapAmbience>>) {
        self.ambience = ambience;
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

    /// The seat this client plays, if any. A side watched without one has no purse to hear.
    fn seat(&self) -> Option<SlotId> {
        let Perspective::Player { seat, .. } = self.engine.perspective() else {
            return None;
        };
        u8::try_from(seat).ok().and_then(SlotId::new)
    }

    fn game(&self, game_tick: i64) -> Time {
        Time::Game(AudioTime::ticks(game_tick, 0, self.hz))
    }

    /// The committed boundary, for a cue that belongs to the person here and not to the match.
    fn now(&self) -> Time {
        Time::Ui(self.engine.sample())
    }

    /// A cue only the person at this client hears.
    fn local(&self, occurrence: u64, part: Part) -> Request {
        Request {
            epoch: self.epoch,
            key: audio::Key {
                occurrence,
                role: part as u16,
                ..audio::Key::default()
            },
            at: self.now(),
            audience: audio::Audience::Local,
            source: Some(audio::Source::Listener),
        }
    }

    /// Count time in the ticks of the match about to start. Takes effect with the next reset.
    pub fn set_tick_rate(&mut self, rate: TickRate) {
        self.hz = hertz(rate);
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

    /// The committed output sample of the soundtrack.
    #[must_use]
    pub fn sample(&self) -> Sample {
        self.engine.sample()
    }

    /// How far the sounding game time is ahead of the one on screen, in microseconds.
    #[must_use]
    pub fn drift_micros(&self, shown: crate::api::GameTime) -> i64 {
        self.drift_micros_at(self.engine.sample(), shown)
    }

    /// How far the sounding game time at `at` is ahead of the one on screen, in microseconds.
    #[must_use]
    pub fn drift_micros_at(&self, at: Sample, shown: crate::api::GameTime) -> i64 {
        let heard = self.engine.clock().game_at(at);
        heard.as_micros().saturating_sub(shown.micros())
    }

    /// Hear the same game time as is on screen, from the next sample on.
    pub fn align(&mut self, shown: crate::api::GameTime) {
        self.engine.align(AudioTime::micros(shown.micros()));
    }

    /// Anchor the game clock so `shown` sounds at `at` (at or ahead of the committed boundary).
    pub fn align_at(&mut self, at: Sample, shown: crate::api::GameTime) {
        self.engine.align_at(at, AudioTime::micros(shown.micros()));
    }

    /// Defer unstarted root cues and ambient timers scheduled before `floor` to `floor`.
    pub fn defer_unstarted(&mut self, floor: Sample) {
        self.engine.defer_unstarted(floor);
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

    pub fn commit_until_waiting(&mut self, end: Sample, media: &Media) -> Result<bool, Error> {
        self.engine.advance_until_waiting(end, media)
    }
    /// What the face of a speaker does with each sound of a line.
    pub fn set_phonemes(&mut self, phonemes: Arc<audio::Phonemes>) {
        self.phonemes = phonemes;
    }

    #[must_use]
    pub fn phonemes(&self) -> &audio::Phonemes {
        &self.phonemes
    }

    /// Whether a line of `subject` is sounding.
    #[must_use]
    pub fn speaks(&self, subject: audio::Subject) -> bool {
        self.engine.face(subject).is_some()
    }

    /// Sample the logical audio checkpoint shared by world and portrait.
    /// An absent or revoked speech contributor must also clear the previous pose.
    pub fn sample_face(
        &self,
        subject: audio::Subject,
        table: &audio::Phonemes,
        base: Option<&[gemdota_anim::PoseValue]>,
        pose: &mut gemdota_anim::face::FacePose<'_>,
    ) -> Result<Option<(audio::VoiceId, u64)>, &'static str> {
        use gemdota_anim::face::{Channel, Flex};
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

    /// Where a source is heard now. None for one that this viewer is not granted.
    #[must_use]
    pub fn place(&self, source: audio::Source) -> Option<audio::Point> {
        self.engine.place(source)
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

    /// There is no room for a clip yet. What waits for it goes on waiting, unless it would be over
    /// by now.
    pub fn expire_waiting(&mut self, clip: audio::ClipId, outline: &audio::Clip) {
        self.engine.expire_waiting(clip, outline);
    }

    #[must_use]
    pub fn counts(&self) -> audio::Counts {
        self.engine.counts()
    }

    #[must_use]
    pub fn waiting_count(&self) -> usize {
        self.engine.waiting_clips().count()
    }

    /// The clips that queued cues start with, the most urgent first: those a cue has chosen and
    /// waits for, then those of cues that leave nothing to choose and, if `guess`, every take of
    /// the rest at last.
    #[must_use]
    pub fn needed_clips(&self, guess: bool) -> Vec<audio::ClipId> {
        let mut clips: Vec<_> = self.engine.waiting_clips().collect();
        let mut takes = Vec::new();
        for event in self.engine.pending_events() {
            let mut choices = BTreeSet::new();
            let most = self.catalog.reachable_clips(event, &mut choices);
            if choices.len() > MAX_CHOICES {
                continue;
            }
            if most > 1 {
                takes.extend(choices);
            } else {
                clips.extend(choices);
            }
        }
        if guess {
            clips.append(&mut takes);
        }
        let mut listed = BTreeSet::new();
        clips.retain(|clip| listed.insert(*clip));
        clips
    }

    /// What the mixer decided about every cue since they were last forgotten.
    #[must_use]
    pub fn receipts(&self) -> &[audio::Receipt] {
        self.engine.receipts()
    }

    pub fn forget_receipts(&mut self) {
        self.engine.drain_receipts().for_each(drop);
    }

    /// Re-project the soundtrack onto a fresh epoch and listener perspective (e.g., perspective
    /// switch, seek, or a match that was fallen behind), preserving bound casts and voices. Whoever
    /// listened to this match before also keeps what they were told of spells that go on.
    pub fn reset(
        &mut self,
        epoch: Epoch,
        perspective: Perspective,
        seed: Seed,
        at: Sample,
        game_tick: i64,
        reason: audio::End,
    ) -> Result<(), Error> {
        let last = (self.engine.perspective(), self.engine.seed());
        self.engine.reset(
            epoch,
            perspective,
            seed,
            at,
            AudioTime::ticks(game_tick, 0, self.hz),
            reason,
        )?;
        self.epoch = epoch;
        let told = core::mem::take(&mut self.scene.aftermath);
        self.scene = Scene::after(self.listeners.turn(last, told, (perspective, seed)));
        self.grants = projection::Grants::default();
        self.announcer = announcer::Queue::default();
        self.score = score::Score::default();
        self.draft = draft::Heard::default();
        self.voices.register(&mut self.engine)?;
        self.forecast.forget();
        self.expect_always();
        Ok(())
    }

    /// The same once the match is over, for the next one has speakers of its own. Voices that
    /// stayed would pile up over a session, and each that joins copies the catalogue with them.
    /// The numbers of their clips are free for others from here on.
    pub fn leave(
        &mut self,
        epoch: Epoch,
        perspective: Perspective,
        seed: Seed,
        at: Sample,
    ) -> Result<(), Error> {
        self.voices = speech::Voices::default();
        self.listeners = Listeners::none();
        self.scene = Scene::default();
        self.catalog = Arc::clone(&self.bank);
        let (bank, start) = (Arc::clone(&self.bank), AudioTime::default());
        self.engine = AudioEngine::new(bank, self.epoch, perspective, seed, at, start);
        self.reset(epoch, perspective, seed, at, 0, audio::End::Reset)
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
