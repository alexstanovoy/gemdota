use super::*;

impl AudioEngine {
    /// Commit [sample(), until). Supply all changes at the current boundary first.
    /// Missing decodes can be inserted before the next call. An overflow requires
    /// an epoch reset, never delivery of an incomplete stream.
    pub fn advance(&mut self, until: Sample, media: &Media) -> Result<(), Error> {
        let _ = self.advance_inner(until, media, false)?;
        Ok(())
    }

    /// Commit [sample(), until), pausing at the first sample where a due cue newly waits on an
    /// undecoded clip so the host can decode that chosen clip without delaying the cue a frame.
    /// Returns `true` when `until` was reached, or `false` when paused for a decode.
    pub fn advance_until_waiting(&mut self, until: Sample, media: &Media) -> Result<bool, Error> {
        self.advance_inner(until, media, true)
    }

    fn advance_inner(
        &mut self,
        until: Sample,
        media: &Media,
        pause_on_wait: bool,
    ) -> Result<bool, Error> {
        if until < self.now {
            return Err(Error::TimeReversed);
        }
        let mut budget = MAX_COMMANDS;
        while self.now < until {
            self.expire()?;
            self.finish_tracks()?;
            let dirty = std::mem::take(&mut self.dirty);
            let mut i = 0;
            while i < self.active.len() {
                let live = &self.active[i];
                if (dirty
                    || live
                        .deadline
                        .and_then(|t| self.clock.sample(t))
                        .is_some_and(|d| d <= self.now))
                    && live.playing.as_ref().is_none_or(|p| p.fading.is_none())
                {
                    budget = budget.checked_sub(1).ok_or(Error::WorkLimit)?;
                    let previous = self.active.len();
                    self.refresh(i)?;
                    if self.active.len() < previous {
                        continue;
                    }
                }
                i += 1;
            }
            self.finish_tracks()?;
            let mut next = self.schedule_ambient(until)?;
            while let Some(i) = self.pending.iter().position(|p| {
                p.waiting.is_none_or(|id| media.get(id).is_some())
                    && self
                        .clock
                        .sample(p.job.request.at)
                        .is_some_and(|s| s <= self.now)
            }) {
                budget = budget.checked_sub(1).ok_or(Error::WorkLimit)?;
                let pending = self.pending.remove(i);
                self.start(pending, media)?;
                self.finish_tracks()?;
            }
            if pause_on_wait
                && self.pending.iter().any(|p| {
                    p.waiting.is_some_and(|id| media.get(id).is_none())
                        && self
                            .clock
                            .sample(p.job.request.at)
                            .is_some_and(|s| s <= self.now)
                })
            {
                return Ok(false);
            }

            for live in &self.active {
                let end = live
                    .playing
                    .as_ref()
                    .and_then(|p| p.end(speed(self.clock, live.job.request.at)));
                let deadline = live.deadline.and_then(|d| self.clock.sample(d));
                for time in end.into_iter().chain(deadline) {
                    if time > self.now {
                        next = next.min(time);
                    }
                }
            }
            for p in &self.pending {
                if let Some(at) = self.clock.sample(p.job.request.at)
                    && at > self.now
                {
                    next = next.min(at);
                }
            }
            self.now = next;
            self.cancelled.clear();
        }
        Ok(true)
    }

    pub(super) fn expire(&mut self) -> Result<(), Error> {
        let mut repeats = std::mem::take(&mut self.repeats);
        repeats.retain(|repeat| self.holds(repeat));
        self.repeats = repeats;
        let mut i = 0;
        while i < self.active.len() {
            let v = &self.active[i];
            if let Some(p) = &v.playing
                && p.end(speed(self.clock, v.job.request.at))
                    .is_some_and(|s| s <= self.now)
            {
                if p.fading.is_some() {
                    let live = self.active.remove(i);
                    self.terminal(live, End::Cancelled)?;
                } else {
                    self.stop(i, End::Finished, 0)?;
                }
            } else {
                i += 1;
            }
        }
        Ok(())
    }

