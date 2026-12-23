//! The part of WebM that holds the frames of a film.
use crate::{Error, MAX_FRAMES};
use core::ops::Range;

const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TIME_SCALE: u32 = 0x2A_D7B1;
const DURATION: u32 = 0x4489;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK: u32 = 0xAE;
const CODEC: u32 = 0x86;
const CLUSTER: u32 = 0x1F43_B675;
const CLUSTER_TIME: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const CUES: u32 = 0x1C53_BB6B;
/// Elements within elements. Real files go four deep.
const MAX_DEPTH: usize = 8;

/// Where the frames of the one track are, and when each is shown.
pub struct Index {
    pub frames: Vec<(u64, Range<usize>)>,
    /// How long the film is, in microseconds.
    pub duration: u64,
}

struct Reader<'a> {
    bytes: &'a [u8],
    /// Nanoseconds of one unit of time.
    scale: u64,
    /// In units of time.
    duration: Option<f64>,
    cluster: u64,
    codecs: usize,
    frames: Vec<(u64, Range<usize>)>,
}

pub fn index(bytes: &[u8]) -> Result<Index, Error> {
    let mut reader = Reader {
        bytes,
        scale: 1_000_000,
        duration: None,
        cluster: 0,
        codecs: 0,
        frames: Vec::new(),
    };
    reader.elements(0..bytes.len(), 0)?;
    if reader.codecs != 1 {
        return Err(Error::Container("not exactly one track"));
    }
    let micros = |units: u64| units.saturating_mul(reader.scale) / 1000;
    let mut frames = reader.frames;
    for (time, _) in &mut frames {
        *time = micros(*time);
    }
    let Some(&(last, _)) = frames.last() else {
        return Err(Error::Container("no frames"));
    };
    if !frames.is_sorted_by_key(|(time, _)| *time) {
        return Err(Error::Container("frames out of order"));
    }
    let told = reader.duration.unwrap_or(0.0) * reader.scale as f64 / 1000.0;
    let told = if told.is_finite() { told as u64 } else { 0 };
    let duration = told.max(last.saturating_add(1));
    Ok(Index { frames, duration })
}

impl Reader<'_> {
    /// The number at `at` whose first byte tells its length, and where it ends. `whole` keeps the
    /// bit that marks the length, as identifiers do.
    fn number(&self, at: usize, whole: bool) -> Result<(u64, usize), Error> {
        let first = *self.bytes.get(at).ok_or(Error::Cut("a number"))?;
        let length = first.leading_zeros() as usize + 1;
        let end = at + length;
        let rest = self.bytes.get(at + 1..end).ok_or(Error::Cut("a number"))?;
        if length > 8 {
            return Err(Error::Container("a number of more than eight bytes"));
        }
        let start = if whole {
            u64::from(first)
        } else {
            u64::from(first) & ((0x80 >> (length - 1)) - 1)
        };
        let value = rest
            .iter()
            .fold(start, |value, &byte| value << 8 | u64::from(byte));
        Ok((value, end))
    }

    fn unsigned(&self, span: Range<usize>) -> Result<u64, Error> {
        let bytes = &self.bytes[span];
        if bytes.len() > 8 {
            return Err(Error::Container("an integer of more than eight bytes"));
        }
        Ok(bytes
            .iter()
            .fold(0, |value, &byte| value << 8 | u64::from(byte)))
    }

    fn elements(&mut self, span: Range<usize>, depth: usize) -> Result<(), Error> {
        if depth > MAX_DEPTH {
            return Err(Error::Limit("nested elements"));
        }
        let mut at = span.start;
        while at < span.end {
            let (id, after) = self.number(at, true)?;
            let (size, start) = self.number(after, false)?;
            let is_open = size == (1 << (7 * (start - after))) - 1;
            let end = if is_open {
                span.end
            } else {
                let size = usize::try_from(size).map_err(|_| Error::Cut("an element"))?;
                start.checked_add(size).ok_or(Error::Cut("an element"))?
            };
            if end > span.end {
                return Err(Error::Cut("an element"));
            }
            at = self.element(id as u32, start..end, is_open, depth)?;
        }
        Ok(())
    }

    /// Reads one element. Returns where the next one starts.
    fn element(
        &mut self,
        id: u32,
        span: Range<usize>,
        is_open: bool,
        depth: usize,
    ) -> Result<usize, Error> {
        let mut end = span.end;
        match id {
            CLUSTER if is_open => {
                end = self.end_of_open_cluster(span.clone())?;
                self.elements(span.start..end, depth + 1)?;
            }
            SEGMENT | INFO | TRACKS | TRACK | CLUSTER | BLOCK_GROUP => {
                self.elements(span, depth + 1)?;
            }
            _ if is_open => return Err(Error::Container("an element without an end")),
            CODEC => {
                if &self.bytes[span] != b"V_VP8" {
                    return Err(Error::Container("a track that is not VP8"));
                }
                self.codecs += 1;
            }
            TIME_SCALE => self.scale = self.unsigned(span)?,
            DURATION => {
                let bits = self.unsigned(span.clone())?;
                self.duration = match span.len() {
                    4 => Some(f64::from(f32::from_bits(bits as u32))),
                    8 => Some(f64::from_bits(bits)),
                    _ => None,
                };
            }
            CLUSTER_TIME => self.cluster = self.unsigned(span)?,
            SIMPLE_BLOCK | BLOCK => self.block(span)?,
            _ => {}
        }
        Ok(end)
    }

    /// A cluster of unknown length lasts until something that cannot be in one.
    fn end_of_open_cluster(&self, span: Range<usize>) -> Result<usize, Error> {
        let mut at = span.start;
        while at < span.end {
            let (id, after) = self.number(at, true)?;
            if [CLUSTER, CUES].contains(&(id as u32)) {
                break;
            }
            let (size, start) = self.number(after, false)?;
            let size = usize::try_from(size).map_err(|_| Error::Cut("a cluster"))?;
            at = start.checked_add(size).ok_or(Error::Cut("a cluster"))?;
        }
        Ok(at.min(span.end))
    }

    fn block(&mut self, span: Range<usize>) -> Result<(), Error> {
        let (_, time) = self.number(span.start, false)?;
        let start = time + 3;
        if start > span.end {
            return Err(Error::Cut("a block"));
        }
        let offset = i16::from_be_bytes([self.bytes[time], self.bytes[time + 1]]);
        if self.bytes[time + 2] & 0b110 != 0 {
            return Err(Error::Container("several frames in one block"));
        }
        if self.frames.len() >= MAX_FRAMES {
            return Err(Error::Limit("frames"));
        }
        let shown = self.cluster.saturating_add_signed(i64::from(offset));
        self.frames.push((shown, start..span.end));
        Ok(())
    }
}
