//! Compressed backing and a bounded, tagged PCM window for long MP3 clips.
//! Only the producer touches decoders. The mixer sees already prepared samples.
use crate::{
    Action, Clip, ClipId, Command, Cursor as Phase, Media, Mixer, Rate, Sample, Start, Time,
};
use heatel::{
    Budget,
    sound::{Sound, SoundFormat},
};
use std::io::Cursor;
use std::sync::Arc;

const PAGE: u32 = 4096;
const PAGES: usize = 8;
const MAX_STREAMS: usize = 32;
/// A shorter MP3 decodes whole, within a few milliseconds.
const WHOLE_PCM_BYTES: u64 = 512 << 10;
pub(crate) struct Stream {
    input: nanomp3::Reader<Cursor<Vec<u8>>, f32>,
    pub(crate) encoded: usize,
    pub(crate) pcm: Box<[f32]>,
    tags: [Option<u32>; PAGES],
    protected: [bool; PAGES],
    channels: usize,
    frames: u32,
    next: u32,
    slot: usize,
}
impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stream")
            .field("encoded", &self.encoded)
            .field("frames", &self.frames)
            .field("pages", &self.tags)
            .finish_non_exhaustive()
    }
}
impl Stream {
    fn ensure(&mut self, frame: u32) -> Result<bool, &'static str> {
        let page = frame / PAGE;
        if frame >= self.frames {
            return Ok(false);
        }
        if let Some(i) = self.tags.iter().position(|t| *t == Some(page)) {
            self.protected[i] = true;
            return Ok(false);
        }
        let slot = (0..PAGES)
            .map(|n| (self.slot + n) % PAGES)
            .find(|&i| !self.protected[i])
            .ok_or("stream span exceeds page budget")?;
        let start = page * PAGE;
        let length = PAGE.min(self.frames - start);
        if self.next != start {
            self.input
                .seek(u64::from(start))
                .map_err(|_| "MP3 seek failed")?;
        }
        self.tags[slot] = None;
        let first = slot * PAGE as usize * self.channels;
        let buffer = &mut self.pcm[first..first + length as usize * self.channels];
        let mut n = 0;
        while n < buffer.len() {
            let len = self
                .input
                .read(&mut buffer[n..])
                .map_err(|_| "MP3 page decode failed")?;
            if len == 0 {
                return Err("truncated MP3 page");
            }
            n += len;
        }
        if buffer.iter().any(|v| !v.is_finite()) {
            return Err("non-finite stream sample");
        }
        self.next = start + length;
        self.tags[slot] = Some(page);
        self.slot = (slot + 1) % PAGES;
        self.protected[slot] = true;
        Ok(true)
    }
    pub(crate) fn frame(&self, frame: u32) -> Option<[f32; 2]> {
        let page = frame / PAGE;
        let index = self.tags.iter().position(|tag| *tag == Some(page))?;
        let i = (index * PAGE as usize + (frame % PAGE) as usize) * self.channels;
        Some([self.pcm[i], self.pcm[i + self.channels - 1]])
    }
    fn prepare(
        &mut self,
        start: Start,
        mut cursor: Phase,
        speed: Rate,
        frames: usize,
    ) -> Result<usize, &'static str> {
        let step = start.step(speed);
        let mut reads = 0;
        for _ in 0..frames {
            let frame = cursor.frame();
            if frame >= self.frames || step == 0 {
                break;
            }
            let next = match start.looping {
                Some([lo, hi]) if frame + 1 >= hi => lo,
                _ => (frame + 1).min(self.frames - 1),
            };
            reads += usize::from(self.ensure(frame)?);
            if next / PAGE != frame / PAGE {
                reads += usize::from(self.ensure(next)?);
            }
            if reads > PAGES {
                return Err("stream span exceeds page budget");
            }
            cursor = start.advance(cursor, step, 1);
        }
        Ok(reads)
    }
}