    // End commands may stop other tracks. Drain iteratively so a graph cannot
    // recurse through the host stack. Each iteration retires at least one id.
    fn finish_tracks(&mut self) -> Result<(), Error> {
        while let Some(id) = self.endings.pop_first() {
            if let Some(i) = self.active.iter().position(|v| v.id == id) {
                self.stop(i, End::Limit, 0)?;
            }
        }
        Ok(())
    }
    pub(super) fn terminal(&mut self, mut removed: Live, reason: End) -> Result<(), Error> {
        if !removed.terminal
            || reason == End::VisibilityLost
            || !disclosed(&self.view, &removed.job)
        {
            return Ok(());
        }
        let elapsed = self.elapsed(removed.job.request.at);
        let out = self.evaluate(&removed.job, &mut removed.state, elapsed, true, true)?;
        self.stop_requests(&removed.job, &out);
        self.variables.extend(out.writes);
        Ok(())
    }
    fn stop_requests(&mut self, job: &Job, out: &Evaluation) {
        if out.stops.is_empty() && out.limits.is_empty() {
            return;
        }
        for live in &self.active {
            if live
                .track
                .as_ref()
                .is_some_and(|q| out.stops.contains(&q.name))
                || out
                    .limits
                    .iter()
                    .any(|limit| limit.max == 0 && self.match_limit(limit, live, job))
            {
                self.endings.insert(live.id);
            }
        }
    }

    fn evaluate(
        &self,
        job: &Job,
        state: &mut State,
        elapsed: i64,
        stopped: bool,
        finished: bool,
    ) -> Result<Evaluation, Error> {
        let emitter = self.view.resolve(job.source).ok_or(Error::StaleEpoch)?;
        let ctx = Context {
            emitter: &emitter,
            view: &self.view,
            members: &job.group,
            listener: self.view.listener,
            source: job.source,
            key: job.request.key,
            seed: self.seed,
            path: job.path,
            cycle: job.cycle,
            mix: self.mix,
            history: &self.selection,
            variables: &self.variables,
            elapsed,
            stopped,
            finished,
            args: &job.args,
        };
        self.catalog
            .evaluate(job.event, ctx, state)
            .map_err(Error::Stack)
    }

    fn refresh(&mut self, i: usize) -> Result<(), Error> {
        let mut live = self.active.swap_remove(i);
        let elapsed = self.elapsed(live.job.request.at);
        let out = self.evaluate(&live.job, &mut live.state, elapsed, false, false)?;
        if out.exit || out.voice.is_none() && live.playing.is_some() {
            let last = self.active.len();
            self.active.push(live);
            self.active.swap(i, last);
            self.stop(i, End::OutOfRange, 0)?;
            return Ok(());
        }
        if let (Some(voice), Some(p)) = (&out.voice, &mut live.playing) {
            let (gain, ramp) = self.ramp(&live.job, &live.state, voice)?;
            if p.start.gain != gain {
                self.emit(
                    live.job.request.key,
                    self.logical(live.job.request.at),
                    Action::Change {
                        id: live.id,
                        gain,
                        ramp,
                    },
                )?;
                p.start.gain = gain;
            }
        }
        live.deadline = self.wake(&live.job, &out, elapsed);
        self.stop_requests(&live.job, &out);
        self.effects(&live.job, live.id, live.began, out)?;
        let last = self.active.len();
        self.active.push(live);
        self.active.swap(i, last);
        Ok(())
    }
    fn wake(&self, job: &Job, out: &Evaluation, elapsed: i64) -> Option<Time> {
        let us = out.deadline?;
        // A comparison on elapsed time first holds at the sample on or after the threshold.
        let when = job
            .request
            .at
            .offset((us as u128 * u128::from(SAMPLE_RATE)).div_ceil(UNIT as u128) as u64);
        if us <= elapsed || self.clock.sample(when).is_some_and(|s| s <= self.now) {
            None
        } else {
            Some(when)
        }
    }

