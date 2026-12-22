//! One lazy deadline per active segment. Cursor order is pass, clip time, then
//! authored traversal order. A loop's last-frame marker precedes the next start.
use super::{Animator, Handle, Segment, Track};
use crate::{Age, ClipId, GameTime, Marker, PoseInputs, SequenceGraph, Source, Span, Weight};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

/// The host queues this token. Replacement, cancellation and rate changes can
/// invalidate it. Always confirm via fire before forwarding a cue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deadline {
    pub at: GameTime,
    pub handle: Handle,
    pub pass: u64,
    pub clip: ClipId,
    pub marker: usize,
    pub edge: Edge,
    ordinal: usize,
}

#[derive(Clone, Copy)]
struct Entry {
    time: Span,
    suppress_constant: Option<bool>,
    clip: ClipId,
    marker: usize,
    edge: Edge,
}

#[derive(Default, Clone)]
pub(super) struct Schedule {
    entries: Vec<Entry>,
    pass: u64,
    next: usize,
}

impl Schedule {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.pass = 0;
        self.next = 0;
    }

    pub(super) fn rebuild(
        &mut self,
        graph: &SequenceGraph,
        pose: &PoseInputs,
        segment: &Segment,
        include_equal: bool,
    ) {
        self.clear();
        let span = segment.duration.0;
        self.collect(
            graph,
            pose,
            Source::Sequence(segment.sequence),
            [0, i64::from(span)],
            span,
        );
        self.entries.sort_by_key(|e| e.time);
        let mut age = segment.timing.age.micros();
        if segment.looping && span != 0 {
            self.pass = age / u64::from(span);
            age %= u64::from(span);
        }
        self.next = self.entries.partition_point(|e| {
            let time = u64::from(e.time.0);
            time < age || (!include_equal && time == age)
        });
        self.wrap(segment);
    }

    fn collect(
        &mut self,
        graph: &SequenceGraph,
        pose: &PoseInputs,
        source: Source,
        range: [i64; 2],
        span: u32,
    ) {
        match source {
            Source::Clip(id) => {
                let clip = graph.clip(id).expect("validated marker clip");
                let [start, end] = range;
                for (marker, event) in clip.markers.iter().enumerate() {
                    let mut push = |time: Span, edge: Edge| {
                        if time > clip.duration {
                            return;
                        }
                        let length = i128::from(clip.duration.0.max(1));
                        let offset = ((i128::from(end) - i128::from(start)) * i128::from(time.0)
                            + length / 2)
                            / length;
                        let time = i128::from(start) + offset;
                        if (0..=i128::from(span)).contains(&time) {
                            self.entries.push(Entry {
                                time: Span(time as u32),
                                suppress_constant: if edge == Edge::Start {
                                    event.suppress_constant
                                } else {
                                    None
                                },
                                clip: id,
                                marker,
                                edge,
                            });
                        }
                    };
                    push(event.at, Edge::Start);
                    if let Some(end) = event.end {
                        push(end, Edge::End)
                    }
                }
            }
            Source::Sequence(id) => {
                let seq = graph.sequence(id).expect("validated marker sequence");
                for sample in seq.grid.samples(pose) {
                    self.collect(graph, pose, sample.source, range, span);
                }
                for layer in &seq.layers {
                    let [a, _, _, d] = layer.envelope.0;
                    let mut child = range;
                    if let Some(parameter) = layer.parameter {
                        if layer
                            .envelope
                            .sample(crate::Cycle::ZERO, pose.get(parameter))
                            .0
                            == Weight::ZERO
                        {
                            continue;
                        }
                    } else if a != d {
                        let [start, end] = range;
                        let length = i128::from(end) - i128::from(start);
                        child = [a, d].map(|p| {
                            let time = i128::from(start) + ((length * i128::from(p.0)) >> 16);
                            time.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
                        });
                    }
                    self.collect(graph, pose, layer.target, child, span);
                }
            }
        }
    }

    fn wrap(&mut self, segment: &Segment) {
        if self.next == self.entries.len()
            && segment.looping
            && segment.duration.0 != 0
            && !self.entries.is_empty()
        {
            self.pass += 1;
            self.next = 0;
        }
    }
}

impl Track {
    pub(super) fn suppresses_constant(&self, at: GameTime) -> bool {
        let Some(segment) = self.current() else {
            return false;
        };
        let Some(age) = segment.timing.age_at(at) else {
            return false;
        };
        let mut time = age.micros();
        if segment.looping && segment.duration.0 > 0 {
            time %= u64::from(segment.duration.0)
        }
        let end = self
            .schedule
            .entries
            .partition_point(|e| u64::from(e.time.0) <= time);
        self.schedule.entries[..end]
            .iter()
            .rev()
            .find_map(|e| e.suppress_constant)
            .unwrap_or(false)
    }

    fn next_marker(&self) -> Option<Deadline> {
        let current = self.current()?;
        let schedule = &self.schedule;
        let entry = schedule.entries.get(schedule.next)?;
        let offset = schedule.pass.checked_mul(u64::from(current.duration.0))?;
        let target = Age::from_micros(offset.checked_add(u64::from(entry.time.0))?)?;
        let timing = current.timing;
        // An explicit forward correction can cross pending markers at its own timestamp.
        let at = if target <= timing.age {
            timing.at
        } else {
            timing.reaches(target)?
        };
        Some(Deadline {
            at,
            handle: current.handle,
            pass: schedule.pass,
            clip: entry.clip,
            marker: entry.marker,
            edge: entry.edge,
            ordinal: schedule.next,
        })
    }
}

