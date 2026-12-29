//! Discrete segment decisions. The host applies disclosed facts in timestamp order,
//! sampling the resulting state at any time up to its next change.
use crate::{
    ActivityId, Age, Cycle, DrawKey, GameTime, GestureSlot, ModifierId, PoseInputs, SequenceGraph,
    SequenceId, Span, Timing, Weight,
};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) enum GraphRef<'a> {
    Borrowed(&'a SequenceGraph),
    Shared(Arc<SequenceGraph>),
}

impl std::ops::Deref for GraphRef<'_> {
    type Target = SequenceGraph;

    fn deref(&self) -> &SequenceGraph {
        match self {
            Self::Borrowed(graph) => graph,
            Self::Shared(graph) => graph,
        }
    }
}

mod marker;
pub use marker::{Deadline, Edge, Variation};

pub const OVERLAYS: usize = 9;
const TRACKS: usize = OVERLAYS + 1;
const MAX_TRANSITION_SEGMENTS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Overlay(u8);

/// Overlay indices are zero-based and in composition order. Model autolayers never
/// occupy a slot in this array.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Slot {
    Base,
    Overlay(Overlay),
}

impl Slot {
    pub fn overlay(index: u8) -> Option<Self> {
        (usize::from(index) < OVERLAYS).then_some(Self::Overlay(Overlay(index)))
    }
    pub fn index(self) -> usize {
        match self {
            Self::Base => 0,
            Self::Overlay(Overlay(i)) => usize::from(i) + 1,
        }
    }
    pub fn all() -> impl Iterator<Item = Self> {
        std::iter::once(Self::Base).chain((0..OVERLAYS as u8).map(|i| Self::Overlay(Overlay(i))))
    }
}

/// The script supplies a symbolic slot. The client's routing data assigns its
/// overlay index. Keep an absent gesture distinct from all three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GestureSlots {
    default: Slot,
    absolute: Slot,
    attack: Slot,
}

impl GestureSlots {
    pub fn new(default: u8, absolute: u8, attack: u8) -> Option<Self> {
        if default == absolute || absolute == attack || attack == default {
            return None;
        }
        Some(Self {
            default: Slot::overlay(default)?,
            absolute: Slot::overlay(absolute)?,
            attack: Slot::overlay(attack)?,
        })
    }
    pub fn slot(self, kind: GestureSlot) -> Slot {
        match kind {
            GestureSlot::Default => self.default,
            GestureSlot::Absolute => self.absolute,
            GestureSlot::Attack => self.attack,
        }
    }
}

/// Disclosed phase or presentation role, independent of any asset name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Rest,
    Walk,
    Turn,
    Attack,
    Cast,
    Channel,
    Recovery,
    Gesture,
    Ambient,
    Constant,
    Death,
}

#[derive(Clone, Copy, Debug)]
pub enum Selection<'a> {
    Activity(ActivityId, &'a [ModifierId]),
    Named(SequenceId),
}

#[derive(Clone, Copy, Debug)]
pub struct AnimIntent<'a> {
    pub selection: Selection<'a>,
    pub phase: Phase,
    pub key: DrawKey,
    pub timing: Timing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Snap,
    Authored,
    Fade(Span),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimError {
    OutOfOrder,
    MarkerDue,
    StaleHandle,
    NoSequence,
    WrongGraph,
    TooManyTransitions,
    TimeOverflow,
}

impl std::fmt::Display for AnimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OutOfOrder => "animation input precedes the last applied timestamp",
            Self::MarkerDue => "dispatch the pending animation marker before advancing",
            Self::StaleHandle => "animation occurrence or deadline is no longer active",
            Self::NoSequence => "no eligible animation sequence",
            Self::WrongGraph => "animation inputs do not match the model graph",
            Self::TooManyTransitions => "too many simultaneous animation transitions",
            Self::TimeOverflow => "animation time or generation is out of range",
        })
    }
}

impl std::error::Error for AnimError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle {
    instance: crate::InstanceId,
    occurrence: crate::OccurrenceId,
    slot: Slot,
    generation: u64,
}

