//! Decode on an asset worker. Voices retain immutable metadata and either PCM or a stream handle.
use crate::AudioError;
use heatel::{
    Budget,
    sound::{Lipsync, Sound, SoundFormat},
};
use std::{ops::Range, sync::Arc};

pub(crate) const MAX_PCM_BYTES: usize = 96 << 20;
pub(crate) const MAX_ENCODED_BYTES: usize = 16 << 20;

#[derive(Clone, Debug)]
pub struct Clip {
    data: Arc<[f32]>,
    frames: u32,
    rate: u32,
    channels: u16,
    looping: Option<Range<u32>>,
    peak: u32,
    lips: Option<Arc<Lipsync>>,
}

impl Clip {
    pub fn pcm(rate: u32, channels: u16, data: Vec<f32>) -> Result<Self, &'static str> {
        check_format(rate, channels)?;
        if data.is_empty() || !data.len().is_multiple_of(usize::from(channels)) {
            return Err("incomplete PCM frame");
        }
        if data.len() > MAX_PCM_BYTES / size_of::<f32>() {
            return Err("decoded clip too large");
        }
        let mut peak = 0_f32;
        for &sample in &data {
            if !sample.is_finite() {
                return Err("non-finite PCM");
            }
            peak = peak.max(sample.abs());
        }
        Ok(Self {
            frames: (data.len() / usize::from(channels)) as u32,
            data: data.into(),
            rate,
            channels,
            looping: None,
            peak: (peak * 1_000_000.).round() as u32,
            lips: None,
        })
    }

    /// Decode either a cooked `GD2AUD\0\x01` QOA container or an original compiled VSND,
    /// honoring the source format, loop bounds, and lipsync metadata.
    pub fn decode(bytes: &[u8]) -> Result<Self, AudioError> {
        if bytes.len() > MAX_ENCODED_BYTES {
            return Err(AudioError::LimitExceeded("encoded clip too large"));
        }
        if crate::qoa::is_cooked_audio(bytes) {
            return crate::qoa::decode_cooked(bytes);
        }
        let mut budget = Budget::new(64 << 20);
        let sound =
            Sound::parse(bytes, &mut budget).map_err(|e| AudioError::Resource(e.to_string()))?;
        let data = match sound.format() {
            SoundFormat::Wav => {
                wav(&sound.file(), sound.bits_per_sample()).map_err(AudioError::InvalidFormat)?
            }
            SoundFormat::Mp3 => mp3(&sound.file(), sound.channels(), sound.sample_rate())
                .map_err(AudioError::InvalidFormat)?,
            other => return Err(no_samples(other)),
        };
        Self::pcm(sound.sample_rate(), sound.channels(), data)
            .map_err(AudioError::InvalidFormat)?
            .metadata(bytes, &sound, &mut budget)
    }
    /// A clip whose samples stay compressed. It may be as loud as any.
    pub(crate) fn streaming(rate: u32, channels: u16, frames: u32) -> Self {
        Self {
            data: Arc::default(),
            frames,
            rate,
            channels,
            looping: None,
            peak: 1_000_000,
            lips: None,
        }
    }
    pub(crate) fn metadata(
        self,
        bytes: &[u8],
        sound: &Sound<'_>,
        budget: &mut Budget,
    ) -> Result<Self, AudioError> {
        let mut clip = self.looped(sound)?;
        let lips =
            Lipsync::parse(bytes, budget).map_err(|e| AudioError::Resource(e.to_string()))?;
        if !lips.is_empty() {
            clip.lips = Some(Arc::new(lips));
        }
        Ok(clip)
    }
    /// The same clip with the loop that its resource names, if there is one.
    pub(crate) fn looped(self, sound: &Sound<'_>) -> Result<Self, AudioError> {
        let Some(start) = sound.loop_start() else {
            return Ok(self);
        };
        let end = match sound.loop_end() {
            Some(end) => end
                .checked_add(1)
                .ok_or(AudioError::InvalidFormat("loop end overflow"))?,
            None => self.frames(),
        };
        self.with_loop(start..end)
            .map_err(AudioError::InvalidFormat)
    }
    /// All ranges are in source frames and exclude their end.
    pub fn with_loop(mut self, range: Range<u32>) -> Result<Self, &'static str> {
        if range.start >= range.end || range.end > self.frames() {
            return Err("invalid loop bounds");
        }
        self.looping = Some(range);
        Ok(self)
    }
    pub(crate) fn with_lips(mut self, lips: Arc<Lipsync>) -> Self {
        self.lips = Some(lips);
        self
    }
    pub fn loop_range(&self) -> Option<Range<u32>> {
        self.looping.clone()
    }
    pub fn frames(&self) -> u32 {
        self.frames
    }
    pub fn rate(&self) -> u32 {
        self.rate
    }
    pub fn channels(&self) -> u16 {
        self.channels
    }
    pub fn peak_millionths(&self) -> u32 {
        self.peak
    }
    pub fn streamed(&self) -> bool {
        self.data.is_empty()
    }
    /// Empty for a stream, whose resident pages belong to its Media.
    pub fn samples(&self) -> &[f32] {
        &self.data
    }
    pub fn lips(&self) -> Option<&Lipsync> {
        self.lips.as_deref()
    }
}

