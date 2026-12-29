//! Presentation decisions run at input and authored deadlines. No callback,
//! device progress, display frame or undisclosed actor participates.
use crate::{
    Action, AudioTime, Catalog, Clip, ClipId, Clock, Command, Control, Cue, Cursor, End, Epoch,
    EventId, Header, Key, MAX_VOICES, Media, MixId, Perspective, Rate, Request, SAMPLE_RATE,
    Sample, Seed, Source, Speech, Start, Time, View, VoiceId,
    space::{difference, length, vector},
    stack::{
        Block, Context, Evaluation, Fields, Limit, Queue, Selection, State, Text, Variables, Voice,
        frames,
    },
    time::UNIT,
};
use std::{collections::BTreeSet, sync::Arc};

mod admission;
mod announcer;
pub use announcer::{
    Announcement, Building, Credit, KillCredit, KillSummary, Lane, Participant, Side,
};
mod ambient;
pub use ambient::{Ambience, MapAmbience, Scape, Zone};
mod lines;
mod speech;
pub use lines::{Talker, VoiceEvent};
pub use speech::Face;

const MAX_PENDING: usize = 2048;
const MAX_COMMANDS: usize = 4096;
const MAX_DIRECTORS: usize = 128;
const MAX_DEPTH: u8 = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    StaleEpoch,
    TimeReversed,
    WrongBoundary,
    UnknownAsset,
    DuplicateId,
    OriginsRequired,
    PendingFull,
    CommandOverflow,
    WorkLimit,
    Stack(&'static str),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Decision {
    Waiting(ClipId),
    DecodeFailed(ClipId),
    Ended {
        id: VoiceId,
        reason: End,
        first_silent: Sample,
    },
    Expired,
    Silent,
    Unsupported(Text),
    Limited,
    Repeat,
    Stolen,
    Refused,
    Start {
        id: VoiceId,
        skipped: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Receipt {
    pub sample: Sample,
    pub scheduled: Sample,
    pub event: EventId,
    pub key: Key,
    pub decision: Decision,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counts {
    pub started: u64,
    pub stolen: u64,
    pub local_stolen: u64,
    pub late: u64,
    pub waiting: u64,
    pub expired: u64,
    pub decode_failures: u64,
    pub refused: u64,
    pub unsupported: u64,
    pub lost_receipts: u64,
}

#[derive(Clone)]
struct Job {
    request: Request,
    due: Option<Sample>,
    source: Source,
    group: Arc<[crate::Follow]>,
    event: EventId,
    parent: Option<VoiceId>,
    path: u64,
    cycle: u64,
    depth: u8,
    args: Fields,
    speech: Option<Speech>,
    concept: Option<Text>,
    scene_offset: u64,
    independent: bool,
    /// Lasts as long as its cause, which a repeat block does not end.
    lasting: bool,
}
#[derive(Clone)]
struct Pending {
    job: Job,
    prepared: Option<Box<(Evaluation, State)>>,
    waiting: Option<ClipId>,
}
#[derive(Clone)]
struct Playing {
    start: Start,
    clip: Arc<Clip>,
    anchor: Sample,
    cursor: Cursor,
    fading: Option<Sample>,
}

#[derive(Clone)]
struct Live {
    id: VoiceId,
    job: Job,
    /// When it was first heard, which may be later than it was due.
    began: Time,
    state: State,
    playing: Option<Playing>,
    deadline: Option<Time>,
    kind: i64,
    duration: i64,
    track: Option<Queue>,
    terminal: bool,
}

#[derive(Clone)]
struct Repeat {
    block: Block,
    event: EventId,
    source: Source,
    point: [i64; 3],
    expires: Time,
}

/// Clone at a committed boundary to checkpoint voice phases and control history.
/// Clone the mixer at the same sample to resume sample-exact output.
#[derive(Clone)]
pub struct AudioEngine {
    catalog: Arc<Catalog>,
    epoch: Epoch,
    perspective: Perspective,
    seed: Seed,
    now: Sample,
    clock: Clock,
    mix: MixId,
    resume_mix: Option<MixId>,
    endings: BTreeSet<VoiceId>,
    view: View,
    dirty: bool,
    variables: Variables,
    selection: Selection,
    next_id: u64,
    sequence: u64,
    pending: Vec<Pending>,
    placements: Vec<ambient::Placement>,
    active: Vec<Live>,
    repeats: Vec<Repeat>,
    cancelled: BTreeSet<Key>,
    commands: Vec<Command>,
    receipts: Vec<Receipt>,
    counts: Counts,
    dialogue: crate::dialogue::Memory,
    kills: announcer::KillHistory,
}

impl AudioEngine {
    pub fn new(
        catalog: Arc<Catalog>,
        epoch: Epoch,
        perspective: Perspective,
        seed: Seed,
        at: Sample,
        game: AudioTime,
    ) -> Self {
        Self {
            catalog,
            epoch,
            perspective,
            seed,
            now: at,
            clock: Clock::new(at, game, Rate::NORMAL),
            mix: MixId::default(),
            resume_mix: None,
            endings: BTreeSet::new(),
            view: View::default(),
            dirty: false,
            variables: Variables::new(),
            selection: Selection::new(),
            next_id: 0,
            sequence: 0,
            pending: Vec::new(),
            placements: Vec::new(),
            active: Vec::with_capacity(MAX_VOICES),
            repeats: Vec::new(),
            cancelled: BTreeSet::new(),
            commands: Vec::new(),
            receipts: Vec::new(),
            counts: Counts::default(),
            dialogue: Default::default(),
            kills: Default::default(),
        }
    }
    pub fn sample(&self) -> Sample {
        self.now
    }
    pub fn perspective(&self) -> Perspective {
        self.perspective
    }
    pub fn seed(&self) -> Seed {
        self.seed
    }
    pub fn clock(&self) -> Clock {
        self.clock
    }
    /// Where a source is heard now. None for one that this listener is not granted.
    #[must_use]
    pub fn place(&self, source: crate::Source) -> Option<crate::Point> {
        Some(self.view.resolve(source)?.point)
    }

    pub fn commands(&self) -> &[Command] {
        &self.commands
    }
    pub fn drain(&mut self) -> impl Iterator<Item = Command> + '_ {
        self.commands.drain(..)
    }
    /// Remove the first `count` commands already consumed by `Mixer::pull` / `DeviceSupervisor::produce`.
    pub fn drain_prefix(&mut self, count: usize) {
        let n = count.min(self.commands.len());
        self.commands.drain(..n);
    }
    pub fn receipts(&self) -> &[Receipt] {
        &self.receipts
    }
    pub fn drain_receipts(&mut self) -> impl Iterator<Item = Receipt> + '_ {
        self.receipts.drain(..)
    }
    pub fn counts(&self) -> Counts {
        self.counts
    }
    pub fn voice_count(&self) -> usize {
        self.active.iter().filter(|v| v.playing.is_some()).count()
    }
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }
    pub fn pending_events(&self) -> impl Iterator<Item = EventId> + '_ {
        self.pending.iter().map(|p| p.job.event)
    }
    pub fn waiting_clips(&self) -> impl Iterator<Item = ClipId> + '_ {
        self.pending.iter().filter_map(|p| p.waiting)
    }

    fn emit(&mut self, key: Key, logical: Time, action: Action) -> Result<(), Error> {
        // An overloaded producer can still revoke every active permission.
        let reserved = if matches!(action, Action::Stop { .. } | Action::Reset(_)) {
            0
        } else {
            MAX_VOICES
        };
        if self.commands.len() >= MAX_COMMANDS - reserved {
            return Err(Error::CommandOverflow);
        }
        let header = Header {
            epoch: self.epoch,
            at: self.now,
            logical,
            sequence: self.sequence,
            key,
        };
        self.sequence += 1;
        self.commands.push(Command { header, action });
        Ok(())
    }
    fn report(&mut self, job: &Job, decision: Decision) {
        match decision {
            Decision::Waiting(_) => self.counts.waiting += 1,
            Decision::DecodeFailed(_) => self.counts.decode_failures += 1,
            Decision::Expired => self.counts.expired += 1,
            Decision::Unsupported(_) => self.counts.unsupported += 1,
            Decision::Stolen => self.counts.stolen += 1,
            Decision::Refused | Decision::Limited | Decision::Repeat => self.counts.refused += 1,
            Decision::Start { skipped, .. } => {
                self.counts.started += 1;
                self.counts.late += u64::from(skipped != 0);
            }
            _ => (),
        }
        if self.receipts.len() >= MAX_COMMANDS {
            self.counts.lost_receipts += 1;
            return;
        }
        self.receipts.push(Receipt {
            sample: self.now,
            scheduled: job
                .due
                .unwrap_or_else(|| self.clock.sample(job.request.at).unwrap_or(self.now)),
            event: job.event,
            key: job.request.key,
            decision,
        });
    }

    /// Complete a failed worker request without stalling its speaker or evicting
    /// an unrelated active voice. A later occurrence may request the clip again.
    pub fn decode_failed(&mut self, epoch: Epoch, clip: ClipId) -> Result<(), Error> {
        if epoch != self.epoch {
            return Err(Error::StaleEpoch);
        }
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].waiting == Some(clip) {
                let pending = self.pending.remove(i);
                self.report(&pending.job, Decision::DecodeFailed(clip));
            } else {
                i += 1;
            }
        }
        Ok(())
    }

    /// Drop all state from the previous perspective. Discard the host's queued PCM too.
    pub fn reset(
        &mut self,
        epoch: Epoch,
        perspective: Perspective,
        seed: Seed,
        at: Sample,
        game: AudioTime,
        reason: End,
    ) -> Result<(), Error> {
        if epoch == self.epoch {
            return Err(Error::StaleEpoch);
        }
        *self = Self::new(self.catalog.clone(), epoch, perspective, seed, at, game);
        self.emit(Key::default(), Time::Ui(at), Action::Reset(reason))
    }
    pub fn project(&mut self, epoch: Epoch, view: View) -> Result<(), Error> {
        if epoch != self.epoch {
            return Err(Error::StaleEpoch);
        }
        self.dialogue
            .replies
            .retain(|reply| reply.from.speaker.permitted(&view));
        if self.view == view {
            return Ok(());
        }
        self.view = view;
        self.dirty = true;
        self.pending.retain(|p| disclosed(&self.view, &p.job));
        let mut i = 0;
        while i < self.active.len() {
            if disclosed(&self.view, &self.active[i].job) {
                i += 1;
            } else {
                self.stop(i, End::VisibilityLost, 0)?;
            }
        }
        Ok(())
    }
    /// Move only the camera within the current projection.
    pub fn set_listener(&mut self, listener: crate::Listener) {
        if self.view.listener != listener {
            self.view.listener = listener;
            self.dirty = true;
        }
    }
    /// Apply a disclosed score, state or other stack input at the current boundary.
    pub fn set_control(
        &mut self,
        request: Request,
        control: Control,
        millionths: i64,
    ) -> Result<(), Error> {
        if self.authorize(request)?.is_none() {
            return Ok(());
        }
        if self.logical(request.at) != request.at {
            return Err(Error::WrongBoundary);
        }
        self.emit(
            request.key,
            request.at,
            Action::Control {
                id: control.id(),
                millionths,
            },
        )?;
        self.variables.insert(control, millionths);
        self.dirty = true;
        Ok(())
    }
    pub fn set_mix(&mut self, id: MixId) -> Result<(), Error> {
        if id.0 as usize >= self.catalog.routing().mix_count() {
            return Err(Error::UnknownAsset);
        }
        if id == self.mix {
            return Ok(());
        }
        self.emit(Key::default(), Time::Ui(self.now), Action::Mix(id))?;
        self.mix = id;
        self.dirty = true;
        Ok(())
    }
    pub fn set_rate(&mut self, rate: Rate) -> Result<(), Error> {
        for live in &mut self.active {
            let speed = speed(self.clock, live.job.request.at);
            if let Some(p) = &mut live.playing {
                p.cursor = p.cursor_at(self.now, speed);
                p.anchor = self.now;
            }
        }
        if rate == Rate::PAUSED && self.clock.rate != Rate::PAUSED {
            if let Some(paused) = self.catalog.routing.mix("Paused_Mix") {
                self.resume_mix = Some(self.mix);
                self.set_mix(paused)?;
            }
        } else if rate != Rate::PAUSED
            && let Some(previous) = self.resume_mix.take()
        {
            self.set_mix(previous)?;
        }
        self.clock.set_rate(self.now, rate);
        self.emit(Key::default(), Time::Ui(self.now), Action::Rate(rate))
    }

    /// Restate the game time of the committed boundary, after a server pause or a correction of
    /// the playout. A cue still to come keeps its own game time. What already sounds, blocks or
    /// cools down keeps its distance from now, so no fade restarts and no speaker is released.
    pub fn align(&mut self, game: AudioTime) {
        let delta = game.0 - self.clock.game_at(self.now).0;
        if delta == 0 {
            return;
        }
        let shift = |time: &mut Time| {
            if let Time::Game(at) = time {
                at.0 += delta;
            }
        };
        for live in &mut self.active {
            shift(&mut live.job.request.at);
            shift(&mut live.began);
            if let Some(deadline) = &mut live.deadline {
                shift(deadline);
            }
        }
        // A layer waiting on a sounding parent was timed by the clock being corrected.
        for pending in self.pending.iter_mut().filter(|p| p.job.parent.is_some()) {
            shift(&mut pending.job.request.at);
        }
        self.placements
            .iter_mut()
            .flat_map(ambient::Placement::due)
            .for_each(shift);
        for repeat in &mut self.repeats {
            shift(&mut repeat.expires);
        }
        for history in self.dialogue.speakers.values_mut() {
            let times = history.mute.iter_mut();
            times
                .chain(history.cooldown.values_mut())
                .chain(history.concepts.values_mut())
                .for_each(shift);
        }
        for reply in &mut self.dialogue.replies {
            shift(&mut reply.at);
        }
        self.clock = Clock::new(self.now, game, self.clock.rate);
    }

    /// Restate the game time at `at` (at or ahead of the committed boundary) so a slow frame
    /// aligns before committing its own cues.
    pub fn align_at(&mut self, at: Sample, game: AudioTime) {
        let frames = i128::from(at.0) - i128::from(self.now.0);
        self.align(AudioTime(game.0 - frames * i128::from(self.clock.rate.0)));
    }

    /// Push unstarted root cues and random ambient timers whose scheduled sample fell behind
    /// `floor` (e.g. while a slow frame was at work) forward to `floor` so no newly started sound
    /// loses its beginning to what the output device has already played.
    pub fn defer_unstarted(&mut self, floor: Sample) {
        let lift = |time: &mut Time, clock: Clock| {
            if clock.sample(*time).is_some_and(|at| at < floor) {
                *time = match *time {
                    Time::Ui(_) => Time::Ui(floor),
                    Time::Game(_) => Time::Game(clock.game_at(floor)),
                };
            }
        };
        let clock = self.clock;
        for pending in &mut self.pending {
            if pending.job.parent.is_none() {
                lift(&mut pending.job.request.at, clock);
                if let Some(due) = &mut pending.job.due
                    && *due < floor
                {
                    *due = floor;
                }
            }
        }
        for due in self.placements.iter_mut().flat_map(ambient::Placement::due) {
            lift(due, clock);
        }
    }

    /// Adopt a catalogue that only appends to the current one, such as after a speaker's bank
    /// arrives. Every index already in use keeps its meaning.
    pub fn extend_catalog(&mut self, catalog: Arc<Catalog>) -> Result<(), Error> {
        if !catalog.extends(&self.catalog) {
            return Err(Error::UnknownAsset);
        }
        self.catalog = catalog;
        Ok(())
    }

    /// A request is eligible only in this feed, for this listener and at the supplied
    /// spatial precision. Reject it before creating any observable history.
    fn authorize(&self, request: Request) -> Result<Option<Source>, Error> {
        if request.epoch != self.epoch {
            return Err(Error::StaleEpoch);
        }
        Ok(request.source.filter(|&source| {
            request.audience.includes(self.perspective) && self.view.resolve(source).is_some()
        }))
    }
    pub fn submit(&mut self, cue: Cue) -> Result<(), Error> {
        self.submit_group(cue, &[])
    }
    /// Start what sounds until its key is cancelled. Another start of the same sound, near and just
    /// before it, only puts one off that goes round and round: what it belongs to is not over by
    /// then. One that plays once is left out, as ever.
    pub fn submit_lasting(&mut self, cue: Cue) -> Result<(), Error> {
        self.submit_job(cue, &[], true)
    }
    /// An indexed stack is all-or-nothing. Losing any group member revokes the
    /// occurrence. It never reads undisclosed entity indices from an asset.
    pub fn submit_group(&mut self, cue: Cue, members: &[crate::Follow]) -> Result<(), Error> {
        self.submit_job(cue, members, false)
    }
    fn submit_job(
        &mut self,
        cue: Cue,
        members: &[crate::Follow],
        lasting: bool,
    ) -> Result<(), Error> {
        let Some(source) = self.authorize(cue.request)? else {
            return Ok(());
        };
        if members.len() > 64 {
            return Err(Error::WorkLimit);
        }
        if !members.is_empty()
            && (source != Source::Follow(members[0])
                || members
                    .iter()
                    .any(|id| !self.view.emitters.contains_key(id)))
        {
            return Ok(());
        }
        self.enqueue(Job {
            group: members.into(),
            request: cue.request,
            due: None,
            event: cue.event,
            source,
            parent: None,
            path: 0,
            cycle: 0,
            depth: 0,
            args: Fields::new(),
            speech: None,
            concept: None,
            scene_offset: 0,
            independent: false,
            lasting,
        })
    }
    fn enqueue(&mut self, job: Job) -> Result<(), Error> {
        if job.event.index() >= self.catalog.event_count() {
            return Err(Error::UnknownAsset);
        }
        if job.depth >= MAX_DEPTH {
            return Err(Error::WorkLimit);
        }
        if self.pending.len() >= MAX_PENDING {
            return Err(Error::PendingFull);
        }
        if self.cancelled.contains(&job.request.key)
            || self.pending.iter().any(|p| same(&p.job, &job))
            || self.active.iter().any(|p| same(&p.job, &job))
        {
            return Ok(());
        }
        self.pending.push(Pending {
            job,
            prepared: None,
            waiting: None,
        });
        Ok(())
    }
    /// Stops all layers of exactly this role and marker. An equal-sample cancel wins.
    pub fn cancel(&mut self, key: Key, reason: End) -> Result<(), Error> {
        if self.cancelled.len() >= MAX_PENDING {
            return Err(Error::WorkLimit);
        }
        self.cancelled.insert(key);
        self.placements.retain(|p| p.key != key);
        self.pending.retain(|p| p.job.request.key != key);
        let mut i = 0;
        while i < self.active.len() {
            let live = &self.active[i];
            if live.job.request.key != key {
                i += 1;
                continue;
            }
            let fade = match reason {
                End::Interrupted | End::Cancelled => {
                    live.playing.as_ref().map_or(0, |p| p.start.fade_out)
                }
                _ => 0,
            };
            self.stop(i, reason, fade)?;
            if fade != 0 {
                i += 1;
            }
        }
        Ok(())
    }

    fn stop(&mut self, i: usize, reason: End, fade: u32) -> Result<(), Error> {
        let live = &self.active[i];
        let (id, request) = (live.id, live.job.request);
        if live.playing.is_some() {
            let logical = self.logical(request.at);
            let job = self.active[i].job.clone();
            self.emit(request.key, logical, Action::Stop { id, reason, fade })?;
            let first_silent = Sample(self.now.0.saturating_add(u64::from(fade)));
            self.report(
                &job,
                Decision::Ended {
                    id,
                    reason,
                    first_silent,
                },
            );
            if fade != 0 {
                let p = self.active[i].playing.as_mut().expect("playing voice");
                p.fading = Some(Sample(self.now.0.saturating_add(u64::from(fade))));
                return Ok(());
            }
        }
        let removed = self.active.remove(i);
        if reason == End::Finished {
            self.finish_line(&removed.job)?;
        }
        if let Some(parent) = self
            .active
            .iter_mut()
            .find(|v| Some(v.id) == removed.job.parent)
        {
            parent.state.finished.insert(removed.job.path);
            parent.deadline = Some(Time::Ui(self.now));
        }
        self.pending
            .retain(|p| p.job.parent != Some(id) || p.job.independent);
        self.terminal(removed, reason)
    }
    fn logical(&self, domain: Time) -> Time {
        match domain {
            Time::Game(_) => Time::Game(self.clock.game_at(self.now)),
            Time::Ui(_) => Time::Ui(self.now),
        }
    }
    fn elapsed(&self, at: Time) -> i64 {
        let micros = match at {
            Time::Game(t) => (self.clock.game_at(self.now).0 - t.0) / i128::from(SAMPLE_RATE),
            Time::Ui(s) => {
                i128::from(self.now.0.saturating_sub(s.0)) * i128::from(UNIT)
                    / i128::from(SAMPLE_RATE)
            }
        };
        micros.clamp(0, i128::from(i64::MAX)) as i64
    }
}

fn same(a: &Job, b: &Job) -> bool {
    a.request.key == b.request.key && a.path == b.path && a.parent == b.parent && a.cycle == b.cycle
}
fn disclosed(view: &View, job: &Job) -> bool {
    view.resolve(job.source)
        .is_some_and(|source| job.speech.is_none() || !source.fogged)
        && job.group.iter().all(|id| view.emitters.contains_key(id))
        && job.speech.is_none_or(|s| s.speaker.permitted(view))
}
fn speed(clock: Clock, at: Time) -> Rate {
    if matches!(at, Time::Game(_)) {
        clock.rate
    } else {
        Rate::NORMAL
    }
}
impl Playing {
    fn cursor_at(&self, now: Sample, speed: Rate) -> Cursor {
        self.start.advance(
            self.cursor,
            self.start.step(speed),
            now.0.saturating_sub(self.anchor.0),
        )
    }
    fn end(&self, speed: Rate) -> Option<Sample> {
        let frames = self.start.until_end(self.cursor, speed, self.clip.frames());
        let end = frames.map(|n| Sample(self.anchor.0.saturating_add(n)));
        self.fading.into_iter().chain(end).min()
    }
}
