use super::{AudioGains, Buses, GROUPS, GroupId as MixGroupId, Lanes, Levels, Routing};
use crate::{
    Action, Clip, Command, Cursor, Epoch, Gain, GroupId, MAX_VOICES, Media, MixId, Rate, Sample,
    Start, Time, VoiceId, time::UNIT,
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PullError {
    WrongEpoch,
    LateOrUnordered,
    MissingClip,
    Stream(&'static str),
    InvalidStart,
    VoiceLimit,
    InvalidMix,
    ClockOverflow,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Meters {
    pub peak: [f32; 32],
    pub clipped: [u64; 32],
    pub output_clipped: u64,
    pub stream_starved: u64,
}

/// A checkpoint includes the cursor, summation order, layer envelopes and VMIX state.
#[derive(Clone)]
pub struct Mixer {
    epoch: Epoch,
    next: Sample,
    last_sequence: Option<u64>,
    rate: Rate,
    mix: MixId,
    levels: Levels,
    routing: Arc<Routing>,
    active: Vec<Voice>,
    meters: Meters,
    gains: AudioGains,
}

impl Mixer {
    pub fn new(routing: Arc<Routing>, epoch: Epoch, next: Sample) -> Self {
        Self {
            epoch,
            next,
            last_sequence: None,
            rate: Rate::NORMAL,
            mix: MixId::default(),
            levels: Levels::new(&routing),
            routing,
            active: Vec::with_capacity(MAX_VOICES),
            meters: Meters::default(),
            gains: AudioGains::UNITY,
        }
    }
    pub fn set_gains(&mut self, gains: AudioGains) {
        self.gains = gains.clamped();
    }
    #[must_use]
    pub fn gains(&self) -> AudioGains {
        self.gains
    }
    pub fn next_sample(&self) -> Sample {
        self.next
    }
    pub fn active(&self) -> impl Iterator<Item = (VoiceId, Cursor)> + '_ {
        self.active.iter().map(|v| (v.start.id, v.cursor))
    }
    pub fn bus_gain(&self, id: GroupId) -> f32 {
        self.levels.gain[id.0 as usize]
    }
    pub(crate) fn playheads(&self) -> impl Iterator<Item = (Start, Cursor, bool)> + '_ {
        self.active.iter().map(|v| (v.start, v.cursor, v.game))
    }
    pub(crate) fn rate(&self) -> Rate {
        self.rate
    }
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }
    pub fn meters(&self) -> &Meters {
        &self.meters
    }

    /// Pull [next, next + output.len()). Consume exactly the returned command prefix.
    /// The host discards queued PCM and installs a fresh mixer on epoch change.
    /// On a broken stream the entire pull is silent. Restore a paired checkpoint
    /// or install a new epoch before supplying another batch.
    pub fn pull(
        &mut self,
        media: &Media,
        commands: &[Command],
        output: &mut [[f32; 2]],
    ) -> Result<usize, PullError> {
        let result = self.try_pull(media, commands, output);
        if result.is_err() {
            output.fill([0.; 2]);
            self.active.clear();
            self.levels.reset();
        }
        result
    }
    fn try_pull(
        &mut self,
        media: &Media,
        commands: &[Command],
        output: &mut [[f32; 2]],
    ) -> Result<usize, PullError> {
        self.walk(media, commands, output.len() as u64, |mixer, from, to| {
            mixer.render(media, &mut output[from as usize..to as usize]);
        })
    }

    /// Move on by `frames` that nobody hears. Consume exactly the returned command prefix.
    pub(crate) fn pass(
        &mut self,
        media: &Media,
        commands: &[Command],
        frames: u64,
    ) -> Result<usize, PullError> {
        let passed = self.walk(media, commands, frames, |mixer, from, to| {
            let speed = mixer.rate;
            mixer
                .active
                .retain_mut(|voice| voice.pass(to - from, speed));
        });
        if passed.is_err() {
            self.active.clear();
            self.levels.reset();
        }
        passed
    }

    /// Apply the commands of the next `frames`, each once the frames before it are played.
    fn walk(
        &mut self,
        media: &Media,
        commands: &[Command],
        frames: u64,
        mut play: impl FnMut(&mut Self, u64, u64),
    ) -> Result<usize, PullError> {
        let start = self.next.0;
        let end = start.checked_add(frames).ok_or(PullError::ClockOverflow)?;
        let mut count = 0;
        for cmd in commands {
            if cmd.header.epoch != self.epoch {
                return Err(PullError::WrongEpoch);
            }
            let at = cmd.header.at.0;
            if at >= end {
                break;
            }
            if at < self.next.0
                || self
                    .last_sequence
                    .is_some_and(|prior| cmd.header.sequence <= prior)
            {
                return Err(PullError::LateOrUnordered);
            }
            play(self, self.next.0 - start, at - start);
            self.next = Sample(at);
            self.apply(media, cmd)?;
            self.last_sequence = Some(cmd.header.sequence);
            count += 1;
        }
        play(self, self.next.0 - start, frames);
        self.next = Sample(end);
        Ok(count)
    }

    fn apply(&mut self, media: &Media, command: &Command) -> Result<(), PullError> {
        match command.action {
            Action::Start(start) => {
                let clip = media.get(start.clip).ok_or(PullError::MissingClip)?;
                if self.active.len() >= MAX_VOICES {
                    return Err(PullError::VoiceLimit);
                }
                if start.rate != clip.rate()
                    || start.cursor.frame() >= clip.frames()
                    || start.group.0 as usize >= self.routing.group_count()
                    || start.looping.is_some_and(|[a, b]| {
                        a >= b || b > clip.frames() || start.cursor.frame() >= b
                    })
                    || self.active.iter().any(|v| v.start.id == start.id)
                    || start.pitch == Rate::PAUSED
                {
                    return Err(PullError::InvalidStart);
                }
                let game = matches!(command.header.logical, Time::Game(_));
                let speed = if game { self.rate } else { Rate::NORMAL };
                let gain = if start.fade_in == 0 {
                    start.gain
                } else {
                    start.onset
                };
                self.active.push(Voice {
                    start,
                    clip: Arc::clone(clip),
                    game,
                    cursor: start.cursor,
                    step: start.step(speed),
                    from: gain,
                    to: start.gain,
                    ramp: u64::from(start.fade_in) * UNIT as u64,
                    elapsed: 0,
                    stopping: false,
                });
            }
            Action::Stop { id, fade, .. } => {
                if fade == 0 {
                    self.active.retain(|v| v.start.id != id);
                } else if let Some(v) = self.active.iter_mut().find(|v| v.start.id == id) {
                    v.ramp_to(Gain::SILENT, fade);
                    v.stopping = true;
                }
            }
            Action::Change { id, gain, ramp } => {
                if let Some(v) = self
                    .active
                    .iter_mut()
                    .find(|v| v.start.id == id && !v.stopping)
                {
                    v.ramp_to(gain, ramp);
                }
            }
            Action::Control { .. } => (), // All audible changes have been lowered to voice commands.
            Action::Rate(rate) => {
                self.rate = rate;
                for v in &mut self.active {
                    if v.game {
                        v.step = v.start.step(rate);
                    }
                }
            }
            Action::Mix(mix) => {
                if mix.0 as usize >= self.routing.mix_count() {
                    return Err(PullError::InvalidMix);
                }
                self.mix = mix;
            }
            Action::Reset(_) => {
                self.active.clear();
                self.levels.reset();
                self.mix = MixId::default();
                self.rate = Rate::NORMAL;
            }
        }
        Ok(())
    }

    fn render(&mut self, media: &Media, output: &mut [[f32; 2]]) {
        let groups = self.routing.group_count();
        let scale: [f64; GROUPS] = std::array::from_fn(|i| {
            if i >= groups {
                return 1.;
            }
            let category = self.routing.bus_category(MixGroupId(i as u8));
            self.gains.category_scale(category)
        });
        let master = self.gains.master_scale();
        let mut lanes = [Lane::SILENT; GROUPS];
        for span in output.chunks_mut(SPAN) {
            let mut sounding = Lanes::default();
            for voice in &self.active {
                let group = usize::from(voice.start.group.0);
                if sounding.add(group) {
                    lanes[group] = Lane::SILENT;
                }
            }
            let mut buses: Buses = [[0.; 2]; GROUPS];
            let mut activity = [0.; GROUPS];
            // Retain preserves insertion order, including when a voice ends mid-block.
            let (speed, missed) = (self.rate, &mut self.meters.stream_starved);
            self.active.retain_mut(|voice| {
                let lane = &mut lanes[usize::from(voice.start.group.0)];
                voice.mix(lane, span.len(), speed, media, missed)
            });
            for (n, pair) in span.iter_mut().enumerate() {
                for i in sounding.iter() {
                    buses[i] = lanes[i].bus[n].map(|sample| sample * scale[i]);
                    activity[i] = lanes[i].activity[n];
                }
                let mixed =
                    self.levels
                        .output(&self.routing, self.mix, sounding, &activity, &mut buses);
                let result = mixed.map(|sample| sample * master);
                for i in sounding.iter() {
                    let [l, r] = buses[i];
                    let peak = l.abs().max(r.abs()) as f32;
                    self.meters.peak[i] = self.meters.peak[i].max(peak);
                    self.meters.clipped[i] += u64::from(peak > 1.);
                }
                self.meters.output_clipped += u64::from(result[0].abs().max(result[1].abs()) > 1.);
                *pair = result.map(|x| x.clamp(-1., 1.) as f32);
            }
        }
    }
}