/// Whether samples of this kind can be mixed.
pub(crate) fn check_format(rate: u32, channels: u16) -> Result<(), &'static str> {
    if !(1..=384_000).contains(&rate) || !matches!(channels, 1 | 2) {
        return Err("unsupported PCM format");
    }
    Ok(())
}

/// Why a resource of this format has no samples to play.
pub(crate) fn no_samples(format: SoundFormat) -> AudioError {
    AudioError::UnsupportedFormat(match format {
        SoundFormat::Container => "VSND contains a graph program",
        _ => "unsupported VSND encoding",
    })
}

fn mp3(file: &[u8], channels: u16, rate: u32) -> Result<Vec<f32>, &'static str> {
    let mut reader = nanomp3::SliceReader::<f32>::new(file);
    let mut data = Vec::new();
    let mut scratch = [0.; 4096];
    loop {
        let n = reader
            .read(&mut scratch)
            .map_err(|_| "malformed MP3 stream")?;
        if n == 0 {
            break;
        }
        if data.len() + n > MAX_PCM_BYTES / size_of::<f32>() {
            return Err("decoded clip too large");
        }
        data.extend_from_slice(&scratch[..n]);
    }
    if rate != reader.sample_rate() || reader.channels().map(|c| c as u16) != Some(channels) {
        return Err("MP3 format differs from VSND");
    }
    Ok(data)
}

// The RIFF header is rebuilt by heatel, with optional loop metadata before the PCM.
pub(crate) fn wav_pcm16(file: &[u8], bits: u16) -> Result<Vec<i16>, &'static str> {
    let mut chunks = file.get(12..).ok_or("short WAVE header")?;
    for _ in 0..64 {
        let Some((header, tail)) = chunks.split_first_chunk::<8>() else {
            break;
        };
        let size = u32::from_le_bytes(header[4..].try_into().expect("four bytes")) as usize;
        let bytes = tail.get(..size).ok_or("invalid WAVE chunk size")?;
        if &header[..4] == b"data" {
            return match bits {
                8 => Ok(bytes.iter().map(|&b| (i16::from(b) - 128) << 8).collect()),
                16 if size.is_multiple_of(2) => Ok(bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| i16::from_le_bytes(b))
                    .collect()),
                _ => Err("unsupported PCM sample width"),
            };
        }
        chunks = tail.get(size + size % 2..).ok_or("short WAVE padding")?;
    }
    Err("missing WAVE data")
}

fn wav(file: &[u8], bits: u16) -> Result<Vec<f32>, &'static str> {
    Ok(wav_pcm16(file, bits)?
        .into_iter()
        .map(|s| f32::from(s) / 32768.)
        .collect())
}

