//! Compressed backing and a bounded, tagged PCM window for long clips.
//! Only the producer touches decoders. The mixer sees already prepared samples.
//! What a clip costs is known from its header, before any of it is unpacked.
use crate::{
    Action, AudioError, Clip, ClipId, Command, Cursor as Phase, MAX_VOICES, Media, Mixer, Rate,
    Room, Sample, Start, Time,
    clip::{MAX_ENCODED_BYTES, MAX_PCM_BYTES, check_format, no_samples},
    qoa::{self, Frames},
};
use heatel::{
    Budget,
    sound::{Sound, SoundFormat},
};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Arc;

/// Samples of each channel in one page of an MP3.
const MP3_PAGE: u32 = 4096;
/// The pages every stream has. They always serve four voices, wherever in the clip each of them is.
const PAGES: usize = 8;
/// The most pages a cooked stream grows to for the voices that play it at once.
const MAX_PAGES: usize = 2 * MAX_VOICES;
/// For how many blocks a page is kept after a voice needed it. What is mixed anew in every frame is
/// the ring of a device, 16 blocks, and unpacking its pages each time would cost a frame dearly.
const KEPT_BLOCKS: u64 = 64;
/// How many clips are streamed at once.
pub const MAX_STREAMS: usize = 32;
/// A shorter MP3 decodes whole, within a few milliseconds.
const WHOLE_MP3_BYTES: usize = 512 << 10;
/// Cooked samples decode several times as fast, at about 1.2 ms for this much in a browser. More at
/// once would hold up a frame.
const WHOLE_COOKED_BYTES: usize = 1 << 20;

/// What the header of a clip tells.
struct Shape {
    outline: Clip,
    /// Samples of each channel in a page of its stream. None for one that only decodes whole.
    page: Option<u32>,
    /// Whether it takes too long to decode whole.
    is_long: bool,
}

/// What it takes to have a clip at hand, as its header tells.
#[derive(Clone, Debug)]
pub struct Footprint {
    /// Bytes of samples that are unpacked at once.
    pub unpacked: usize,
    /// Whether the rest is unpacked as it plays.
    pub is_streamed: bool,
    /// The clip without its samples. It has no frames if the header does not tell how many.
    pub outline: Clip,
}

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

    /// The most pages at hand. Every further voice of an MP3 would have it seek back and forth.
    fn most_pages(&self) -> usize {
        match self {
            Self::Mp3 { .. } => PAGES,
            Self::Cooked(_) => MAX_PAGES,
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

/// Consecutive samples of a clip, unpacked.
struct Page {
    /// Which page of the clip it is, none before the first.
    number: Option<u32>,
    /// The last block that a voice needed it for.
    needed: u64,
    pcm: Box<[f32]>,
}

pub(crate) struct Stream {
    source: Source,
    pub(crate) encoded: usize,
    pages: Vec<Page>,
    page_bytes: usize,
    channels: usize,
    frames: u32,
    /// The block that is being prepared, by its number.
    block: u64,
}
impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let numbers = self.pages.iter().map(|page| page.number);
        f.debug_struct("Stream")
            .field("encoded", &self.encoded)
            .field("frames", &self.frames)
            .field("pages", &numbers.collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}
impl Stream {
    /// Bytes of unpacked samples it holds.
    pub(crate) fn pcm_bytes(&self) -> usize {
        self.pages.len() * self.page_bytes
    }

    /// One more page, if there is `room` for it.
    fn grow(&mut self, room: &mut usize) -> Option<usize> {
        let bytes = self.page_bytes;
        if self.pages.len() >= self.source.most_pages() || *room < bytes {
            return None;
        }
        *room -= bytes;
        self.pages.push(Page {
            number: None,
            needed: 0,
            pcm: vec![0.; bytes / size_of::<f32>()].into_boxed_slice(),
        });
        Some(self.pages.len() - 1)
    }

    /// A page to unpack into: one that no voice needed lately, or else a new one, or else any that
    /// this block does not need.
    fn vacate(&mut self, room: &mut usize) -> Option<usize> {
        let ages = self.pages.iter().map(|page| match page.number {
            Some(_) => self.block - page.needed,
            None => u64::MAX,
        });
        let (oldest, age) = ages.enumerate().max_by_key(|&(_, age)| age)?;
        if age >= KEPT_BLOCKS {
            return Some(oldest);
        }
        self.grow(room).or((age > 0).then_some(oldest))
    }

    /// Have the page with this frame at hand. Returns the bytes that were unpacked for it.
    fn ensure(&mut self, frame: u32, room: &mut usize) -> Result<usize, &'static str> {
        let size = self.source.page();
        let number = frame / size;
        if frame >= self.frames {
            return Ok(0);
        }
        let mut pages = self.pages.iter_mut();
        if let Some(page) = pages.find(|page| page.number == Some(number)) {
            page.needed = self.block;
            return Ok(0);
        }
        // More voices than pages. The mixer leaves this one silent until there is room for it.
        let Some(index) = self.vacate(room) else {
            return Ok(0);
        };
        let length = size.min(self.frames - number * size) as usize;
        let page = &mut self.pages[index];
        page.number = None;
        let buffer = &mut page.pcm[..length * self.channels];
        self.source.read(number, buffer, self.channels)?;
        if buffer.iter().any(|v| !v.is_finite()) {
            return Err("non-finite stream sample");
        }
        page.number = Some(number);
        page.needed = self.block;
        Ok(size_of_val(buffer))
    }
    pub(crate) fn frame(&self, frame: u32) -> Option<[f32; 2]> {
        let size = self.source.page();
        let number = Some(frame / size);
        let page = self.pages.iter().find(|page| page.number == number)?;
        let i = (frame % size) as usize * self.channels;
        Some([page.pcm[i], page.pcm[i + self.channels - 1]])
    }
    /// Returns the bytes that were unpacked.
    fn prepare(
        &mut self,
        start: Start,
        mut cursor: Phase,
        speed: Rate,
        frames: usize,
        room: &mut usize,
    ) -> Result<usize, &'static str> {
        let step = start.step(speed);
        let size = self.source.page();
        let mut unpacked = 0;
        for _ in 0..frames {
            let frame = cursor.frame();
            if frame >= self.frames || step == 0 {
                break;
            }
            let next = match start.looping {
                Some([lo, hi]) if frame + 1 >= hi => lo,
                _ => (frame + 1).min(self.frames - 1),
            };
            unpacked += self.ensure(frame, room)?;
            if next / size != frame / size {
                unpacked += self.ensure(next, room)?;
            }
            cursor = start.advance(cursor, step, 1);
        }
        Ok(unpacked)
    }
}