    fn start(&mut self, pending: Pending, media: &Media) -> Result<(), Error> {
        let Pending {
            mut job,
            prepared,
            waiting,
        } = pending;
        if !disclosed(&self.view, &job) {
            return Ok(());
        }
        let (out, state) = if let Some(prepared) = prepared {
            let (mut out, mut state) = *prepared;
            // Assets may have arrived after the listener, source or bus changed.
            // Preserve the once-only selection and repeat checks, resample live inputs.
            if out.voice.is_some() {
                let fresh =
                    self.evaluate(&job, &mut state, self.elapsed(job.request.at), false, false)?;
                if fresh.exit || fresh.voice.is_none() {
                    self.report(&job, Decision::Expired);
                    return Ok(());
                }
                out.voice = fresh.voice;
                out.deadline = fresh.deadline;
            }
            (out, state)
        } else {
            let mut state = State::default();
            let out = self.evaluate(&job, &mut state, 0, false, false)?;
            if out.exit {
                self.report(&job, Decision::Refused);
                return Ok(());
            }
            let delay = out
                .voice
                .as_ref()
                .map_or(0, |v| v.delay)
                .max(self.sync_delay(out.queue.as_ref()));
            job.request.at = job.request.at.offset(delay);
            (out, state)
        };
        let scheduled = self.clock.sample(job.request.at);
        if scheduled.is_none_or(|s| s > self.now) {
            self.pending.push(Pending {
                job,
                prepared: Some(Box::new((out, state))),
                waiting: None,
            });
            return Ok(());
        }
        if out.test_block
            && let Some(over) = self.blocked(&job)
        {
            let once = out.voice.as_ref().is_some_and(|voice| {
                let clip = media.get(voice.clip);
                !voice.looping && clip.is_some_and(|clip| clip.loop_range().is_none())
            });
            if job.lasting && !once {
                // It is due anew then, which is always later than now.
                job.request.at = over;
                job.due = None;
                self.pending.push(Pending {
                    job,
                    prepared: Some(Box::new((out, state))),
                    waiting: None,
                });
            } else {
                self.report(&job, Decision::Repeat);
            }
            return Ok(());
        }
        let id = VoiceId(self.next_id);
        let due = job.due.get_or_insert(scheduled.expect("due"));
        let skipped = self.now.0.saturating_sub(due.0);
        let playing = if let Some(voice) = &out.voice {
            let Some(clip) = media.get(voice.clip) else {
                let wanted = voice.clip;
                if waiting.is_none() {
                    self.report(&job, Decision::Waiting(wanted));
                }
                self.pending.push(Pending {
                    job,
                    prepared: Some(Box::new((out, state))),
                    waiting: Some(wanted),
                });
                return Ok(());
            };
            let Some(mut playing) = self.prepare(&job, id, voice, clip, skipped) else {
                self.report(&job, Decision::Expired);
                return Ok(());
            };
            (playing.start.gain, playing.start.fade_in) = self.ramp(&job, &state, voice)?;
            Some(playing)
        } else {
            None
        };

        let keep =
            playing.is_some() || out.dependent || out.deadline.is_some() || out.queue.is_some();
        if keep && playing.is_none() && self.active.len() - self.voice_count() >= MAX_DIRECTORS {
            return Err(Error::WorkLimit);
        }
        if !self.reserve(&job, &out, playing.as_ref())? {
            return Ok(());
        }
        self.next_id += 1;
        if let Some(p) = &playing {
            self.emit(job.request.key, job.request.at, Action::Start(p.start))?;
            self.report(&job, Decision::Start { id, skipped });
            self.begin_line(&job);
        } else if out.children.is_empty() && !keep {
            self.report(&job, Decision::Silent);
        }
        let deadline = self.wake(&job, &out, 0);
        let terminal = out.queue.is_some() || !out.writes.is_empty() || out.dependent;
        let (kind, duration, track) = (out.kind, out.duration, out.queue.clone());
        let began = self.logical(job.request.at);
        self.effects(&job, id, began, out)?;
        if keep {
            self.active.push(Live {
                id,
                job,
                began,
                state,
                playing,
                deadline,
                kind,
                duration,
                track,
                terminal,
            });
        }
        Ok(())
    }