/// Frames that voices are mixed for at once.
const SPAN: usize = 64;

/// What the voices of one group sound like together over a span, and how much they trigger.
#[derive(Clone, Copy)]
struct Lane {
    bus: [[f64; 2]; SPAN],
    activity: [f32; SPAN],
}
impl Lane {
    const SILENT: Self = Self {
        bus: [[0.; 2]; SPAN],
        activity: [0.; SPAN],
    };
}

#[derive(Clone)]
struct Voice {
    start: Start,
    clip: Arc<Clip>,
    game: bool,
    cursor: Cursor,
    step: u128,
    from: Gain,
    to: Gain,
    ramp: u64,
    elapsed: u64,
    stopping: bool,
}
impl Voice {
    fn gain(&self) -> Gain {
        if self.elapsed >= self.ramp {
            return self.to;
        }
        let lerp = |a: i64, b: i64| {
            a + ((i128::from(b - a) * i128::from(self.elapsed)) / i128::from(self.ramp)) as i64
        };
        Gain {
            stereo: std::array::from_fn(|i| {
                lerp(self.from.stereo[i].into(), self.to.stereo[i].into()) as i32
            }),
            trigger: lerp(self.from.trigger.into(), self.to.trigger.into()) as u32,
        }
    }
    fn ramp_to(&mut self, gain: Gain, ramp: u32) {
        self.from = self.gain();
        self.to = gain;
        self.ramp = u64::from(ramp) * UNIT as u64;
        self.elapsed = 0;
    }
    /// Leave the next `frames` out. Whether the voice goes on after them.
    fn pass(&mut self, frames: u64, speed: Rate) -> bool {
        if self.step == 0 && !self.stopping {
            return true;
        }
        let delta = self.pace(speed);
        self.elapsed = self.elapsed.saturating_add(delta.saturating_mul(frames));
        self.cursor = self.start.advance(self.cursor, self.step, frames);
        !(self.stopping && self.elapsed >= self.ramp) && self.cursor.frame() < self.clip.frames()
    }

