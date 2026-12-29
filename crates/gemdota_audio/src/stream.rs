//! Compressed backing and a bounded, tagged PCM window for long clips.
//! Only the producer touches decoders. The mixer sees already prepared samples.
use crate::{
    Action, AudioError, Clip, ClipId, Command, Cursor as Phase, Media, Mixer, Rate, Sample, Start,
    Time,
    qoa::{self, Frames},
};
use heatel::{
    Budget,
    sound::{Sound, SoundFormat},
};
use std::io::Cursor;
use std::sync::Arc;

/// Samples of each channel in one page of an MP3.
const MP3_PAGE: u32 = 4096;
const PAGES: usize = 8;
const MAX_STREAMS: usize = 32;
/// A shorter MP3 decodes whole, within a few milliseconds.
const WHOLE_MP3_BYTES: u64 = 512 << 10;
/// Cooked samples decode several times as fast. Only music is longer, and no track of it plays over
/// itself. An effect can, and then all of its voices have their samples at hand.
const WHOLE_COOKED_BYTES: u64 = 8 << 20;

/// The compressed samples of a clip.
enum Source {
    /// Decodes in order, so it knows which sample comes next.
    Mp3 {
        reader: Box<nanomp3::Reader<Cursor<Vec<u8>>, f32>>,
        next: u32,
    },
    Cooked(Frames),
}

impl Source {
    /// Samples of each channel in a page.
    fn page(&self) -> u32 {
        match self {
            Self::Mp3 { .. } => MP3_PAGE,
            Self::Cooked(_) => Frames::LEN,
        }
    }

    /// Fill `buffer` with the page of this number.
    fn read(&mut self, page: u32, buffer: &mut [f32], channels: usize) -> Result<(), &'static str> {
        let (reader, next) = match self {
            Self::Mp3 { reader, next } => (reader, next),
            Self::Cooked(frames) => {
                frames.read(page, buffer);
                return Ok(());
            }
        };
        let start = page * MP3_PAGE;
        // Nobody knows where a read that fails leaves the decoder.
        if std::mem::replace(next, u32::MAX) != start {
            reader
                .seek(u64::from(start))
                .map_err(|_| "MP3 seek failed")?;
        }
        let mut n = 0;
        while n < buffer.len() {
            let len = reader
                .read(&mut buffer[n..])
                .map_err(|_| "MP3 page decode failed")?;
            if len == 0 {
                return Err("truncated MP3 page");
            }
            n += len;
        }
        *next = start + (n / channels) as u32;
        Ok(())
    }
}

