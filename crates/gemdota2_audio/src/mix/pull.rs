use super::{AudioGains, Buses, GroupId as MixGroupId, Levels, Routing};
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
        let end = self
            .next
            .0
            .checked_add(output.len() as u64)
            .ok_or(PullError::ClockOverflow)?;
        let mut offset = 0;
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
            let until = offset + (at - self.next.0) as usize;
            self.render(media, &mut output[offset..until]);
            self.next = Sample(at);
            offset = until;
            self.apply(media, cmd)?;
            self.last_sequence = Some(cmd.header.sequence);
            count += 1;
        }
        self.render(media, &mut output[offset..]);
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
        for pair in output {
            let mut buses: Buses = [[0.; 2]; 32];
            let mut activity = [0.; 32];
            // Retain preserves insertion order, including when a voice ends mid-block.
            self.active.retain_mut(|voice| {
                voice.mix(
                    &mut buses,
                    &mut activity,
                    self.rate,
                    media,
                    &mut self.meters.stream_starved,
                )
            });
            for (i, bus) in buses
                .iter_mut()
                .take(self.routing.group_count())
                .enumerate()
            {
                let scale = self
                    .gains
                    .category_scale(self.routing.bus_category(MixGroupId(i as u8)));
                bus[0] *= scale;
                bus[1] *= scale;
            }
            let raw_result = self
                .levels
                .output(&self.routing, self.mix, &activity, &mut buses);
            let master = self.gains.master_scale();
            let result = [raw_result[0] * master, raw_result[1] * master];
            for (i, [l, r]) in buses.iter().take(self.routing.group_count()).enumerate() {
                let peak = l.abs().max(r.abs()) as f32;
                self.meters.peak[i] = self.meters.peak[i].max(peak);
                self.meters.clipped[i] += u64::from(peak > 1.);
            }
            self.meters.output_clipped += u64::from(result[0].abs().max(result[1].abs()) > 1.);
            *pair = result.map(|x| x.clamp(-1., 1.) as f32);
        }
    }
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
    fn mix(
        &mut self,
        buses: &mut Buses,
        activity: &mut [f32; 32],
        speed: Rate,
        media: &Media,
        missed: &mut u64,
    ) -> bool {
        if self.step == 0 {
            if !self.stopping {
                return true;
            }
            self.elapsed = self.elapsed.saturating_add(UNIT as u64);
            return self.elapsed < self.ramp;
        }
        let index = self.start.group.0 as usize;
        let gain = self.gain();
        let channels = usize::from(self.clip.channels());
        let frame = self.cursor.frame();
        let next = match self.start.looping {
            Some([first, end]) if frame + 1 >= end => first,
            _ => (frame + 1).min(self.clip.frames() - 1),
        };
        let t = self.cursor.fraction() as f64 / Cursor::DENOMINATOR as f64;
        let sample = |at: u32| -> Option<[f32; 2]> {
            if self.clip.streamed() {
                return media.streams.get(&self.start.clip)?.frame(at);
            }
            let i = at as usize * channels;
            Some([
                self.clip.samples()[i],
                self.clip.samples()[i + channels - 1],
            ])
        };
        if let (Some(a), Some(b)) = (sample(frame), sample(next)) {
            for (channel, dst) in buses[index].iter_mut().enumerate() {
                let (x, y) = (f64::from(a[channel]), f64::from(b[channel]));
                *dst += (x + (y - x) * t) * (f64::from(gain.stereo[channel]) / UNIT as f64);
            }
            if gain.peak() != 0 && self.clip.peak_millionths() != 0 {
                activity[index] += gain.trigger as f32 / UNIT as f32;
            }
        } else {
            *missed = missed.saturating_add(1);
        }
        let delta = if self.game && !self.stopping {
            u64::from(speed.0)
        } else {
            UNIT as u64
        };
        self.elapsed = self.elapsed.saturating_add(delta);
        self.cursor = self.start.advance(self.cursor, self.step, 1);
        !(self.stopping && self.elapsed >= self.ramp) && self.cursor.frame() < self.clip.frames()
    }
}