    /// How far a ramp gets in one frame.
    fn pace(&self, speed: Rate) -> u64 {
        if self.game && !self.stopping {
            u64::from(speed.0)
        } else {
            UNIT as u64
        }
    }

    /// Add the next `frames` to a lane. Whether the voice goes on after them.
    fn mix(
        &mut self,
        lane: &mut Lane,
        frames: usize,
        speed: Rate,
        media: &Media,
        missed: &mut u64,
    ) -> bool {
        if self.step == 0 {
            if self.stopping {
                let passed = frames as u64 * UNIT as u64;
                self.elapsed = self.elapsed.saturating_add(passed);
            }
            return !self.stopping || self.elapsed < self.ramp;
        }
        let clip = Arc::clone(&self.clip);
        if !clip.streamed() {
            let (samples, channels) = (clip.samples(), usize::from(clip.channels()));
            return self.play(lane, frames, speed, missed, |at| {
                let i = at as usize * channels;
                Some([samples[i], samples[i + channels - 1]])
            });
        }
        let stream = media.streams.get(&self.start.clip);
        self.play(lane, frames, speed, missed, |at| stream?.frame(at))
    }

    fn play(
        &mut self,
        lane: &mut Lane,
        frames: usize,
        speed: Rate,
        missed: &mut u64,
        sample: impl Fn(u32) -> Option<[f32; 2]>,
    ) -> bool {
        let delta = self.pace(speed);
        let (length, audible) = (self.clip.frames(), self.clip.peak_millionths() != 0);
        let mut level = Level::of(self.gain());
        let mut playhead = Playhead::new(self.cursor, self.step, self.start.looping);
        let mut goes_on = true;
        let outputs = lane.bus.iter_mut().zip(&mut lane.activity);
        for (bus, activity) in outputs.take(frames) {
            let frame = playhead.frame;
            let next = match self.start.looping {
                Some([first, end]) if frame + 1 >= end => first,
                _ => (frame + 1).min(length - 1),
            };
            if let (Some(a), Some(b)) = (sample(frame), sample(next)) {
                let t = playhead.phase as f64 / Cursor::DENOMINATOR as f64;
                for (channel, dst) in bus.iter_mut().enumerate() {
                    let (x, y) = (f64::from(a[channel]), f64::from(b[channel]));
                    *dst += (x + (y - x) * t) * level.stereo[channel];
                }
                if level.sounds && audible {
                    *activity += level.trigger;
                }
            } else {
                *missed = missed.saturating_add(1);
            }
            let ramping = self.elapsed < self.ramp;
            self.elapsed = self.elapsed.saturating_add(delta);
            if ramping {
                level = Level::of(self.gain());
            }
            playhead.advance();
            if self.stopping && self.elapsed >= self.ramp || playhead.frame >= length {
                goes_on = false;
                break;
            }
        }
        self.cursor = playhead.cursor();
        goes_on
    }
}