pub(crate) struct Stream {
    source: Source,
    pub(crate) encoded: usize,
    pub(crate) pcm: Box<[f32]>,
    tags: [Option<u32>; PAGES],
    protected: [bool; PAGES],
    channels: usize,
    frames: u32,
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
        let size = self.source.page();
        let page = frame / size;
        if frame >= self.frames {
            return Ok(false);
        }
        if let Some(i) = self.tags.iter().position(|t| *t == Some(page)) {
            self.protected[i] = true;
            return Ok(false);
        }
        let mut slots = (0..PAGES).map(|n| (self.slot + n) % PAGES);
        // More voices than pages. The mixer leaves this one silent until there is room for it.
        let Some(slot) = slots.find(|&i| !self.protected[i]) else {
            return Ok(false);
        };
        let length = size.min(self.frames - page * size);
        self.tags[slot] = None;
        let first = slot * size as usize * self.channels;
        let buffer = &mut self.pcm[first..first + length as usize * self.channels];
        self.source.read(page, buffer, self.channels)?;
        if buffer.iter().any(|v| !v.is_finite()) {
            return Err("non-finite stream sample");
        }
        self.tags[slot] = Some(page);
        self.slot = (slot + 1) % PAGES;
        self.protected[slot] = true;
        Ok(true)
    }
    pub(crate) fn frame(&self, frame: u32) -> Option<[f32; 2]> {
        let size = self.source.page();
        let page = frame / size;
        let index = self.tags.iter().position(|tag| *tag == Some(page))?;
        let i = (index * size as usize + (frame % size) as usize) * self.channels;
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
        let size = self.source.page();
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
            if next / size != frame / size {
                reads += usize::from(self.ensure(next)?);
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
    /// Select bounded pages for long clips and preflight short PCM before decode.
    /// Invoked on the worker, independently of display and device callbacks.
    pub fn decode(&mut self, id: ClipId, bytes: &[u8]) -> Result<(), AudioError> {
        if bytes.len() > crate::clip::MAX_ENCODED_BYTES {
            return Err(AudioError::LimitExceeded("encoded clip too large"));
        }
        let (needed, long) = if qoa::is_cooked_audio(bytes) {
            let needed = qoa::header_pcm_bytes(bytes)?;
            (needed, needed > WHOLE_COOKED_BYTES)
        } else {
            let sound = Sound::parse(bytes, &mut Budget::new(16 << 20))
                .map_err(|e| AudioError::Resource(e.to_string()))?;
            let needed = sound
                .samples()
                .saturating_mul(u64::from(sound.channels()))
                .saturating_mul(size_of::<f32>() as u64);
            let mp3 = sound.format() == SoundFormat::Mp3;
            (needed, mp3 && (needed > WHOLE_MP3_BYTES || needed == 0))
        };
        if long && self.encoded_limit != 0 {
            return self.stream(id, bytes);
        }
        if needed > (self.limit - self.used) as u64 {
            return Err(AudioError::BudgetExceeded("resident PCM budget exhausted"));
        }
        self.insert(id, Clip::decode(bytes)?)
            .map_err(AudioError::InvalidFormat)
    }
    /// Register one clip without materializing its full decoded body.
    pub fn stream(&mut self, id: ClipId, bytes: &[u8]) -> Result<(), AudioError> {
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
        let (clip, source, encoded) = if qoa::is_cooked_audio(bytes) {
            let (clip, frames) = qoa::stream_cooked(bytes)?;
            let encoded = frames.bytes();
            (clip, Source::Cooked(frames), encoded)
        } else {
            open_mp3(bytes)?
        };
        let channels = usize::from(clip.channels());
        let samples = source.page() as usize * PAGES * channels;
        if samples * size_of::<f32>() > self.limit - self.used {
            return Err(AudioError::BudgetExceeded("stream exceeds PCM budget"));
        }
        let mut stream = Stream {
            source,
            encoded,
            pcm: vec![0.; samples].into_boxed_slice(),
            tags: [None; PAGES],
            protected: [false; PAGES],
            channels,
            frames: clip.frames(),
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

/// An original MP3 VSND as a clip without samples, what decodes them, and the size of its file.
fn open_mp3(bytes: &[u8]) -> Result<(Clip, Source, usize), AudioError> {
    let mut budget = Budget::new(16 << 20);
    let sound =
        Sound::parse(bytes, &mut budget).map_err(|e| AudioError::Resource(e.to_string()))?;
    if sound.format() != SoundFormat::Mp3 {
        return Err(AudioError::UnsupportedFormat(
            "streaming requires an MP3 VSND",
        ));
    }
    let file = sound.file().into_owned();
    let encoded = file.len();
    let reader = nanomp3::Reader::<_, f32>::new(Cursor::new(file))
        .map_err(|_| AudioError::InvalidFormat("invalid MP3 stream"))?;
    let frames = reader
        .total_samples()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or(AudioError::InvalidFormat("invalid MP3 duration"))?;
    let (rate, channels) = (sound.sample_rate(), sound.channels());
    if !matches!(channels, 1 | 2)
        || reader.channels().map(|v| v as u16) != Some(channels)
        || reader.sample_rate() != rate
    {
        return Err(AudioError::InvalidFormat("MP3 format differs from VSND"));
    }
    let clip = Clip::streaming(rate, channels, frames).metadata(bytes, &sound, &mut budget)?;
    let (reader, next) = (Box::new(reader), 0);
    Ok((clip, Source::Mp3 { reader, next }, encoded))
}