impl<'a> Animator<'a> {
    /// Before a fact at t, dispatch deadlines strictly before t. Apply cancellations
    /// first at equality. The base wins ties, then lower overlay indices.
    pub fn next_marker(&self) -> Option<Deadline> {
        let mut next = self
            .tracks
            .iter()
            .filter_map(Track::next_marker)
            .min_by_key(|d| d.at)?;
        if let Some(at) = self.suspended {
            if next.at > at {
                return None;
            }
            next.at = self.latest;
        }
        Some(next)
    }

    /// The markers `start` skipped because its action was already past them, each with the time
    /// it was due. Ask right after the start.
    pub fn skipped(&self, handle: Handle) -> impl Iterator<Item = (GameTime, &Marker)> {
        let track = &self.tracks[handle.slot.index()];
        let segment = track.current().filter(|s| s.handle == handle);
        segment.into_iter().flat_map(move |segment| {
            let schedule = &track.schedule;
            let past = schedule.entries[..schedule.next].iter();
            past.filter(|entry| entry.edge == Edge::Start)
                .filter_map(move |entry| {
                    let age = Age::from_micros(u64::from(entry.time.0))?;
                    let marker = self.graph.clip(entry.clip)?.markers.get(entry.marker)?;
                    Some((segment.timing.passed(age)?, marker))
                })
        })
    }

    /// Advances exactly one deadline. A stale or out-of-order token is inert.
    pub fn fire(&mut self, deadline: Deadline) -> Option<&Marker> {
        if self.next_marker() != Some(deadline) {
            return None;
        }
        let track = &mut self.tracks[deadline.handle.slot.index()];
        let current = track.segments.last()?;
        self.latest = deadline.at;
        track.schedule.next += 1;
        track.schedule.wrap(current);
        self.graph.clip(deadline.clip)?.markers.get(deadline.marker)
    }
}

/// Optional deadline for an activity that draws again at a cycle boundary.
/// The host enables this for continuing free variation, never inferred gameplay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variation {
    pub at: GameTime,
    pub handle: Handle,
    ordinal: u32,
}

impl Animator<'_> {
    pub fn next_variation(&self, slot: crate::Slot) -> Option<Variation> {
        if self.suspended.is_some() {
            return None;
        }
        let segment = self.current(slot)?;
        segment.activity?;
        let length = u64::from(segment.duration.0);
        let pass = segment.timing.age.micros().checked_div(length)? + 1;
        let at = segment.timing.reaches(Age::from_micros(pass * length)?)?;
        let ordinal = segment.key.ordinal.checked_add(u32::try_from(pass).ok()?)?;
        (at >= self.latest).then_some(Variation {
            at,
            handle: segment.handle,
            ordinal,
        })
    }

    pub fn vary(
        &mut self,
        due: Variation,
        active: &[crate::ModifierId],
    ) -> Result<Handle, super::AnimError> {
        let slot = due.handle.slot();
        if self.next_variation(slot) != Some(due) {
            return Err(super::AnimError::StaleHandle);
        }
        let current = self.current(slot).ok_or(super::AnimError::StaleHandle)?;
        let activity = current.activity.ok_or(super::AnimError::NoSequence)?;
        let intent = super::AnimIntent {
            selection: super::Selection::Activity(activity, active),
            phase: current.phase,
            key: crate::DrawKey {
                ordinal: due.ordinal,
                ..current.key
            },
            timing: crate::Timing {
                at: due.at,
                age: Age::ZERO,
                rate: current.timing.rate,
            },
        };
        self.start(slot, intent)
    }
}

impl Animator<'_> {
    pub(crate) fn suppression(&self, slot: crate::Slot) -> impl Iterator<Item = [u32; 2]> + '_ {
        self.tracks[slot.index()]
            .schedule
            .entries
            .iter()
            .filter_map(|e| Some([e.time.0, u32::from(e.suppress_constant?)]))
    }
}

impl super::AnimState<'_> {
    /// Active requests for PHYS. A hierarchy request may also be bound on a wearable.
    pub fn cloth_cues(self, mut emit: impl FnMut(crate::ClothCue<'_>, Weight)) {
        for track in &self.animator.tracks {
            let Some(segment) = track.current() else {
                continue;
            };
            let Some(sample) = self.current(segment.handle.slot()) else {
                continue;
            };
            let Some(age) = segment.timing.age_at(self.at) else {
                continue;
            };
            let mut time = age.micros();
            if segment.looping && segment.duration.0 > 0 {
                time %= u64::from(segment.duration.0)
            }
            for entry in &track.schedule.entries {
                if u64::from(entry.time.0) > time {
                    break;
                }
                if entry.edge != Edge::Start {
                    continue;
                }
                let marker = &self
                    .graph()
                    .clip(entry.clip)
                    .expect("validated clip")
                    .markers[entry.marker];
                let Some(cue) = marker.cloth_cue() else {
                    continue;
                };
                let elapsed =
                    Span((time - u64::from(entry.time.0)).min(u64::from(u32::MAX)) as u32);
                let weight = cue.weight(elapsed).product(sample.weight);
                if weight > Weight::ZERO {
                    emit(cue, weight)
                }
            }
        }
    }
}
