//! The producer owns the production mixer and its source data. Exactly one
//! output reads a bounded ring. No game state, decode or locks on the callback.
use crate::{AudioGains, Command, Media, Mixer, PullError, SAMPLE_RATE, Sample};
use std::sync::{
    Arc,
    atomic::{
        AtomicBool, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

#[cfg(test)]
mod tests;

const BLOCK: usize = 512;

struct Ring {
    data: Box<[AtomicU64]>,
    written: AtomicU64,
    played: AtomicU64,
    floor: AtomicU64,
    anchor: AtomicU64,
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
        self.written.store(at + block.len() as u64, Release);
    }
}

/// Device observations are diagnostics. They never select a sound or variant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceMetrics {
    pub generation: u64,
    pub written: Sample,
    pub played: Sample,
    pub queued: u64,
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
    capacity: usize,
    generation: u64,
    skipped: u64,
    anchor_ring: u64,
    anchor_sample: u64,
    ring_head: u64,
    output: Option<Arc<Ring>>,
    scratch: Box<[[f32; 2]]>,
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
            capacity,
            generation: 0,
            skipped: 0,
            anchor_ring: 0,
            anchor_sample,
            ring_head: 0,
            output: None,
            scratch: vec![[0.; 2]; BLOCK].into_boxed_slice(),
        })
    }
    pub fn mixer(&self) -> &Mixer {
        &self.mixer
    }
    pub fn set_gains(&mut self, gains: AudioGains) {
        self.mixer.set_gains(gains);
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
            floor: AtomicU64::new(0),
            anchor: AtomicU64::new(0),
            starved: AtomicU64::new(0),
            hardware: AtomicU64::new(0),
            active: AtomicBool::new(true),
            failed: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
        });
        self.output = Some(ring.clone());
        self.anchor_ring = 0;
        self.anchor_sample = self.mixer.next_sample().0;
        self.ring_head = 0;
        self.skipped = 0;
        Ok(DeviceReader {
            ring,
            generation,
            rate,
            channels: usize::from(channels),
            cursor: 0,
            phase: 0,
            anchor: 0,
        })
    }
    pub fn detach(&mut self) {
        if let Some(output) = self.output.take() {
            output.active.store(false, Release);
        }
    }
    /// Seek, perspective switch, focus recovery or an output gap. Swaps the
    /// mixer checkpoint at the desired audible cut and re-bases the existing
    /// ring's cursors in place without detaching the active audio device.
    pub fn reanchor(&mut self, mixer: Mixer) {
        self.mixer = mixer;
        self.skipped = 0;
        self.anchor_sample = self.mixer.next_sample().0;
        if let Some(ring) = self.output.as_ref().filter(|r| r.active.load(Acquire)) {
            let cur_written = ring.written.load(Relaxed);
            let cur_played = ring.played.load(Acquire);
            let new_base = cur_written.max(cur_played);
            self.anchor_ring = new_base;
            self.ring_head = new_base;
            ring.floor.store(new_base, Release);
            ring.anchor.fetch_add(1, Release);
        } else {
            self.anchor_ring = 0;
            self.ring_head = 0;
        }
    }

    /// Prepare source pages on the dedicated producer before mixing one block.
    pub fn produce_streaming(
        &mut self,
        media: &mut Media,
        commands: &[Command],
        until: Sample,
    ) -> Result<Produced, PullError> {
        let frames = self.available(until);
        if frames == 0 {
            return Ok(Produced::default());
        }
        media
            .prepare(&self.mixer, commands, frames)
            .map_err(PullError::Stream)?;
        self.render(media, commands, frames)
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
    /// Drain the returned command prefix even when output is suspended. If the
    /// device ran dry, mix through the gap without putting stale frames on the ring.
    pub fn produce(
        &mut self,
        media: &Media,
        commands: &[Command],
        until: Sample,
    ) -> Result<Produced, PullError> {
        self.render(media, commands, self.available(until))
    }
    fn render(
        &mut self,
        media: &Media,
        commands: &[Command],
        frames: usize,
    ) -> Result<Produced, PullError> {
        let output = self.output.as_ref().filter(|r| r.active.load(Acquire));
        let read = output.map(|r| r.played.load(Acquire));
        if frames == 0 {
            return Ok(Produced::default());
        }
        let consumed = self
            .mixer
            .pull(media, commands, &mut self.scratch[..frames])?;
        let ring_at = self.ring_head;
        let skipped = read.map_or(frames, |n| {
            n.saturating_sub(ring_at).min(frames as u64) as usize
        });
        if let Some(ring) = output {
            ring.write(ring_at + skipped as u64, &self.scratch[skipped..frames]);
        }
        self.ring_head = ring_at.saturating_add(frames as u64);
        self.skipped = self.skipped.saturating_add(skipped as u64);
        Ok(Produced { consumed, frames })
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
    anchor: u64,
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
        let anchor = self.ring.anchor.load(Acquire);
        if anchor != self.anchor {
            let floor = self.ring.floor.load(Acquire);
            self.anchor = anchor;
            self.cursor = self.cursor.max(floor);
            self.phase = 0;
        }
        let mut missed = 0;
        for frame in output.chunks_exact_mut(self.channels) {
            let [left, right] = if self.cursor >= end || self.phase != 0 && self.cursor + 1 >= end {
                missed += 1;
                [0.; 2]
            } else {
                let a = self.ring.read(self.cursor);
                if self.phase == 0 {
                    a
                } else {
                    let b = self.ring.read(self.cursor + 1);
                    let t = self.phase as f32 / self.rate as f32;
                    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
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
impl Drop for DeviceReader {
    fn drop(&mut self) {
        self.ring.active.store(false, Release);
    }
}
