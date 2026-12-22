//! What a capture sounds like while its timeline plays up to the frame: every stock sound that
//! starts, and a hash of the samples a device plays meanwhile. Native and Web must agree on both.
use crate::{PresentError, Presenter};
use gemdota2_audio::{DeviceReader, SAMPLE_RATE};
use gemdota2_engine::api::Instant;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundSnapshot {
    /// The output sample and the stock event of every sound, in the order they started.
    pub started: Vec<(u64, String)>,
    pub frames: u64,
    /// The loudest sample, in millionths of full scale.
    pub peak_millionths: u32,
    /// Nothing for a capture that never plays.
    pub pcm_blake3: String,
}

/// A device that plays exactly as long as each step of the timeline lasts.
pub(super) struct Ear {
    device: DeviceReader,
    block: Vec<f32>,
    hasher: blake3::Hasher,
    peak: f32,
    sound: SoundSnapshot,
}

impl Ear {
    pub fn attach(presenter: &mut Presenter) -> Result<Self, PresentError> {
        let device = presenter
            .supervisor_mut()
            .attach(SAMPLE_RATE, 2)
            .map_err(|e| PresentError::Capture(format!("attach capture device: {e}")))?;
        presenter.client_mut().take_sounded();
        Ok(Self {
            device,
            block: Vec::new(),
            hasher: blake3::Hasher::new(),
            peak: 0.,
            sound: SoundSnapshot::default(),
        })
    }

    /// Step the timeline to `at`, which is `nanos` after the last step, and play that long.
    pub fn step(
        &mut self,
        presenter: &mut Presenter,
        at: Instant,
        nanos: u64,
    ) -> Result<(), PresentError> {
        presenter.step_headless(at)?;
        self.hear(presenter, nanos);
        Ok(())
    }

    /// Play for the `nanos` the timeline was just stepped by.
    pub fn hear(&mut self, presenter: &mut Presenter, nanos: u64) {
        let frames = nanos * u64::from(SAMPLE_RATE) / 1_000_000_000;
        self.block.resize(frames as usize * 2, 0.);
        self.device.fill(&mut self.block);
        let bytes: Vec<u8> = self.block.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.hasher.update(&bytes);
        self.peak = self
            .block
            .iter()
            .fold(self.peak, |peak, v| peak.max(v.abs()));
        self.sound.frames += frames;
        let sounded = presenter.client_mut().take_sounded();
        let started = sounded.into_iter().map(|sound| (sound.at.0, sound.event));
        self.sound.started.extend(started);
    }

    pub fn finish(self) -> SoundSnapshot {
        SoundSnapshot {
            peak_millionths: (self.peak * 1e6) as u32,
            pcm_blake3: self.hasher.finalize().to_hex().to_string(),
            ..self.sound
        }
    }
}