    // The envelope endpoints come from the same program. Several stacks start
    // above zero. A preview must never commit opvar writes or child starts.
    fn ramp(&self, job: &Job, state: &State, voice: &Voice) -> Result<(crate::Gain, u32), Error> {
        let length = u64::from(voice.fade_in);
        if length == 0 {
            return Ok((voice.gain, 0));
        }
        let remaining = length.saturating_sub(frames(self.elapsed(job.request.at)));
        if remaining == 0 {
            return Ok((voice.gain, 0));
        }
        let end = (length * UNIT as u64).div_ceil(u64::from(SAMPLE_RATE)) as i64;
        let target = self
            .evaluate(job, &mut state.clone(), end, false, false)?
            .voice;
        Ok((target.map_or(voice.gain, |v| v.gain), remaining as u32))
    }

    fn prepare(
        &self,
        job: &Job,
        id: VoiceId,
        voice: &Voice,
        clip: &Arc<Clip>,
        skipped: u64,
    ) -> Option<Playing> {
        if voice.pitch == Rate::PAUSED {
            return None;
        }
        let mut looping = clip
            .loop_range()
            .map(|r| [r.start, r.end])
            .or_else(|| voice.looping.then_some([0, clip.frames()]));
        if voice.restart > 0 {
            let to_frame = |us: i64| {
                u32::try_from(
                    (i128::from(us.max(0)) * i128::from(clip.rate()) + i128::from(UNIT) / 2)
                        / i128::from(UNIT),
                )
                .ok()
            };
            let a = to_frame(voice.start)?;
            let b = a.checked_add(to_frame(voice.restart)?)?;
            if a >= b || b > clip.frames() {
                return None;
            }
            looping = Some([a, b]);
        }
        let mut start = Start {
            id,
            parent: job.parent,
            event: job.event,
            clip: voice.clip,
            variant: voice.variant,
            source: job.source,
            group: voice.group,
            priority: self.catalog.routing().priority(voice.group),
            cursor: Cursor::at(0),
            rate: clip.rate(),
            looping,
            pitch: voice.pitch,
            onset: voice.gain,
            gain: voice.gain,
            fade_in: voice.fade_in,
            fade_out: voice.fade_out,
            speech: job.speech,
            has_lips: clip.lips().is_some(),
        };
        if skipped > 0 {
            let elapsed = match job.request.at {
                Time::Ui(_) => u128::from(skipped) * UNIT as u128,
                Time::Game(t) => (self.clock.game_at(self.now).0 - t.0).max(0) as u128,
            };
            let advance =
                elapsed.saturating_mul(u128::from(start.rate) * u128::from(start.pitch.0));
            start.cursor = start.advance(start.cursor, advance, 1);
        }
        if start.cursor.frame() >= clip.frames() {
            return None;
        }
        Some(Playing {
            start,
            clip: Arc::clone(clip),
            anchor: self.now,
            cursor: start.cursor,
            fading: None,
        })
    }

    /// There is no room for `clip` yet, so what waits for it goes on waiting. But whatever would be
    /// over by now, by the length that `outline` tells, is not heard any more, and its speaker is
    /// free again.
    pub fn expire_waiting(&mut self, clip: ClipId, outline: &Clip) {
        if outline.frames() == 0 {
            return;
        }
        let outline = Arc::new(outline.clone());
        let mut over = Vec::new();
        for (index, pending) in self.pending.iter().enumerate() {
            let voice = pending.prepared.as_ref().and_then(|p| p.0.voice.as_ref());
            let Some((voice, due)) = voice.zip(pending.job.due) else {
                continue;
            };
            let skipped = self.now.0.saturating_sub(due.0);
            let playing = || self.prepare(&pending.job, VoiceId(0), voice, &outline, skipped);
            if pending.waiting == Some(clip) && playing().is_none() {
                over.push(index);
            }
        }
        for index in over.into_iter().rev() {
            let pending = self.pending.remove(index);
            self.report(&pending.job, Decision::Expired);
        }
    }