impl Handle {
    pub fn slot(self) -> Slot {
        self.slot
    }
    pub fn generation(self) -> u64 {
        self.generation
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fade {
    pub start: GameTime,
    pub duration: Span,
    pub from: Weight,
    pub to: Weight,
}

impl Fade {
    pub fn at(self, at: GameTime) -> Weight {
        let elapsed = at.0.saturating_sub(self.start.0).max(0) as u64;
        let t = Weight::ratio(elapsed, u64::from(self.duration.0));
        if self.to == Weight::ZERO {
            self.from.product(t.complement())
        } else {
            self.from.complement().product(t.complement()).complement()
        }
    }
}

/// Publish at event rate. A replacement invalidates its predecessor's handle
/// immediately, even while the predecessor remains visible during a transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub handle: Handle,
    pub activity: Option<ActivityId>,
    pub key: DrawKey,
    pub phase: Phase,
    pub sequence: SequenceId,
    pub duration: Span,
    pub looping: bool,
    pub timing: Timing,
    pub fade: Fade,
    pub fade_out: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerSample {
    pub handle: Handle,
    pub phase: Phase,
    pub sequence: SequenceId,
    pub cycle: Cycle,
    pub weight: Weight,
}

impl Segment {
    pub fn sample(&self, at: GameTime) -> Option<LayerSample> {
        let age = self.timing.age_at(at)?;
        let cycle = age.cycle(self.duration, self.looping);
        let mut weight = self.fade.at(at);
        if !self.looping && self.handle.slot != Slot::Base && self.duration.0 != 0 {
            let remaining = u64::from(self.duration.0).saturating_sub(age.micros());
            if remaining == 0 {
                weight = Weight::ZERO
            } else {
                weight = weight.min(Weight::ratio(remaining, u64::from(self.fade_out.0)))
            }
        }
        Some(LayerSample {
            handle: self.handle,
            phase: self.phase,
            sequence: self.sequence,
            cycle,
            weight,
        })
    }
}

#[derive(Clone, Default)]
struct Track {
    schedule: marker::Schedule,
    segments: Vec<Segment>,
}

impl Track {
    fn current(&self) -> Option<&Segment> {
        self.segments.last().filter(|s| s.fade.to == Weight::ONE)
    }

    fn fade_out(&mut self, at: GameTime, duration: Span) {
        self.segments.retain_mut(|s| {
            if duration.0 == 0 {
                return false;
            }
            let Some(sample) = s.sample(at) else {
                return false;
            };
            s.fade = Fade {
                start: at,
                duration,
                from: sample.weight,
                to: Weight::ZERO,
            };
            sample.weight != Weight::ZERO
        });
    }
}

#[derive(Clone)]
pub struct Animator<'a> {
    graph: GraphRef<'a>,
    drivers: PoseInputs,
    tracks: [Track; TRACKS],
    generation: u64,
    latest: GameTime,
    suspended: Option<GameTime>,
    // Whole suspension intervals shared by presentation integrators. Rendering
    // does not advance this offset, even when no samples occur during a hold.
    held_micros: u64,
}

impl<'a> Animator<'a> {
    pub fn graph(&self) -> &SequenceGraph {
        &self.graph
    }
    pub(crate) fn graph_ref(&self) -> GraphRef<'a> {
        self.graph.clone()
    }
    pub(crate) fn latest(&self) -> GameTime {
        self.latest
    }
    pub fn latest_time(&self) -> GameTime {
        self.latest
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn new(graph: &'a SequenceGraph) -> Self {
        Self::from_ref(GraphRef::Borrowed(graph))
    }

    pub fn new_shared(graph: Arc<SequenceGraph>) -> Animator<'static> {
        Animator::from_ref(GraphRef::Shared(graph))
    }

    fn from_ref(graph: GraphRef<'a>) -> Self {
        let drivers = PoseInputs::new(&graph);
        Self {
            graph,
            drivers,
            tracks: std::array::from_fn(|_| Track::default()),
            generation: 0,
            latest: GameTime(i64::MIN),
            suspended: None,
            held_micros: 0,
        }
    }

    /// The simulator supplies effective suspension, including any overlap or immunity.
    /// Keep every fade, nested layer and not-yet-crossed marker on the same anchor.
    pub fn suspend(&mut self, at: GameTime) -> Result<(), AnimError> {
        self.check_time(at)?;
        self.suspended.get_or_insert(at);
        self.latest = at;
        Ok(())
    }

    pub fn resume(&mut self, at: GameTime) -> Result<(), AnimError> {
        self.check_time(at)?;
        if let Some(frozen) = self.suspended.take() {
            // Both anchors precede frozen, so their shifted values cannot exceed at.
            let shift = at.0.abs_diff(frozen.0);
            self.held_micros += shift;
            for segment in self.tracks.iter_mut().flat_map(|t| &mut t.segments) {
                segment.timing.at.0 = segment.timing.at.0.saturating_add_unsigned(shift);
                segment.fade.start.0 = segment.fade.start.0.saturating_add_unsigned(shift);
            }
        }
        self.latest = at;
        Ok(())
    }

