//! The producer owns the production mixer and its source data. Exactly one
//! output reads a bounded ring. No game state, decode or locks on the callback.
//!
//! The front of the ring is final. What follows is a forecast: what plays if the next frame comes
//! late. A cue has to wait only for the final part, and a stall may last as long as the whole.
use crate::{AudioGains, Command, Media, Mixer, PullError, SAMPLE_RATE, Sample};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
};

#[cfg(test)]
mod tests;

const BLOCK: usize = 512;
/// Over how many frames sound fades where a forecast ends, comes back after silence, and turns from
/// a forecast the device has begun to play into what came instead.
const FADE: u32 = 240;

struct Ring {
    data: Box<[AtomicU64]>,
    written: AtomicU64,
    played: AtomicU64,
    /// Whether the end of the ring is a forecast.
    soft: AtomicBool,
    starved: AtomicU64,
    hardware: AtomicU64,
    active: AtomicBool,
    failed: AtomicBool,
    underruns: AtomicU64,
}
impl Ring {
    fn read(&self, i: u64) -> [f32; 2] {
        let both = self.data[(i % self.data.len() as u64) as usize].load(Relaxed);
        [
            f32::from_bits(both as u32),
            f32::from_bits((both >> 32) as u32),
        ]
    }
    fn write(&self, at: u64, block: &[[f32; 2]]) {
        if block.is_empty() {
            return;
        }
        for (index, [left, right]) in block.iter().enumerate() {
            let bits = u64::from(left.to_bits()) | (u64::from(right.to_bits()) << 32);
            self.data[((at + index as u64) % self.data.len() as u64) as usize].store(bits, Relaxed);
        }
        self.written.fetch_max(at + block.len() as u64, Release);
    }
}

/// How loud a frame is that many frames from where a fade begins or ends.
fn fade(frames: u64) -> f32 {
    frames.min(u64::from(FADE)) as f32 / FADE as f32
}

/// An output that cannot read the ring. It keeps the sound it is given, and plays it by a clock of
/// its own.
pub trait Outlet {
    /// How many frames it has played by now. Nothing once it is closed. This has to go on while a
    /// frame is at work, or a new sound starts late by as long as that takes.
    fn played(&mut self) -> Option<u64>;
    /// Play these stereo frames from its frame `at` on, in place of all it was given before.
    fn play(&mut self, at: u64, stereo: &[f32]);
}

/// A client may move between threads, except on the web, where a page has but one.
#[cfg(not(target_arch = "wasm32"))]
type AnyOutlet = dyn Outlet + Send;
#[cfg(target_arch = "wasm32")]
type AnyOutlet = dyn Outlet;

/// Reads the ring for an outlet.
struct Line {
    outlet: Box<AnyOutlet>,
    reader: DeviceReader,
    stereo: Box<[f32]>,
}

/// Device observations are diagnostics. They never select a sound or variant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceMetrics {
    pub generation: u64,
    pub written: Sample,
    pub played: Sample,
    /// Final frames that are yet to be played.
    pub queued: u64,
    /// Frames until the device runs dry if nothing else comes.
    pub ahead: u64,
    pub skipped: u64,
    pub hardware_frames: u64,
    pub starved: u64,
    pub failed: bool,
    pub underruns: u64,
    pub active: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Produced {
    pub consumed: usize,
    pub frames: usize,
}
pub struct DeviceSupervisor {
    mixer: Mixer,
    /// The mixer as it goes on alone past the final part, at the end of what the ring holds.
    forecast: Option<Mixer>,
    capacity: usize,
    generation: u64,
    skipped: u64,
    anchor_ring: u64,
    anchor_sample: u64,
    ring_head: u64,
    /// Where sound last turned from a forecast the device had begun to play.
    turn: Range<u64>,
    output: Option<Arc<Ring>>,
    line: Option<Line>,
    scratch: Box<[[f32; 2]]>,
    /// What was mixed and is not on the ring yet, for behind it a device would be back in a forecast
    /// that did not come true.
    fresh: Vec<[f32; 2]>,
    /// Runs while a block is being mixed, as the callback of a device may.
    #[cfg(test)]
    interrupt: Option<Box<dyn FnMut()>>,
}