    /// Do what a sound that `began` then does to others.
    fn effects(
        &mut self,
        job: &Job,
        id: VoiceId,
        began: Time,
        out: Evaluation,
    ) -> Result<(), Error> {
        for tag in out.unsupported {
            self.report(job, Decision::Unsupported(tag));
        }
        self.variables.extend(out.writes);
        let variants = self.catalog.files(job.event).count();
        for (op, index) in out.choices {
            let history = self.selection.entry((job.event, op)).or_default();
            if history.len() >= variants {
                history.clear();
            }
            history.push(index);
        }
        for block in out.blocks {
            if self.repeats.len() >= MAX_PENDING {
                return Err(Error::WorkLimit);
            }
            let source = job.source;
            // Not from when it was due: its clip may have come late.
            let expires = began.offset(block.duration);
            let point = vector(self.view.resolve(source).ok_or(Error::StaleEpoch)?.point);
            self.repeats.push(Repeat {
                block,
                event: job.event,
                source,
                point,
                expires,
            });
        }
        for (path, event, args, independent) in out.children {
            let mut request = job.request;
            request.at = self.logical(request.at);
            self.enqueue(Job {
                request,
                due: None,
                group: job.group.clone(),
                source: job.source,
                event,
                parent: Some(id),
                path,
                cycle: job.cycle,
                depth: job.depth + 1,
                args,
                speech: job.speech,
                concept: job.concept.clone(),
                scene_offset: job.scene_offset,
                independent,
                lasting: job.lasting,
            })?;
        }
        Ok(())
    }

    /// Until when another start of the same sound keeps `job` from starting, which is later than now.
    fn blocked(&self, job: &Job) -> Option<Time> {
        let here = vector(self.view.resolve(job.source).expect("authorized").point);
        let mut repeats = self.repeats.iter().filter(|r| self.holds(r));
        let block = repeats.find(|r| {
            let m = &r.block.matcher;
            m.matches(self.catalog.name(job.event), self.catalog.name(r.event))
                && (!m.entity || same_entity(job.source, r.source))
                && (r.block.distance < 0 || length(difference(here, r.point)) <= r.block.distance)
        });
        block.map(|block| block.expires)
    }

    /// Whether a block is not over yet.
    fn holds(&self, repeat: &Repeat) -> bool {
        let over = self.clock.sample(repeat.expires);
        over.is_none_or(|over| over > self.now)
    }

    fn sync_delay(&self, track: Option<&Queue>) -> u64 {
        let Some(target) = track.filter(|q| !q.sync.is_empty()) else {
            return 0;
        };
        for live in &self.active {
            if let Some(current) = live.track.as_ref().filter(|t| t.name == target.sync) {
                let elapsed = frames(self.elapsed(live.job.request.at));
                let earliest = elapsed.saturating_add(target.lead);
                let duration = current.end.saturating_sub(current.lead);
                let offset = earliest
                    .saturating_sub(current.lead)
                    .checked_div(duration)
                    .unwrap_or(0)
                    * duration;
                if let Some(sync) = current
                    .sync_points
                    .iter()
                    .map(|v| v.saturating_add(offset))
                    .find(|&point| point >= earliest)
                {
                    return sync - earliest;
                }
            }
        }
        0
    }