/// A gain as the factors samples are multiplied by.
struct Level {
    stereo: [f64; 2],
    trigger: f32,
    sounds: bool,
}
impl Level {
    fn of(gain: Gain) -> Self {
        Self {
            stereo: gain.stereo.map(|side| f64::from(side) / UNIT as f64),
            trigger: gain.trigger as f32 / UNIT as f32,
            sounds: gain.peak() != 0,
        }
    }
}

/// A cursor taken apart, so that a frame costs additions and not a wide division.
struct Playhead {
    frame: u32,
    phase: u64,
    step: (u32, u64),
    looping: Option<[u32; 2]>,
}
impl Playhead {
    fn new(cursor: Cursor, step: u128, looping: Option<[u32; 2]>) -> Self {
        let step = Cursor(step);
        Self {
            frame: cursor.frame(),
            phase: cursor.fraction(),
            step: (step.frame(), step.fraction()),
            looping,
        }
    }
    fn advance(&mut self) {
        self.phase += self.step.1;
        let carry = self.phase >= Cursor::DENOMINATOR;
        if carry {
            self.phase -= Cursor::DENOMINATOR;
        }
        let whole = self.step.0.saturating_add(u32::from(carry));
        self.frame = self.frame.saturating_add(whole);
        if let Some([first, end]) = self.looping
            && self.frame >= end
        {
            self.frame = first + (self.frame - first) % (end - first);
        }
    }
    fn cursor(&self) -> Cursor {
        Cursor(Cursor::at(self.frame).0 + u128::from(self.phase))
    }
}