impl Media {
    /// 32 MiB media payload policy. The caller owns transport buffers and
    /// releases each source shard after the worker mounts it.
    pub fn mobile() -> Self {
        Self::with_budgets(16 << 20, 16 << 20)
    }
    pub fn encoded_bytes(&self) -> usize {
        self.encoded
    }
    /// Select bounded pages for long MP3s and preflight short PCM before decode.
    /// Invoked on the worker, independently of display and device callbacks.
    pub fn decode(&mut self, id: ClipId, bytes: &[u8]) -> Result<(), crate::AudioError> {
        use crate::AudioError;
        if bytes.len() > crate::clip::MAX_ENCODED_BYTES {
            return Err(AudioError::LimitExceeded("encoded clip too large"));
        }
        if crate::qoa::is_cooked_audio(bytes) {
            let bytes_needed = crate::qoa::header_pcm_bytes(bytes)?;
            if bytes_needed > (self.limit - self.used) as u64 {
                return Err(AudioError::BudgetExceeded("resident PCM budget exhausted"));
            }
            return self
                .insert(id, Clip::decode(bytes)?)
                .map_err(AudioError::InvalidFormat);
        }
        let sound = Sound::parse(bytes, &mut Budget::new(16 << 20))
            .map_err(|e| AudioError::Resource(e.to_string()))?;
        let bytes_needed = sound
            .samples()
            .saturating_mul(u64::from(sound.channels()))
            .saturating_mul(size_of::<f32>() as u64);
        if sound.format() == SoundFormat::Mp3
            && self.encoded_limit != 0
            && (bytes_needed > WHOLE_PCM_BYTES || bytes_needed == 0)
        {
            return self.stream(id, bytes);
        }
        if bytes_needed > (self.limit - self.used) as u64 {
            return Err(AudioError::BudgetExceeded("resident PCM budget exhausted"));
        }
        self.insert(id, Clip::decode(bytes)?)
            .map_err(AudioError::InvalidFormat)
    }
    /// Register one original VSND without materializing its full decoded body.
    pub fn stream(&mut self, id: ClipId, bytes: &[u8]) -> Result<(), crate::AudioError> {
        use crate::AudioError;
        if self.clips.contains_key(&id) {
            return Err(AudioError::DuplicateClip);
        }
        if self.streams.len() >= MAX_STREAMS {
            return Err(AudioError::LimitExceeded(
                "too many active streaming decoders",
            ));
        }
        if bytes.len() > self.encoded_limit - self.encoded
            || bytes.len() > crate::clip::MAX_ENCODED_BYTES
        {
            return Err(AudioError::BudgetExceeded("stream exceeds encoded budget"));
        }
        let mut budget = Budget::new(16 << 20);
        let sound =
            Sound::parse(bytes, &mut budget).map_err(|e| AudioError::Resource(e.to_string()))?;
        if sound.format() != SoundFormat::Mp3 {
            return Err(AudioError::UnsupportedFormat(
                "streaming requires an MP3 VSND",
            ));
        }
        let channels = usize::from(sound.channels());
        let samples = PAGE as usize * PAGES * channels;
        if samples * size_of::<f32>() > self.limit - self.used {
            return Err(AudioError::BudgetExceeded("stream exceeds PCM budget"));
        }
        let file = sound.file().into_owned();
        let encoded = file.len();
        let input = nanomp3::Reader::<_, f32>::new(Cursor::new(file))
            .map_err(|_| AudioError::InvalidFormat("invalid MP3 stream"))?;
        let frames = input
            .total_samples()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or(AudioError::InvalidFormat("invalid MP3 duration"))?;
        if !matches!(channels, 1 | 2)
            || input.channels().map(|v| v as usize) != Some(channels)
            || input.sample_rate() != sound.sample_rate()
        {
            return Err(AudioError::InvalidFormat("MP3 format differs from VSND"));
        }
        let clip = Clip::stream_header(bytes, &sound, frames, &mut budget)?;
        let mut stream = Stream {
            input,
            encoded,
            pcm: vec![0.; samples].into_boxed_slice(),
            tags: [None; PAGES],
            protected: [false; PAGES],
            channels,
            frames,
            next: 0,
            slot: 0,
        };
        stream.ensure(0).map_err(AudioError::InvalidFormat)?;
        self.clips.insert(id, Arc::new(clip));
        self.encoded += encoded;
        self.used += samples * size_of::<f32>();
        self.streams.insert(id, stream);
        Ok(())
    }

    /// Run on a producer or dedicated worker ahead of pull. At most 512
    /// output frames, including fractional interpolation and loop seams.
    pub fn prepare(
        &mut self,
        mixer: &Mixer,
        commands: &[Command],
        frames: usize,
    ) -> Result<usize, &'static str> {
        if frames > 512 {
            return Err("stream preparation exceeds output block");
        }
        if self.streams.is_empty() {
            return Ok(0);
        }
        for stream in self.streams.values_mut() {
            stream.protected.fill(false);
        }
        let now = mixer.next_sample();
        let end = Sample(
            now.0
                .checked_add(frames as u64)
                .ok_or("invalid stream deadline")?,
        );
        let mut reads = 0;
        let mut voice =
            |start: Start, mut cursor: Phase, game: bool, at: Sample| -> Result<(), &'static str> {
                let Some(stream) = self.streams.get_mut(&start.clip) else {
                    return Ok(());
                };
                let mut rate = if game { mixer.rate() } else { Rate::NORMAL };
                let mut pos = at;
                for cmd in commands.iter().take_while(|c| c.header.at < end) {
                    let time = cmd.header.at.max(at);
                    let stop = matches!(cmd.action,Action::Stop{id,fade:0,..} if id==start.id);
                    if !(stop || game && matches!(cmd.action, Action::Rate(_))) {
                        continue;
                    }
                    let count = time
                        .0
                        .checked_sub(pos.0)
                        .ok_or("unordered stream commands")?;
                    reads += stream.prepare(start, cursor, rate, count as usize)?;
                    if stop {
                        return Ok(());
                    }
                    cursor = start.advance(cursor, start.step(rate), count);
                    if let Action::Rate(r) = cmd.action {
                        rate = r;
                    }
                    pos = time;
                }
                reads += stream.prepare(start, cursor, rate, (end.0 - pos.0) as usize)?;
                Ok(())
            };
        for (start, cursor, game) in mixer.playheads() {
            voice(start, cursor, game, now)?;
        }
        for command in commands.iter().take_while(|c| c.header.at < end) {
            if command.header.epoch != mixer.epoch() || command.header.at < now {
                return Err("stale stream command");
            }
            if let Action::Start(start) = command.action {
                voice(
                    start,
                    start.cursor,
                    matches!(command.header.logical, Time::Game(_)),
                    command.header.at,
                )?;
            }
        }
        Ok(reads)
    }
}