/// Bytes of so many samples of each channel. A header may name more than an address has bits for.
fn pcm_bytes(frames: u32, channels: u16) -> u64 {
    u64::from(frames) * u64::from(channels) * size_of::<f32>() as u64
}

/// The same for what is to be unpacked at once.
fn resident_bytes(frames: u32, channels: u16) -> Result<usize, AudioError> {
    usize::try_from(pcm_bytes(frames, channels))
        .ok()
        .filter(|&bytes| bytes <= MAX_PCM_BYTES)
        .ok_or(AudioError::LimitExceeded("decoded clip too large"))
}

impl Shape {
    fn read(bytes: &[u8]) -> Result<Self, AudioError> {
        if bytes.len() > MAX_ENCODED_BYTES {
            return Err(AudioError::LimitExceeded("encoded clip too large"));
        }
        let length = |clip: &Clip| pcm_bytes(clip.frames(), clip.channels());
        if qoa::is_cooked_audio(bytes) {
            let outline = qoa::outline(bytes)?;
            return Ok(Self {
                is_long: length(&outline) > WHOLE_COOKED_BYTES as u64,
                page: Some(Frames::LEN),
                outline,
            });
        }
        let mut budget = Budget::new(16 << 20);
        let sound =
            Sound::parse(bytes, &mut budget).map_err(|e| AudioError::Resource(e.to_string()))?;
        let outline = outline(&sound)?;
        let is_mp3 = sound.format() == SoundFormat::Mp3;
        // Some do not tell how long an MP3 is.
        let needed = length(&outline);
        Ok(Self {
            is_long: is_mp3 && (needed == 0 || needed > WHOLE_MP3_BYTES as u64),
            page: is_mp3.then_some(MP3_PAGE),
            outline,
        })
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
    /// Bytes of samples that were unpacked so far, of whole clips and of pages alike.
    pub fn unpacked_bytes(&self) -> u64 {
        self.unpacked
    }

    /// What [`Self::decode`] would do with a clip, without unpacking a sample of it.
    pub fn footprint(&self, bytes: &[u8]) -> Result<Footprint, AudioError> {
        let Shape {
            outline,
            page,
            is_long,
        } = Shape::read(bytes)?;
        let page = page.filter(|_| is_long && self.encoded_limit != 0);
        let frames = page.unwrap_or(outline.frames());
        Ok(Footprint {
            unpacked: resident_bytes(frames, outline.channels())?,
            is_streamed: page.is_some(),
            outline,
        })
    }

    /// Select bounded pages for long clips and preflight short PCM before decode.
    /// Invoked on the worker, independently of display and device callbacks.
    pub fn decode(&mut self, id: ClipId, bytes: &[u8]) -> Result<(), AudioError> {
        let Footprint {
            unpacked,
            is_streamed,
            ..
        } = self.footprint(bytes)?;
        if is_streamed {
            return self.open(id, bytes, unpacked);
        }
        self.take_room(unpacked, 0)?;
        let clip = Clip::decode(bytes)?;
        // There may be more in it than its header tells.
        let unpacked = size_of_val(clip.samples());
        self.unpacked += unpacked as u64;
        self.take_room(unpacked, 0)?;
        self.insert(id, clip).map_err(AudioError::InvalidFormat)
    }

    /// Whether so many more bytes fit, of samples and of compressed clips. What would not even fit
    /// alone never will.
    fn take_room(&self, pcm: usize, encoded: usize) -> Result<(), AudioError> {
        if encoded > self.encoded_limit {
            return Err(AudioError::LimitExceeded("clip exceeds the encoded budget"));
        }
        if pcm > self.limit {
            return Err(AudioError::LimitExceeded("clip exceeds the PCM budget"));
        }
        // A stream that gives way frees both.
        if encoded > self.encoded_limit - self.encoded {
            return Err(AudioError::NoRoom(Room::Encoded));
        }
        if pcm > self.limit - self.used {
            return Err(AudioError::NoRoom(Room::Samples));
        }
        Ok(())
    }

    /// Register one clip without materializing its full decoded body.
    pub fn stream(&mut self, id: ClipId, bytes: &[u8]) -> Result<(), AudioError> {
        let Shape { outline, page, .. } = Shape::read(bytes)?;
        let page = page.ok_or(AudioError::UnsupportedFormat(
            "streaming requires an MP3 VSND",
        ))?;
        self.open(id, bytes, resident_bytes(page, outline.channels())?)
    }

    /// Open the stream of a clip whose header is sound, with pages of so many bytes.
    fn open(&mut self, id: ClipId, bytes: &[u8], page_bytes: usize) -> Result<(), AudioError> {
        if self.clips.contains_key(&id) {
            return Err(AudioError::DuplicateClip);
        }
        if self.streams.len() >= MAX_STREAMS {
            return Err(AudioError::NoRoom(Room::Streams));
        }
        // Reading the file takes long, and a caller asks again for every clip that makes room.
        let window = PAGES * page_bytes;
        self.take_room(window, bytes.len())?;
        let (clip, source, encoded) = if qoa::is_cooked_audio(bytes) {
            let (clip, frames) = qoa::stream_cooked(bytes)?;
            let encoded = frames.bytes();
            (clip, Source::Cooked(frames), encoded)
        } else {
            open_mp3(bytes)?
        };
        let mut stream = Stream {
            source,
            encoded,
            pages: Vec::with_capacity(PAGES),
            page_bytes,
            channels: usize::from(clip.channels()),
            frames: clip.frames(),
            block: 0,
        };
        let mut room = window;
        while stream.pages.len() < PAGES && stream.grow(&mut room).is_some() {}
        let unpacked = stream
            .ensure(0, &mut room)
            .map_err(AudioError::InvalidFormat)?;
        self.clips.insert(id, Arc::new(clip));
        self.encoded += encoded;
        self.used += stream.pcm_bytes();
        self.unpacked += unpacked as u64;
        self.streams.insert(id, stream);
        Ok(())
    }

    /// Run on a producer or dedicated worker ahead of pull. At most 512
    /// output frames, including fractional interpolation and loop seams.
    /// Returns the bytes of samples that were unpacked.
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
            stream.block += 1;
        }
        let mut room = self.limit - self.used;
        let unpacked = unpack_block(&mut self.streams, mixer, commands, frames, &mut room);
        // What it has grown by counts even if it came to nothing.
        self.used = self.limit - room;
        let unpacked = unpacked?;
        self.unpacked += unpacked as u64;
        Ok(unpacked)
    }
}