    /// Discard all presentation state on loss of disclosure. Retain generation
    /// monotonicity so a previous occupant's deadline cannot affect the new one.
    pub fn withdraw(&mut self, at: GameTime) -> Result<(), AnimError> {
        if at < self.latest {
            return Err(AnimError::OutOfOrder);
        }
        for track in &mut self.tracks {
            track.segments.clear();
            track.schedule.clear();
        }
        self.drivers.reset();
        self.suspended = None;
        self.held_micros = 0;
        self.latest = at;
        Ok(())
    }

    pub fn suspended_at(&self) -> Option<GameTime> {
        self.suspended
    }

    pub fn drivers(&self) -> &PoseInputs {
        &self.drivers
    }

    pub fn set_drivers(&mut self, at: GameTime, drivers: &PoseInputs) -> Result<(), AnimError> {
        self.check_time(at)?;
        if !drivers.fits(&self.graph) {
            return Err(AnimError::WrongGraph);
        }
        if self.drivers != *drivers {
            // Resolve a simultaneous crossing on the old bracket before changing the grid.
            if self.next_marker().is_some_and(|d| d.at == at) {
                return Err(AnimError::MarkerDue);
            }
            let at = self.suspended.unwrap_or(at);
            let mut updates = [None; TRACKS];
            for (track, update) in self.tracks.iter().zip(&mut updates) {
                let Some(current) = track.current() else {
                    continue;
                };
                let duration = self
                    .graph
                    .duration(current.sequence, drivers)
                    .ok_or(AnimError::WrongGraph)?;
                let age = current
                    .timing
                    .age_at(at)
                    .and_then(|age| age.rescale(current.duration, duration))
                    .ok_or(AnimError::TimeOverflow)?;
                *update = Some((duration, age));
            }
            for (track, update) in self.tracks.iter_mut().zip(updates) {
                if let Some((duration, age)) = update
                    && let Some(segment) = track.segments.last_mut()
                {
                    let anchor = Timing {
                        at,
                        age,
                        rate: segment.timing.rate,
                    };
                    if segment.duration != duration {
                        segment.duration = duration;
                        segment.timing = anchor;
                    }
                    track.schedule.rebuild(
                        &self.graph,
                        drivers,
                        &Segment {
                            timing: anchor,
                            ..*segment
                        },
                        false,
                    );
                }
            }
            self.drivers.clone_from(drivers);
        }
        self.latest = at;
        Ok(())
    }

    pub fn segments(&self, slot: Slot) -> &[Segment] {
        &self.tracks[slot.index()].segments
    }

    pub fn current(&self, slot: Slot) -> Option<&Segment> {
        self.tracks[slot.index()].current()
    }

    fn check_time(&self, at: GameTime) -> Result<(), AnimError> {
        if at < self.latest {
            return Err(AnimError::OutOfOrder);
        }
        if self.next_marker().is_some_and(|next| next.at < at) {
            return Err(AnimError::MarkerDue);
        }
        Ok(())
    }