/// Immutable clip registrations. The host supplies a budget for resident PCM,
/// evicts unpinned entries and records the sample when each decode becomes ready.
#[derive(Debug)]
pub struct Media {
    pub(crate) clips: std::collections::BTreeMap<crate::ClipId, Arc<Clip>>,
    pub(crate) streams: std::collections::BTreeMap<crate::ClipId, crate::stream::Stream>,
    pub(crate) encoded_limit: usize,
    pub(crate) encoded: usize,
    pub(crate) limit: usize,
    pub(crate) used: usize,
    /// Bytes of samples that were ever unpacked here.
    pub(crate) unpacked: u64,
}
impl Media {
    pub fn new(limit_bytes: usize) -> Self {
        Self::with_budgets(limit_bytes, 0)
    }
    pub fn with_budgets(limit_bytes: usize, encoded_limit: usize) -> Self {
        Self {
            clips: Default::default(),
            streams: Default::default(),
            encoded: 0,
            encoded_limit,
            limit: limit_bytes,
            used: 0,
            unpacked: 0,
        }
    }
    pub fn pcm_bytes(&self) -> usize {
        self.used
    }
    pub fn limit_bytes(&self) -> usize {
        self.limit
    }
    pub fn available_bytes(&self) -> usize {
        self.limit.saturating_sub(self.used)
    }
    pub fn get(&self, id: crate::ClipId) -> Option<&Arc<Clip>> {
        self.clips.get(&id)
    }
    /// The numbers of all clips at hand.
    pub fn clips(&self) -> impl Iterator<Item = crate::ClipId> {
        self.clips.keys().copied()
    }
    pub fn insert(&mut self, id: crate::ClipId, clip: Clip) -> Result<(), &'static str> {
        if clip.streamed() {
            return Err("register streaming clips with Media::stream");
        }
        let bytes = size_of_val(clip.samples());
        if self.clips.contains_key(&id) {
            return Err("duplicate clip registration");
        }
        if bytes > self.limit - self.used {
            return Err("resident PCM budget exhausted");
        }
        self.clips.insert(id, Arc::new(clip));
        self.used += bytes;
        Ok(())
    }
    pub fn evict(&mut self, id: crate::ClipId) -> bool {
        if self
            .clips
            .get(&id)
            .is_none_or(|clip| Arc::strong_count(clip) > 1)
        {
            return false;
        }
        if let Some(clip) = self.clips.remove(&id) {
            self.release(id, &clip);
        }
        true
    }

    /// Drop every clip from this number on, for the numbers are about to mean other clips. Whoever
    /// still plays one keeps it to the end.
    pub fn truncate(&mut self, clips: usize) {
        for (id, clip) in self.clips.split_off(&crate::ClipId(clips as u32)) {
            self.release(id, &clip);
        }
    }

    fn release(&mut self, id: crate::ClipId, clip: &Clip) {
        if let Some(stream) = self.streams.remove(&id) {
            self.encoded -= stream.encoded;
            self.used -= stream.pcm_bytes();
        }
        self.used -= size_of_val(clip.samples());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClipId;

    #[test]
    fn clips_from_a_number_on_give_their_room_back_even_while_one_of_them_plays() {
        let clip = |level| Clip::pcm(48_000, 1, vec![level; 1000]).unwrap();
        let mut media = Media::new(16_000);
        for number in 0..4 {
            media.insert(ClipId(number), clip(0.1)).unwrap();
        }
        let playing = media.get(ClipId(2)).unwrap().clone();
        // One that plays is never evicted for want of room.
        assert!(!media.evict(ClipId(2)));
        media.truncate(2);
        let held = [0, 1, 2, 3].map(|number| media.get(ClipId(number)).is_some());
        assert_eq!(held, [true, true, false, false]);
        assert_eq!(media.pcm_bytes(), 8000);
        media.insert(ClipId(2), clip(0.9)).unwrap();
        assert_eq!(media.get(ClipId(2)).unwrap().samples()[0], 0.9);
        assert_eq!(playing.samples()[0], 0.1);
    }
}