/// Unpack what each voice plays in the next `frames`. Returns how many bytes that were.
fn unpack_block(
    streams: &mut BTreeMap<ClipId, Stream>,
    mixer: &Mixer,
    commands: &[Command],
    frames: usize,
    room: &mut usize,
) -> Result<usize, &'static str> {
    let now = mixer.next_sample();
    let end = now.0.checked_add(frames as u64);
    let end = Sample(end.ok_or("invalid stream deadline")?);
    let mut unpacked = 0;
    let mut voice =
        |start: Start, mut cursor: Phase, game: bool, at: Sample| -> Result<(), &'static str> {
            let Some(stream) = streams.get_mut(&start.clip) else {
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
                let count = time.0.checked_sub(pos.0);
                let count = count.ok_or("unordered stream commands")?;
                unpacked += stream.prepare(start, cursor, rate, count as usize, room)?;
                if stop {
                    return Ok(());
                }
                cursor = start.advance(cursor, start.step(rate), count);
                if let Action::Rate(r) = cmd.action {
                    rate = r;
                }
                pos = time;
            }
            unpacked += stream.prepare(start, cursor, rate, (end.0 - pos.0) as usize, room)?;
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
            let game = matches!(command.header.logical, Time::Game(_));
            voice(start, start.cursor, game, command.header.at)?;
        }
    }
    Ok(unpacked)
}