impl DeviceSupervisor {
    /// Capacity is in 48 kHz stereo frames, independent of the negotiated device.
    pub fn new(mixer: Mixer, capacity: usize) -> Result<Self, &'static str> {
        if !(128..=16384).contains(&capacity) {
            return Err("output capacity must be 128..=16384 stereo frames");
        }
        let anchor_sample = mixer.next_sample().0;
        Ok(Self {
            mixer,
            forecast: None,
            capacity,
            generation: 0,
            skipped: 0,
            anchor_ring: 0,
            anchor_sample,
            ring_head: 0,
            turn: 0..0,
            output: None,
            line: None,
            scratch: vec![[0.; 2]; BLOCK].into_boxed_slice(),
            fresh: Vec::with_capacity(capacity),
            #[cfg(test)]
            interrupt: None,
        })
    }
    pub fn mixer(&self) -> &Mixer {
        &self.mixer
    }
    pub fn set_gains(&mut self, gains: AudioGains) {
        if self.mixer.gains() != gains.clamped() {
            self.mixer.set_gains(gains);
            self.forecast = None;
        }
    }
    #[must_use]
    pub fn gains(&self) -> AudioGains {
        self.mixer.gains()
    }
    /// A fresh output generation invalidates the previous callback even if
    /// the audio service invokes it again during teardown.
    pub fn attach(&mut self, rate: u32, channels: u16) -> Result<DeviceReader, &'static str> {
        if !(8000..=384000).contains(&rate) || !(1..=32).contains(&channels) {
            return Err("unsupported output rate or channel count");
        }
        let generation = self
            .generation
            .checked_add(1)
            .ok_or("output generation exhausted")?;
        self.detach();
        self.generation = generation;
        let ring = Arc::new(Ring {
            data: (0..self.capacity).map(|_| AtomicU64::new(0)).collect(),
            written: AtomicU64::new(0),
            played: AtomicU64::new(0),
            soft: AtomicBool::new(false),
            starved: AtomicU64::new(0),
            hardware: AtomicU64::new(0),
            active: AtomicBool::new(true),
            failed: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
        });
        self.output = Some(ring.clone());
        self.forecast = None;
        self.fresh.clear();
        self.anchor_ring = 0;
        self.anchor_sample = self.mixer.next_sample().0;
        self.ring_head = 0;
        self.turn = 0..0;
        self.skipped = 0;
        Ok(DeviceReader {
            ring,
            generation,
            rate,
            channels: usize::from(channels),
            cursor: 0,
            phase: 0,
            risen: 0,
        })
    }
    /// The outlet runs at the rate of the mixer. It is given sound with every forecast.
    pub fn attach_outlet(&mut self, outlet: Box<AnyOutlet>) -> Result<(), &'static str> {
        let reader = self.attach(SAMPLE_RATE, 2)?;
        self.line = Some(Line {
            outlet,
            reader,
            stereo: vec![0.; self.capacity * 2].into_boxed_slice(),
        });
        Ok(())
    }
    pub fn detach(&mut self) {
        self.line = None;
        if let Some(output) = self.output.take() {
            output.active.store(false, Release);
        }
    }
    /// Ask an outlet how far it is. A device that reads the ring has left that there.
    pub fn listen(&mut self) {
        let Some(line) = &mut self.line else {
            return;
        };
        match line.outlet.played() {
            Some(frames) => line.reader.reach(frames),
            None => self.detach(),
        }
    }
    /// Seek, perspective switch, focus recovery or an output gap. Swaps the
    /// mixer checkpoint at the desired audible cut. The device stays attached, and
    /// goes on with the new mixer from the frame it has reached, or once a forecast has faded out.
    pub fn reanchor(&mut self, mixer: Mixer) {
        self.mixer = mixer;
        self.fresh.clear();
        self.forecast = None;
        self.skipped = 0;
        self.anchor_sample = self.mixer.next_sample().0;
        let output = self.output.as_ref().filter(|r| r.active.load(Acquire));
        let start = output.map_or(0, |ring| {
            let played = ring.played.load(Acquire);
            let fading = u64::from(ring.soft.load(Relaxed)) * u64::from(FADE);
            let end = ring.written.load(Relaxed).min(played + fading).max(played);
            for at in played..end {
                let left = (end - at) as f32 / (end - played) as f32;
                ring.write(at, &[ring.read(at).map(|v| v * left)]);
            }
            ring.written.store(end, Release);
            end
        });
        self.anchor_ring = start;
        self.ring_head = start;
        self.turn = 0..0;
    }

    /// Prepare source pages on the dedicated producer before mixing one block.
    pub fn produce_streaming(
        &mut self,
        media: &mut Media,
        commands: &[Command],
        until: Sample,
    ) -> Result<Produced, PullError> {
        let passed = self.pass(media, commands, until)?;
        let commands = &commands[passed.consumed..];
        let frames = self.available(until);
        media
            .prepare(&self.mixer, commands, frames)
            .map_err(PullError::Stream)?;
        self.render(media, commands, frames, passed, until)
    }

    /// Fill the rest of the ring with what plays if no command comes in time. The blocks produced
    /// next replace it, so a device gets this far only when they are late. One that has run dry
    /// waits for the next block, which knows where to go on.
    pub fn forecast(&mut self, media: &mut Media) -> Result<(), PullError> {
        self.listen();
        self.publish();
        let Some(ring) = self.output.as_ref().filter(|r| r.active.load(Acquire)) else {
            return Ok(());
        };
        let played = ring.played.load(Acquire);
        if played > ring.written.load(Relaxed) {
            return Ok(());
        }
        let base = self.mixer.next_sample().0;
        let going = self.forecast.take();
        let mut mixer = going
            .filter(|mixer| mixer.next_sample().0 >= base)
            .unwrap_or_else(|| self.mixer.clone());
        let end = played.saturating_add(self.capacity as u64);
        ring.soft.store(true, Release);
        loop {
            let at = self.ring_head + (mixer.next_sample().0 - base);
            let frames = end.saturating_sub(at).min(BLOCK as u64) as usize;
            if frames == 0 {
                break;
            }
            let block = &mut self.scratch[..frames];
            media
                .prepare(&mixer, &[], frames)
                .map_err(PullError::Stream)?;
            mixer.pull(media, &[], block)?;
            ring.write(at, block);
        }
        self.forecast = Some(mixer);
        if let Some(line) = &mut self.line {
            let frames = line.reader.copy(&mut line.stereo);
            let stereo = &line.stereo[..frames * 2];
            line.outlet.play(line.reader.cursor, stereo);
        }
        Ok(())
    }

    fn available(&self, until: Sample) -> usize {
        let at = self.mixer.next_sample();
        let wanted = until.0.saturating_sub(at.0);
        let available = self
            .output
            .as_ref()
            .filter(|r| r.active.load(Acquire))
            .map_or(wanted, |r| {
                let ring_space = r
                    .played
                    .load(Acquire)
                    .saturating_add(self.capacity as u64)
                    .saturating_sub(self.ring_head);
                wanted.min(ring_space)
            });
        available.min(BLOCK as u64) as usize
    }
    /// Render at most one block, and never beyond the engine's committed horizon.
    /// Drain the returned command prefix even when output is suspended. If the device got
    /// further, mix up to it without putting stale frames on the ring.
    pub fn produce(
        &mut self,
        media: &Media,
        commands: &[Command],
        until: Sample,
    ) -> Result<Produced, PullError> {
        let passed = self.pass(media, commands, until)?;
        let commands = &commands[passed.consumed..];
        self.render(media, commands, self.available(until), passed, until)
    }

    /// Once the ring has run dry, nobody hears what was missed. However long that is, move the
    /// voices past it in one step.
    fn pass(
        &mut self,
        media: &Media,
        commands: &[Command],
        until: Sample,
    ) -> Result<Produced, PullError> {
        let output = self.output.as_ref().filter(|r| r.active.load(Acquire));
        let missed = output.map_or(0, |ring| {
            let played = ring.played.load(Acquire);
            let dry = played > ring.written.load(Relaxed);
            u64::from(dry) * played.saturating_sub(self.ring_head)
        });
        let wanted = until.0.saturating_sub(self.mixer.next_sample().0);
        let frames = missed.min(wanted);
        if frames == 0 {
            return Ok(Produced::default());
        }
        self.publish();
        let consumed = self.mixer.pass(media, commands, frames)?;
        self.forecast = None;
        self.ring_head = self.ring_head.saturating_add(frames);
        self.skipped = self.skipped.saturating_add(frames);
        let frames = frames as usize;
        Ok(Produced { consumed, frames })
    }

    fn render(
        &mut self,
        media: &Media,
        commands: &[Command],
        frames: usize,
        passed: Produced,
        until: Sample,
    ) -> Result<Produced, PullError> {
        if frames == 0 {
            return Ok(passed);
        }
        let consumed = self
            .mixer
            .pull(media, commands, &mut self.scratch[..frames])?;
        #[cfg(test)]
        if let Some(interrupt) = &mut self.interrupt {
            interrupt();
        }
        if consumed > 0 {
            self.forecast = None;
        }
        self.fresh.extend_from_slice(&self.scratch[..frames]);
        self.ring_head = self.ring_head.saturating_add(frames as u64);
        let output = self.output.as_ref();
        let stale = output.is_some_and(|ring| ring.written.load(Relaxed) > self.ring_head);
        let full = self.fresh.len() + BLOCK > self.capacity;
        if !stale || full || self.available(until) == 0 {
            self.publish();
        }
        Ok(Produced {
            consumed: passed.consumed + consumed,
            frames: passed.frames + frames,
        })
    }

    /// Put what was mixed on the ring. The device went on meanwhile, so where it is counts only now.
    fn publish(&mut self) {
        let frames = self.fresh.len();
        let ring_at = self.ring_head - frames as u64;
        let output = self.output.as_ref().filter(|r| r.active.load(Acquire));
        let skipped = output.map_or(frames, |ring| {
            let played = ring.played.load(Acquire);
            played.saturating_sub(ring_at).min(frames as u64) as usize
        });
        if let Some(ring) = output {
            let at = ring_at + skipped as u64;
            let block = &mut self.fresh[skipped..];
            if skipped > 0 && ring.soft.load(Relaxed) {
                // Not beyond the forecast. Close to its end the device plays it faintly.
                self.turn = at..ring.written.load(Relaxed).min(at + u64::from(FADE));
            }
            let Range { start, end } = self.turn;
            for (at, sample) in (at..end).zip(block.iter_mut()) {
                let old = ring.read(at);
                let new = (at - start) as f32 / (end - start) as f32;
                *sample = [0, 1].map(|side| old[side] + (sample[side] - old[side]) * new);
            }
            ring.write(at, block);
        }
        self.skipped = self.skipped.saturating_add(skipped as u64);
        self.fresh.clear();
    }
    pub fn metrics(&self) -> DeviceMetrics {
        let written = self.mixer.next_sample();
        let mut result = DeviceMetrics {
            generation: self.generation,
            skipped: self.skipped,
            written,
            played: written,
            ..Default::default()
        };
        if let Some(ring) = &self.output {
            let ring_played = ring.played.load(Acquire);
            let played = self
                .anchor_sample
                .saturating_add(ring_played.saturating_sub(self.anchor_ring));
            result.played = Sample(played);
            result.queued = written.0.saturating_sub(played);
            result.ahead = ring.written.load(Relaxed).saturating_sub(ring_played);
            result.starved = ring.starved.load(Relaxed);
            result.hardware_frames = ring.hardware.load(Relaxed);
            result.underruns = ring.underruns.load(Relaxed);
            result.failed = ring.failed.load(Acquire);
            result.active = ring.active.load(Acquire);
        }
        result
    }
}
impl Drop for DeviceSupervisor {
    fn drop(&mut self) {
        self.detach();
    }
}