    /// Preflight all limits and the incoming clip before taking any existing voice.
    fn reserve(
        &mut self,
        job: &Job,
        out: &Evaluation,
        incoming: Option<&Playing>,
    ) -> Result<bool, Error> {
        let mut remove = BTreeSet::new();
        let replacing = |live: &Live| {
            incoming.is_some()
                && job.request.key != live.job.request.key
                && job
                    .speech
                    .zip(live.job.speech)
                    .is_some_and(|(new, old)| new.speaker == old.speaker)
        };
        for live in &self.active {
            if replacing(live) {
                remove.insert(live.id);
            }
            let Some(track) = &live.track else { continue };
            if out.stops.contains(&track.name) {
                remove.insert(live.id);
            }
            if let Some(q) = &out.queue
                && !q.name.is_empty()
                && q.name == track.name
            {
                if !q.override_priority
                    && (track.priority > q.priority
                        || (track.priority == q.priority && q.block_equal))
                {
                    self.report(job, Decision::Limited);
                    return Ok(false);
                }
                remove.insert(live.id);
            }
        }
        for limit in &out.limits {
            let mut matches = Vec::new();
            for live in &self.active {
                if self.match_limit(limit, live, job) {
                    matches.push(live.id);
                }
            }
            let reserved = usize::from(
                limit.matches(self.catalog.name(job.event), self.catalog.name(job.event)),
            );
            let excess = matches
                .len()
                .saturating_sub(limit.max.saturating_sub(reserved));
            if excess > 0 && !limit.oldest {
                self.report(job, Decision::Limited);
                return Ok(false);
            }
            let end = matches.len();
            remove.extend(if limit.oldest {
                &matches[..excess]
            } else {
                &matches[end - excess..]
            });
        }
        if let Some(new) = incoming
            && self
                .active
                .iter()
                .filter(|v| v.playing.is_some() && !remove.contains(&v.id))
                .count()
                >= MAX_VOICES
        {
            let target = self
                .active
                .iter()
                .filter_map(|v| {
                    let p = v.playing.as_ref()?;
                    let audible = self.audibility(p);
                    Some((
                        p.start.priority,
                        audible,
                        v.job.due.unwrap_or(p.anchor),
                        v.job.request.key,
                        v.id,
                    ))
                })
                .min();
            let Some((priority, peak, _, _, id)) = target else {
                return Err(Error::WorkLimit);
            };
            let incoming_peak = self.audibility(new);
            if incoming_peak == 0 || (new.start.priority, incoming_peak) < (priority, peak) {
                self.report(job, Decision::Refused);
                return Ok(false);
            }
            let i = self
                .active
                .iter()
                .position(|v| v.id == id)
                .expect("eligible voice");
            let old = self.active[i].job.clone();
            if self.view.resolve(old.source).is_some_and(|e| e.local) {
                self.counts.local_stolen += 1;
            }
            self.report(&old, Decision::Stolen);
            self.stop(i, End::Stolen, 0)?;
        }
        if incoming.is_some()
            && let Some(speech) = job.speech
        {
            self.dialogue
                .replies
                .retain(|r| r.from.speaker != speech.speaker);
        }
        for id in remove {
            if let Some(i) = self.active.iter().position(|v| v.id == id) {
                let reason = if replacing(&self.active[i]) {
                    End::Interrupted
                } else {
                    End::Limit
                };
                self.stop(i, reason, 0)?;
            }
        }
        Ok(true)
    }
    fn audibility(&self, voice: &Playing) -> u128 {
        if voice.fading.is_some() {
            return 0;
        }
        let level = self
            .catalog
            .routing
            .gain_millionths(self.mix, voice.start.group)
            .max(0) as u128;
        u128::from(voice.start.gain.peak()) * u128::from(voice.clip.peak_millionths()) * level
    }
    fn match_limit(&self, limit: &Limit, live: &Live, job: &Job) -> bool {
        limit.matches(
            self.catalog.name(live.job.event),
            self.catalog.name(job.event),
        ) && (!limit.entity || same_entity(live.job.source, job.source))
            && limit.kind.is_none_or(|kind| kind == live.kind)
            && live.duration >= limit.minimum
    }
}

fn same_entity(a: Source, b: Source) -> bool {
    match (a, b) {
        (Source::Follow(a), Source::Follow(b)) => a.subject == b.subject,
        _ => a == b,
    }
}
