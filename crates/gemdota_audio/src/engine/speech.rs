use super::*;
use crate::{
    Book, BookId, Choice, Query, Reply, RuleId, Speaker, Subject,
    dialogue::{History, Policy},
    draw::select,
    mix::fixed,
};
use heatel::{face::Scene, sound::Lipsync};

/// How many speakers the engine remembers at once.
const MAX_SPEAKERS: usize = 1024;

impl Speaker {
    pub(super) fn permitted(self, view: &View) -> bool {
        match self {
            Self::Announcer => true,
            Self::Unit(handle) => view.visible(handle),
        }
    }
}

/// World and portrait share one immutable clip, source phase and (optional) VCD.
#[derive(Debug)]
pub struct Face<'a> {
    pub voice: VoiceId,
    pub clip: ClipId,
    pub cursor: Cursor,
    pub micros: u64,
    pub lips: Option<&'a Lipsync>,
    pub expression: Option<&'a Scene>,
    pub scene_micros: u64,
}
impl Face<'_> {
    pub fn phoneme(&self) -> Option<u32> {
        let t = i64::try_from(self.micros).ok()?;
        let phonemes = &self.lips?.phonemes;
        let next = phonemes.partition_point(|v| fixed(v.start) <= t);
        let p = phonemes.get(next.checked_sub(1)?)?;
        (t < fixed(p.end)).then_some(p.code)
    }
}