pub struct DeviceReader {
    ring: Arc<Ring>,
    generation: u64,
    rate: u32,
    channels: usize,
    cursor: u64,
    phase: u32,
    /// How far sound has faded in, in frames. It falls again where the ring is about to end.
    risen: u32,
}
pub enum OutputFault {
    Underrun,
    Disconnected,
}

impl DeviceReader {
    /// The platform error callback is separate from the PCM reader. Neither
    /// can touch a later generation attached to the same supervisor.
    pub fn reporter(&self) -> impl Fn(OutputFault) + Send + 'static {
        let ring = Arc::clone(&self.ring);
        move |fault| match fault {
            OutputFault::Underrun => {
                ring.underruns.fetch_add(1, Relaxed);
            }
            OutputFault::Disconnected => {
                ring.failed.store(true, Release);
                ring.active.store(false, Release);
            }
        }
    }
    pub fn close(&self) {
        self.ring.active.store(false, Release);
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn revoked(&self) -> bool {
        !self.ring.active.load(Acquire)
    }
    pub fn failed(&self) {
        self.ring.failed.store(true, Release);
        self.ring.active.store(false, Release);
    }
    pub fn fill(&mut self, interleaved: &mut [f32]) {
        self.convert(interleaved, |v| v);
    }
    pub fn convert<T: Copy>(&mut self, output: &mut [T], convert: impl Fn(f32) -> T) {
        if self.revoked() || !output.len().is_multiple_of(self.channels) {
            output.fill(convert(0.));
            return;
        }
        let end = self.ring.written.load(Acquire);
        let soft = self.ring.soft.load(Acquire);
        let mut missed = 0;
        for frame in output.chunks_exact_mut(self.channels) {
            let [left, right] = if self.cursor >= end || self.phase != 0 && self.cursor + 1 >= end {
                missed += 1;
                self.risen = 0;
                [0.; 2]
            } else {
                let a = self.ring.read(self.cursor);
                let sample = if self.phase == 0 {
                    a
                } else {
                    let b = self.ring.read(self.cursor + 1);
                    let t = self.phase as f32 / self.rate as f32;
                    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
                };
                let left = (end - self.cursor).min(u64::from(FADE)) as u32;
                self.risen = (self.risen + 1).min(left);
                if soft && self.risen < FADE {
                    sample.map(|v| v * fade(self.risen.into()))
                } else {
                    sample
                }
            };
            if self.channels == 1 {
                frame[0] = convert((left + right) * 0.5);
            } else {
                frame[0] = convert(left);
                frame[1] = convert(right);
                frame[2..].fill(convert(0.));
            }
            self.phase += SAMPLE_RATE;
            self.cursor = self
                .cursor
                .saturating_add(u64::from(self.phase / self.rate));
            self.phase %= self.rate;
        }
        if self.revoked() {
            output.fill(convert(0.));
            return;
        }
        self.ring.played.store(self.cursor, Release);
        self.ring
            .hardware
            .fetch_add((output.len() / self.channels) as u64, Relaxed);
        self.ring.starved.fetch_add(missed, Relaxed);
    }
}
impl DeviceReader {
    /// All in all, `frames` of the ring have been played by now.
    fn reach(&mut self, frames: u64) {
        let written = self.ring.written.load(Acquire);
        let dry = frames.saturating_sub(self.cursor.max(written));
        self.ring.starved.fetch_add(dry, Relaxed);
        self.ring
            .hardware
            .fetch_add(frames.saturating_sub(self.cursor), Relaxed);
        self.cursor = self.cursor.max(frames);
        self.ring.played.store(self.cursor, Release);
    }

    /// Copy the stereo frames from there to the end of the ring. Returns how many they are.
    fn copy(&self, interleaved: &mut [f32]) -> usize {
        if self.revoked() {
            return 0;
        }
        let end = self.ring.written.load(Acquire);
        let soft = self.ring.soft.load(Acquire);
        let frames = interleaved.as_chunks_mut::<2>().0.iter_mut();
        let mut copied = 0;
        for (at, frame) in (self.cursor..end).zip(frames) {
            *frame = self.ring.read(at);
            if soft && end - at < u64::from(FADE) {
                *frame = frame.map(|v| v * fade(end - at));
            }
            copied += 1;
        }
        copied
    }
}
impl Drop for DeviceReader {
    fn drop(&mut self) {
        self.ring.active.store(false, Release);
    }
}