    /// Start an explicitly reported occurrence. Repeated observations of the
    /// same action should update its handle, never reroll its variant.
    pub fn start(&mut self, slot: Slot, intent: AnimIntent<'_>) -> Result<Handle, AnimError> {
        self.check_time(intent.timing.at)?;
        let at = self.suspended.unwrap_or(intent.timing.at);
        let (id, activity) = match intent.selection {
            Selection::Activity(activity, active) => (
                self.graph
                    .select(activity, active, intent.key)
                    .ok_or(AnimError::NoSequence)?,
                Some(activity),
            ),
            Selection::Named(id) => (id, None),
        };
        let seq = self.graph.sequence(id).ok_or(AnimError::NoSequence)?;
        let duration = self
            .graph
            .duration(id, &self.drivers)
            .ok_or(AnimError::WrongGraph)?;
        let handle = Handle {
            instance: intent.key.instance,
            occurrence: intent.key.occurrence,
            slot,
            generation: self
                .generation
                .checked_add(1)
                .ok_or(AnimError::TimeOverflow)?,
        };
        let track = &mut self.tracks[slot.index()];
        let mut fade = seq.fade_in.unwrap_or_default();
        if let Some(current) = track.current() {
            fade = fade.min(current.fade_out);
        } else if slot == Slot::Base && track.segments.is_empty() {
            fade = Span(0);
        }
        if seq.flags.snap || intent.timing.age != Age::ZERO {
            fade = Span(0)
        }
        if fade.0 > 0
            && track.segments.len() >= MAX_TRANSITION_SEGMENTS
            && track
                .segments
                .iter()
                .all(|s| s.sample(at).is_some_and(|s| s.weight > Weight::ZERO))
        {
            return Err(AnimError::TooManyTransitions);
        }
        track.fade_out(at, fade);
        let resting_loop = match intent.selection {
            Selection::Activity(act, active) => self.graph.should_force_loop_activity(act, active),
            Selection::Named(seq_id) => {
                slot == Slot::Base
                    && intent.phase == Phase::Rest
                    && self.graph.is_resting_loop_sequence(seq_id)
            }
        };
        let segment = Segment {
            handle,
            activity,
            key: intent.key,
            phase: intent.phase,
            sequence: id,
            duration,
            looping: seq.flags.looping || resting_loop,
            timing: Timing {
                at,
                ..intent.timing
            },
            fade: Fade {
                start: at,
                duration: fade,
                from: Weight::ZERO,
                to: Weight::ONE,
            },
            fade_out: seq.fade_out.unwrap_or_default(),
        };
        track.schedule.rebuild(
            &self.graph,
            &self.drivers,
            &segment,
            intent.timing.age == Age::ZERO,
        );
        track.segments.push(segment);
        self.generation = handle.generation;
        self.latest = intent.timing.at;
        Ok(handle)
    }

    fn active(&mut self, handle: Handle, at: GameTime) -> Result<&mut Track, AnimError> {
        self.check_time(at)?;
        let track = &mut self.tracks[handle.slot.index()];
        if track.current().map(|s| s.handle) != Some(handle) {
            return Err(AnimError::StaleHandle);
        }
        Ok(track)
    }

    pub fn reanchor(
        &mut self,
        handle: Handle,
        phase: Phase,
        timing: Timing,
    ) -> Result<(), AnimError> {
        let anchor = self.suspended.unwrap_or(timing.at);
        let track = self.active(handle, timing.at)?;
        let current = track.segments.last_mut().ok_or(AnimError::StaleHandle)?;
        current.timing = Timing {
            at: anchor,
            ..timing
        };
        current.phase = phase;
        self.latest = timing.at;
        Ok(())
    }

    pub fn stop(&mut self, handle: Handle, at: GameTime, stop: Stop) -> Result<(), AnimError> {
        let anchor = self.suspended.unwrap_or(at);
        let track = self.active(handle, at)?;
        let duration = match stop {
            Stop::Snap => Span(0),
            Stop::Authored => track.current().ok_or(AnimError::StaleHandle)?.fade_out,
            Stop::Fade(span) => span,
        };
        track.fade_out(anchor, duration);
        self.latest = at;
        Ok(())
    }

    /// Use a snapshot of this animator when seeking before its latest input.
    pub fn state(&self, at: GameTime) -> Option<AnimState<'_>> {
        (at >= self.latest).then_some(AnimState {
            animator: self,
            at: self.suspended.unwrap_or(at),
            requested: at,
        })
    }
}

#[derive(Clone, Copy)]
pub struct AnimState<'a> {
    animator: &'a Animator<'a>,
    at: GameTime,
    requested: GameTime,
}

impl<'a> AnimState<'a> {
    pub(crate) fn physics_anchor(self, requested: GameTime) -> Option<GameTime> {
        (requested == self.requested)
            .then(|| GameTime(self.at.0.saturating_sub_unsigned(self.animator.held_micros)))
    }

    pub fn graph(self) -> &'a SequenceGraph {
        &self.animator.graph
    }
    pub fn drivers(self) -> &'a PoseInputs {
        self.animator.drivers()
    }
    fn sample(self, segment: &Segment) -> Option<LayerSample> {
        let mut layer = segment.sample(self.at)?;
        if segment.phase == Phase::Constant
            && self
                .animator
                .tracks
                .iter()
                .any(|track| track.suppresses_constant(self.at))
        {
            layer.weight = Weight::ZERO;
        }
        Some(layer)
    }

    pub fn current(self, slot: Slot) -> Option<LayerSample> {
        self.sample(self.animator.current(slot)?)
    }
    pub fn layers(self, slot: Slot) -> impl Iterator<Item = LayerSample> + 'a {
        self.animator
            .segments(slot)
            .iter()
            .filter_map(move |s| self.sample(s))
            .filter(|s| s.weight > Weight::ZERO)
    }
}