impl AudioEngine {
    /// Sample the committed logical frontier. Use the checkpoint for the estimated
    /// audible instant when audio has been prepared in advance.
    pub fn face(&self, subject: Subject) -> Option<Face<'_>> {
        self.active.iter().rev().find_map(|live| {
            let p = live.playing.as_ref()?;
            let speech = live.job.speech;
            let who = match (speech, live.job.source) {
                (Some(s), _) => s.speaker,
                (None, Source::Follow(f)) if p.clip.lips().is_some() => Speaker::Unit(f.subject),
                _ => return None,
            };
            if who != Speaker::Unit(subject)
                || p.fading.is_some()
                || p.start.gain.peak() == 0
                || self
                    .catalog
                    .routing()
                    .gain_millionths(self.mix, p.start.group)
                    == 0
            {
                return None;
            }
            let cursor = p.cursor_at(self.now, speed(self.clock, live.job.request.at));
            if cursor.frame() >= p.clip.frames() {
                return None;
            }
            let micros = cursor.micros(p.start.rate);
            let expression = speech.and_then(|s| {
                self.dialogue.books[s.book.index()]
                    .line(s)
                    .expression
                    .as_ref()
            });
            Some(Face {
                voice: live.id,
                clip: p.start.clip,
                cursor,
                micros,
                lips: p.clip.lips(),
                expression,
                scene_micros: micros.saturating_add(
                    live.job.scene_offset.saturating_mul(UNIT as u64) / u64::from(SAMPLE_RATE),
                ),
            })
        })
    }

    /// Whether a line of this speaker is sounding or about to.
    pub fn speaking(&self, speaker: Speaker) -> bool {
        let jobs = self.active.iter().map(|live| &live.job);
        jobs.chain(self.pending.iter().map(|p| &p.job))
            .any(|job| job.speech.is_some_and(|s| s.speaker == speaker))
    }

    pub fn register_book(&mut self, book: Arc<Book>) -> Result<BookId, Error> {
        if self.dialogue.books.len() >= 512 {
            return Err(Error::WorkLimit);
        }
        let id = BookId(self.dialogue.books.len() as u32);
        self.dialogue.books.push(book);
        Ok(id)
    }

    /// The integrator supplies fresh disclosed facts and the permitted target for a
    /// subsequent query. Never resolve an unknown target from a cached earlier view.
    pub fn drain_replies(&mut self) -> impl Iterator<Item = Reply> + '_ {
        self.dialogue.replies.drain(..)
    }

    pub fn respond(&mut self, request: Request, query: Query<'_>) -> Result<Option<Choice>, Error> {
        self.respond_ranked(request, query, 0)
    }

    /// Priority comes from the disclosed line request. Equal priorities keep
    /// their original order. Authored interrupts outrank ordinary requests.
    pub fn respond_ranked(
        &mut self,
        request: Request,
        query: Query<'_>,
        priority: u8,
    ) -> Result<Option<Choice>, Error> {
        let Some(source) = self.authorize(request)? else {
            return Ok(None);
        };
        if let (Speaker::Unit(who), Source::Follow(follow)) = (query.speaker, source)
            && who != follow.subject
        {
            return Ok(None);
        }
        if let Speaker::Unit(speaker) = query.speaker {
            if matches!(source,Source::Follow(f) if self.view.emitters.get(&f).is_some_and(|emitter|emitter.fogged))
            {
                return Ok(None);
            }
            let owner_only = [
                "TLK_DOTA_MOVE",
                "TLK_DOTA_ATTACK",
                "TLK_DOTA_CAST_ORDER",
                "TLK_DOTA_COOLDOWN",
                "TLK_DOTA_NO_MANA",
                "TLK_DOTA_PURCHASE",
            ]
            .iter()
            .any(|concept| query.concept.eq_ignore_ascii_case(concept));
            if owner_only
                && (!matches!(request.audience, crate::Audience::Player(_))
                    || !self
                        .view
                        .emitters
                        .iter()
                        .any(|(f, actor)| f.subject == speaker && actor.local && !actor.fogged))
            {
                return Ok(None);
            }
        }
        if query.muted
            || !query.speaker.permitted(&self.view)
            || self.cancelled.contains(&request.key)
        {
            return Ok(None);
        }
        if query.concept.len() > 256
            || query.facts.len() > 256
            || query
                .facts
                .iter()
                .any(|(k, v)| k.len() > 256 || v.len() > 1024)
        {
            return Err(Error::WorkLimit);
        }
        let policy = Policy::lookup(query.concept);
        self.expire()?;
        let force = policy.interrupt || query.interrupt;
        let priority = if force { u8::MAX } else { priority };
        let same = |job: &Job| job.speech.is_some_and(|s| s.speaker == query.speaker);
        let highest = self
            .active
            .iter()
            .map(|v| &v.job)
            .chain(self.pending.iter().map(|p| &p.job))
            .filter(|j| same(j))
            .filter_map(|j| j.speech.map(|s| s.priority))
            .max();
        let interrupt = force || highest.is_some_and(|higher| priority > higher);
        let restart = |job: &Job| {
            policy.restart
                && job
                    .concept
                    .as_ref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(query.concept))
        };
        if !interrupt
            && (self.active.iter().any(|v| same(&v.job))
                || self
                    .pending
                    .iter()
                    .any(|p| same(&p.job) && !restart(&p.job)))
        {
            return Ok(None);
        }
        let book = self
            .dialogue
            .books
            .get(query.book.index())
            .cloned()
            .ok_or(Error::UnknownAsset)?;
        let speaker = (query.book, query.speaker);
        if !self.remembers(speaker) {
            return Ok(None);
        }
        let default_history = History::default();
        let history = self
            .dialogue
            .speakers
            .get(&speaker)
            .unwrap_or(&default_history);
        let concept = policy.shared.unwrap_or(query.concept).to_ascii_lowercase();
        if (!policy.exempt && !interrupt && history.mute.is_some_and(|t| self.future(t)))
            || history
                .concepts
                .get(&concept)
                .is_some_and(|t| self.future(*t))
        {
            return Ok(None);
        }
        let Some(mut choice) = self.choose(request.key, query, &book, history)? else {
            return Ok(None);
        };
        choice.speech.priority = priority;
        let line = book.line(choice.speech);
        choice.delay = policy.delay.saturating_add(line.delay);
        if self.pending.len() + line.sounds.len() > MAX_PENDING {
            return Err(Error::PendingFull);
        }
        let mut jobs = Vec::new();
        for (index, (name, offset)) in line.sounds.iter().enumerate() {
            let event = self.catalog.event(name).ok_or(Error::UnknownAsset)?;
            let mut request = request;
            request.at = request.at.offset(choice.delay.saturating_add(*offset));
            jobs.push(Job {
                request,
                due: None,
                group: Arc::default(),
                source,
                event,
                path: index as u64,
                cycle: 0,
                parent: None,
                depth: 0,
                args: Fields::new(),
                speech: Some(choice.speech),
                concept: Some(query.concept.into()),
                scene_offset: *offset,
                independent: true,
                lasting: false,
            });
        }
        self.pending
            .retain(|p| !same(&p.job) || (!interrupt && !restart(&p.job)));
        // Only pending work can be replaced here. An active line stays audible
        // until its successor has media and has passed admission.
        for job in jobs {
            self.enqueue(job)?;
        }
        Ok(Some(choice))
    }

    /// Whether there is room for the history of this speaker. A long match shows more bodies than
    /// that, since every image of a hero is one, so those that are free to speak again are
    /// forgotten once it is full.
    pub(super) fn remembers(&mut self, speaker: (BookId, Speaker)) -> bool {
        let speakers = &self.dialogue.speakers;
        if speakers.len() < MAX_SPEAKERS || speakers.contains_key(&speaker) {
            return true;
        }
        // No pause has passed since the last look at the same sample.
        if self.dialogue.swept.replace(self.now) == Some(self.now) {
            return false;
        }
        let mut speakers = std::mem::take(&mut self.dialogue.speakers);
        speakers.retain(|_, history| history.matters(|at| self.future(at)));
        self.dialogue.speakers = speakers;
        self.dialogue.speakers.len() < MAX_SPEAKERS
    }

    fn future(&self, at: Time) -> bool {
        match at {
            Time::Game(t) => t > self.clock.game_at(self.now),
            Time::Ui(t) => t > self.now,
        }
    }

    fn choose(
        &self,
        key: Key,
        query: Query<'_>,
        book: &Book,
        history: &History,
    ) -> Result<Option<Choice>, Error> {
        let draw = |purpose| self.seed.draw(key, u64::from(query.book.0), purpose);
        let random = (select(draw(1), 100) + 1).to_string();
        let mut best = i64::MIN;
        let mut candidates = Vec::new();
        let available = |rule: RuleId, index: usize| {
            let line = &book.rules[rule.index()].lines[index];
            (!line.sounds.is_empty() || line.reference.is_some())
                && (!line.once || !history.once.contains(&(rule, index as u16)))
        };
        for (n, group) in book.rules.iter().enumerate() {
            let rule = RuleId(n as u32);
            if history.cooldown.get(&rule).is_some_and(|t| self.future(*t)) {
                continue;
            }
            let Some(score) = book.score(group, query, &random) else {
                continue;
            };
            if score < best || !(0..group.lines.len()).any(|i| available(rule, i)) {
                continue;
            }
            if score > best {
                candidates.clear();
                best = score;
            }
            candidates.push(rule);
        }
        if candidates.is_empty() {
            return Ok(None);
        }
        let mut rule = candidates[select(draw(2), candidates.len() as u64) as usize];
        for depth in 0..8 {
            if history.cooldown.get(&rule).is_some_and(|t| self.future(*t)) {
                return Ok(None);
            }
            let lines = &book.rules[rule.index()].lines;
            let choices: Vec<_> = (0..lines.len()).filter(|&n| available(rule, n)).collect();
            let draw = draw(3 + depth);
            let Some(&index) = choices.get(select(draw, choices.len() as u64) as usize) else {
                return Ok(None);
            };
            if let Some(reference) = &lines[index].reference {
                rule = *book.refs.get(reference).ok_or(Error::UnknownAsset)?;
                continue;
            }
            let speech = Speech {
                speaker: query.speaker,
                book: query.book,
                rule,
                response: index as u16,
                priority: 0,
            };
            return Ok(Some(Choice {
                speech,
                score: best,
                candidates: choices.len(),
                draw,
                delay: 0,
            }));
        }
        Err(Error::WorkLimit)
    }

    pub(super) fn begin_line(&mut self, job: &Job) {
        let Some(s) = job.speech else {
            return;
        };
        let line = self.dialogue.books[s.book.index()].line(s);
        if line.once {
            self.dialogue
                .speakers
                .entry((s.book, s.speaker))
                .or_default()
                .once
                .insert((s.rule, s.response));
        }
    }

    pub(super) fn finish_line(&mut self, job: &Job) -> Result<(), Error> {
        let Some(s) = job.speech else {
            return Ok(());
        };
        if self.active.iter().any(|v| v.job.speech == Some(s))
            || self.pending.iter().any(|p| p.job.speech == Some(s))
        {
            return Ok(());
        }
        let concept = job.concept.as_deref().unwrap_or_default();
        let policy = Policy::lookup(concept);
        let line = self.dialogue.books[s.book.index()].line(s);
        let elapsed = frames(self.elapsed(job.request.at));
        let tail = line
            .scene_duration
            .saturating_sub(elapsed.saturating_add(job.scene_offset));
        let end = self.logical(job.request.at).offset(tail);
        let history = self
            .dialogue
            .speakers
            .entry((s.book, s.speaker))
            .or_default();
        // The speech mute interval of the stock client following actual line completion.
        let mute = end.offset(u64::from(SAMPLE_RATE));
        history.mute = Some(mute);
        if line.cooldown > 0 {
            history.cooldown.insert(s.rule, mute.offset(line.cooldown));
        }
        // The announcer tells all its news under one concept. A pause one line asks for, noted for
        // its rule above, holds back no other news.
        let shared = s.speaker != Speaker::Announcer;
        if shared && (policy.cooldown > 0 || line.cooldown > 0) {
            let cooldown = if line.cooldown > 0 {
                line.cooldown
            } else {
                policy.cooldown
            };
            history.concepts.insert(
                policy.shared.unwrap_or(concept).to_ascii_lowercase(),
                mute.offset(cooldown),
            );
        }
        if let Some(f) = &line.followup {
            if self.dialogue.replies.len() >= 128 {
                return Err(Error::WorkLimit);
            }
            self.dialogue.replies.push(Reply {
                at: end.offset(f.delay),
                from: s,
                target: f.target.clone(),
                concept: f.concept.clone(),
                contexts: f.contexts.clone(),
            });
        }
        Ok(())
    }
}