/// An original VSND as its header describes it. One that cannot be played has no outline.
fn outline(sound: &Sound<'_>) -> Result<Clip, AudioError> {
    let (SoundFormat::Wav | SoundFormat::Mp3) = sound.format() else {
        return Err(no_samples(sound.format()));
    };
    let (rate, channels) = (sound.sample_rate(), sound.channels());
    check_format(rate, channels).map_err(AudioError::InvalidFormat)?;
    let frames = u32::try_from(sound.samples())
        .map_err(|_| AudioError::LimitExceeded("decoded clip too large"))?;
    let clip = Clip::streaming(rate, channels, frames);
    // A loop past the end that the header tells may still be within the samples.
    Ok(clip.clone().looped(sound).unwrap_or(clip))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, Epoch, EventId, Gain, GroupId, Header, Key, Routing, Source, VoiceId};

    /// A cooked clip in stereo with something other than silence in it.
    fn cooked(frames: usize) -> Vec<u8> {
        let samples = (0..frames * 2).map(|n| ((n * 37 % 2000) as i16 - 1000) * 8);
        let samples: Vec<i16> = samples.collect();
        qoa::tests::pack_test_container(48_000, 2, &samples, None, None)
    }

    /// Frames of stereo that take a megabyte once they are unpacked.
    const MEGABYTE: usize = (1 << 20) / 8;

    #[test]
    fn the_header_tells_what_a_clip_costs_and_that_is_what_it_then_costs() {
        for (frames, streamed, costs) in [
            (1000, false, 8000),
            (MEGABYTE, false, 1 << 20),
            (MEGABYTE + 1, true, 5120 * 8),
            (20 * MEGABYTE, true, 5120 * 8),
        ] {
            let bytes = cooked(frames);
            let mut media = Media::with_budgets(64 << 20, 40 << 20);
            let size = media.footprint(&bytes).expect("a readable clip");
            assert_eq!((size.is_streamed, size.unpacked), (streamed, costs));
            assert_eq!(size.outline.frames(), frames as u32);
            assert_eq!(media.unpacked_bytes(), 0, "nothing is unpacked to tell");
            media.decode(ClipId(0), &bytes).expect("room for it");
            assert_eq!(media.unpacked_bytes(), costs as u64, "{frames} frames");
        }
    }

    #[test]
    fn one_stream_too_many_lacks_room_until_another_goes_and_one_too_large_never_fits() {
        let bytes = cooked(MEGABYTE + 1);
        let mut media = Media::with_budgets(64 << 20, 40 << 20);
        for id in 0..MAX_STREAMS as u32 {
            media.decode(ClipId(id), &bytes).expect("a free decoder");
        }
        let one_more = ClipId(MAX_STREAMS as u32);
        let refused = media.decode(one_more, &bytes);
        assert_eq!(refused, Err(AudioError::NoRoom(Room::Streams)));
        assert!(media.evict(ClipId(5)));
        assert_eq!(media.decode(one_more, &bytes), Ok(()));
        let mut small = Media::with_budgets(1 << 10, 0);
        let refused = small.decode(ClipId(0), &cooked(1000));
        let reason = "clip exceeds the PCM budget";
        assert_eq!(refused, Err(AudioError::LimitExceeded(reason)));
    }

    /// A compiled resource of one block, and what follows it.
    fn resource(kind: &[u8; 4], block: &[u8], audio: &[u8]) -> Vec<u8> {
        let mut bytes = (28 + block.len() as u32).to_le_bytes().to_vec();
        bytes.extend([12, 0, 4, 0]);
        bytes.extend([8_u32, 1].into_iter().flat_map(u32::to_le_bytes));
        bytes.extend(kind);
        bytes.extend(
            [8, block.len() as u32]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        bytes.extend(block);
        bytes.extend(audio);
        bytes
    }

    const PCM16: u32 = 0;
    const MP3: u32 = 2;

    /// An original sound at 48 kHz whose header tells of so many `samples`, whatever is in it.
    fn original(format: u32, channels: u32, samples: u32, audio: &[u8]) -> Vec<u8> {
        let format = 48_000 | format << 16 | channels << 24;
        let size = audio.len() as u32;
        let words = [
            format,
            u32::MAX,
            samples,
            0,
            0,
            0,
            0,
            size,
            0,
            0,
            0,
            u32::MAX,
        ];
        let block: Vec<u8> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        resource(b"DATA", &block, audio)
    }

    /// The first frame of an MP3 in mono, and nothing that would decode after it.
    fn torn_mp3() -> Vec<u8> {
        let mut audio = vec![0; 4096];
        audio[..4].copy_from_slice(&[0xFF, 0xFB, 0x94, 0xC0]);
        audio
    }

    #[test]
    fn a_header_that_names_more_than_memory_has_is_refused_or_streams_a_page_at_a_time() {
        let media = Media::with_budgets(64 << 20, 40 << 20);
        for (channels, samples) in [(2, 0x2000_0000), (1, 0x4000_0000), (2, u32::MAX)] {
            let refused = media.footprint(&original(PCM16, channels, samples, &[0; 16]));
            let reason = "decoded clip too large";
            assert_eq!(
                refused.expect_err("too long to decode"),
                AudioError::LimitExceeded(reason)
            );
            let endless = original(MP3, channels, samples, &torn_mp3());
            let size = media.footprint(&endless).expect("a readable header");
            assert_eq!((size.is_streamed, size.unpacked), (true, 4096 * 4));
        }
    }

    #[test]
    fn what_cannot_be_played_is_refused_for_good_even_while_every_decoder_is_busy() {
        let mut media = Media::with_budgets(64 << 20, 40 << 20);
        let long = cooked(MEGABYTE + 1);
        for id in 0..MAX_STREAMS as u32 {
            media.decode(ClipId(id), &long).expect("a free decoder");
        }
        let graph = br#"<!-- kv3 -->{ _class = "CVoiceContainerSwitch" m_soundsToPlay = [] }"#;
        let graph = resource(b"CTRL", graph, &[]);
        let [three, eight] = [3, 8].map(|channels| original(PCM16, channels, 1, &[0; 48]));
        let refused = [graph, three, eight].map(|bytes| {
            let error = media.decode(ClipId(99), &bytes);
            error.expect_err("nothing that can be played")
        });
        let format = AudioError::InvalidFormat("unsupported PCM format");
        let graph = AudioError::UnsupportedFormat("VSND contains a graph program");
        assert_eq!(refused, [graph, format.clone(), format]);
    }

    #[test]
    fn a_sound_longer_than_its_header_tells_takes_the_room_and_the_time_of_what_is_in_it() {
        // Two thousand samples, which take four times as many bytes once they are unpacked.
        let audio = [1; 4000];
        for told in [0, 10] {
            let bytes = original(PCM16, 1, told, &audio);
            let mut media = Media::with_budgets(10_000, 40 << 20);
            assert!(!media.footprint(&bytes).expect("its header").is_streamed);
            let other = Clip::pcm(48_000, 1, vec![0.5; 1000]).expect("a clip");
            media.insert(ClipId(0), other).expect("room for it");
            let refused = media.decode(ClipId(1), &bytes);
            assert_eq!(refused, Err(AudioError::NoRoom(Room::Samples)));
            assert!(media.evict(ClipId(0)));
            assert_eq!(media.decode(ClipId(1), &bytes), Ok(()));
            let held = media.get(ClipId(1)).expect("the clip");
            assert_eq!((held.frames(), held.streamed()), (2000, false));
            // It was unpacked twice, and once for nothing.
            assert_eq!((media.pcm_bytes(), media.unpacked_bytes()), (8000, 16_000));
            let mut small = Media::new(4000);
            let reason = "clip exceeds the PCM budget";
            let refused = small.decode(ClipId(1), &bytes);
            assert_eq!(refused, Err(AudioError::LimitExceeded(reason)));
        }
    }

    #[test]
    fn a_long_sound_that_lacks_room_is_not_read_beyond_its_header() {
        let torn = original(MP3, 1, 0, &torn_mp3());
        // Room for the pages of one stream in mono, and for no more than a second clip.
        let mut media = Media::with_budgets(8 * 4096 * 4 + 1000, 40 << 20);
        let other = Clip::pcm(48_000, 1, vec![0.5; 1000]).expect("a clip");
        media.insert(ClipId(0), other).expect("room for it");
        let refused = media.decode(ClipId(1), &torn);
        assert_eq!(refused, Err(AudioError::NoRoom(Room::Samples)));
        assert!(media.evict(ClipId(0)));
        let refused = media.decode(ClipId(1), &torn).expect_err("a torn file");
        assert!(matches!(refused, AudioError::InvalidFormat(_)), "{refused}");
        assert_eq!((media.pcm_bytes(), media.encoded_bytes()), (0, 0));
    }

    fn start(voice: u64, frame: u32) -> Command {
        let gain = Gain {
            stereo: [10_000; 2],
            trigger: 0,
        };
        Command {
            header: Header {
                epoch: Epoch::default(),
                at: Sample(0),
                logical: Time::Ui(Sample(0)),
                sequence: voice,
                key: Key::default(),
            },
            action: Action::Start(Start {
                id: VoiceId(voice),
                parent: None,
                event: EventId(0),
                clip: ClipId(0),
                variant: 0,
                source: Source::Listener,
                group: GroupId(0),
                priority: 0,
                cursor: Phase::at(frame),
                rate: 48_000,
                looping: None,
                pitch: Rate::NORMAL,
                onset: gain,
                gain,
                fade_in: 0,
                fade_out: 0,
                speech: None,
                has_lips: false,
            }),
        }
    }

    /// As a client does, mix a frame at a time and again the ring ahead of it.
    #[test]
    fn every_voice_of_one_long_sound_is_heard_whole_and_none_unpacks_a_page_twice() {
        const VOICES: u64 = 12;
        let bytes = cooked(8 * MEGABYTE);
        let mut paged = Media::with_budgets(64 << 20, 40 << 20);
        paged.decode(ClipId(0), &bytes).expect("a free decoder");
        assert!(paged.get(ClipId(0)).expect("the clip").streamed());
        let window = paged.pcm_bytes();
        let mut whole = Media::new(64 << 20);
        whole.decode(ClipId(0), &bytes).expect("room for it");
        let starts: Vec<Command> = (0..VOICES).map(|n| start(n, n as u32 * 40_000)).collect();
        let mixer = || Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(0));
        let (mut streaming, mut reference) = (mixer(), mixer());
        let mut commands = &starts[..];
        for _ in 0..200 {
            let mut blocks = [[[0_f32; 2]; 512]; 2];
            paged.prepare(&streaming, commands, 512).expect("the pages");
            streaming.pull(&paged, commands, &mut blocks[0]).unwrap();
            reference.pull(&whole, commands, &mut blocks[1]).unwrap();
            assert!(blocks[0] == blocks[1], "the same samples");
            commands = &[];
            let mut ahead = streaming.clone();
            for _ in 0..15 {
                paged.prepare(&ahead, &[], 512).expect("the pages ahead");
                ahead.pull(&paged, &[], &mut [[0.; 2]; 512]).unwrap();
            }
        }
        assert_eq!(streaming.meters().stream_starved, 0);
        // Each voice goes through 215 blocks, and may begin and end within a page.
        let pages = VOICES * (215 * 512 / 5120 + 2);
        assert!(paged.unpacked_bytes() <= pages * 5120 * 8);
        assert!(paged.pcm_bytes() > window, "it has grown");
        assert!(paged.pcm_bytes() <= 4 * VOICES as usize * 5120 * 8);
        drop((streaming, reference));
        assert!(paged.evict(ClipId(0)));
        assert_eq!((paged.pcm_bytes(), paged.encoded_bytes()), (0, 0));
    }
}
