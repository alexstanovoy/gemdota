//! What a VP8 frame says before its macroblocks, and what of it lasts (RFC 6386, 9).
use crate::{Error, MAX_SIDE, bits::Bits, tables};

/// The chances that frames adapt to what they hold.
#[derive(Clone)]
pub struct Chances {
    pub coefficients: [[[[u8; 11]; 3]; 8]; 4],
    pub vectors: [[u8; 19]; 2],
    pub luma: [u8; 4],
    pub chroma: [u8; 3],
}

impl Default for Chances {
    fn default() -> Self {
        Self {
            coefficients: tables::COEFFICIENTS,
            vectors: tables::VECTORS,
            luma: [112, 86, 140, 37],
            chroma: [162, 101, 204],
        }
    }
}

/// Up to four kinds of macroblocks with a quantizer and a filter of their own.
#[derive(Clone, Copy, Default)]
pub struct Segments {
    pub are_on: bool,
    pub has_map: bool,
    pub are_absolute: bool,
    pub quantizer: [i32; 4],
    pub filter: [i32; 4],
    pub chances: [u8; 3],
}

/// How the loop filter is turned up or down by what a macroblock is predicted from and how.
#[derive(Clone, Copy, Default)]
pub struct Deltas {
    pub are_on: bool,
    pub source: [i32; 4],
    pub mode: [i32; 4],
}

/// What outlasts a frame.
#[derive(Clone, Default)]
pub struct State {
    pub chances: Chances,
    pub segments: Segments,
    pub deltas: Deltas,
    /// Whether vectors into the golden and the alternative frame point the other way.
    pub flipped: [bool; 4],
}

/// Where a kept frame is replaced from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Update {
    Keep,
    New,
    Last,
    /// The alternative frame for the golden one, and the other way round.
    Other,
}

pub struct Header {
    pub is_key: bool,
    pub is_shown: bool,
    pub size: Option<[usize; 2]>,
    pub simple_filter: bool,
    pub filter_level: i32,
    pub sharpness: i32,
    pub partitions: usize,
    pub quantizer: i32,
    /// Brightness first coefficient, second order first and others, colour first and others.
    pub quantizer_deltas: [i32; 5],
    pub golden: Update,
    pub alternative: Update,
    pub updates_last: bool,
    /// The chances to go back to after this frame.
    pub restored: Option<Box<Chances>>,
    pub skip_chance: Option<u8>,
    pub inter_chance: u8,
    pub last_chance: u8,
    pub golden_chance: u8,
}

/// The first bytes of a frame, which are not packed.
pub struct Preamble<'a> {
    pub is_key: bool,
    is_shown: bool,
    size: Option<[usize; 2]>,
    pub first: &'a [u8],
    pub rest: &'a [u8],
}

pub fn preamble(bytes: &[u8]) -> Result<Preamble<'_>, Error> {
    let Some(([a, b, c], mut rest)) = bytes.split_first_chunk() else {
        return Err(Error::Frame("no header"));
    };
    let tag = u32::from_le_bytes([*a, *b, *c, 0]);
    let is_key = tag & 1 == 0;
    if tag >> 1 & 7 != 0 {
        return Err(Error::Frame("a profile other than the first"));
    }
    let mut size = None;
    if is_key {
        let Some(([0x9D, 0x01, 0x2A, w0, w1, h0, h1], after)) = rest.split_first_chunk() else {
            return Err(Error::Frame("no start code"));
        };
        let sides =
            [[*w0, *w1], [*h0, *h1]].map(|side| usize::from(u16::from_le_bytes(side) & 0x3FFF));
        if sides.contains(&0) {
            return Err(Error::Frame("no size"));
        }
        if sides.iter().any(|side| *side > MAX_SIDE) {
            return Err(Error::Limit("pixels"));
        }
        size = Some(sides);
        rest = after;
    }
    let first = (tag >> 5) as usize;
    let (first, rest) = rest
        .split_at_checked(first)
        .ok_or(Error::Frame("a first partition that is cut"))?;
    Ok(Preamble {
        is_key,
        is_shown: tag >> 4 & 1 == 1,
        size,
        first,
        rest,
    })
}

impl Header {
    pub fn read(start: &Preamble<'_>, bits: &mut Bits<'_>, state: &mut State) -> Self {
        let is_key = start.is_key;
        if is_key {
            // The space of colours, and whether pixels need no clamping, which costs nothing.
            bits.number(2);
            *state = State::default();
        }
        state.segments.read(bits);
        let simple_filter = bits.flag();
        let filter_level = bits.number(6) as i32;
        let sharpness = bits.number(3) as i32;
        state.deltas.read(bits);
        let partitions = 1 << bits.number(2);
        let quantizer = bits.number(7) as i32;
        let quantizer_deltas = core::array::from_fn(|_| bits.optional(4).unwrap_or(0));
        let kept = if is_key {
            [Update::New; 2]
        } else {
            kept_frames(bits, state)
        };
        let restored = (!bits.flag()).then(|| Box::new(state.chances.clone()));
        let updates_last = is_key || bits.flag();
        state.chances.read_coefficients(bits);
        let skip_chance = bits.flag().then(|| bits.number(8) as u8);
        let mut header = Self {
            is_key,
            is_shown: start.is_shown,
            size: start.size,
            simple_filter,
            filter_level,
            sharpness,
            partitions,
            quantizer,
            quantizer_deltas,
            golden: kept[0],
            alternative: kept[1],
            updates_last,
            restored,
            skip_chance,
            inter_chance: 0,
            last_chance: 0,
            golden_chance: 0,
        };
        if !is_key {
            [
                header.inter_chance,
                header.last_chance,
                header.golden_chance,
            ] = core::array::from_fn(|_| bits.number(8) as u8);
            state.chances.read_modes(bits);
        }
        header
    }
}

/// What becomes of the golden and the alternative frame.
fn kept_frames(bits: &mut Bits<'_>, state: &mut State) -> [Update; 2] {
    let is_new = [bits.flag(), bits.flag()];
    let kept = is_new.map(|is_new| {
        if is_new {
            return Update::New;
        }
        match bits.number(2) {
            1 => Update::Last,
            2 => Update::Other,
            _ => Update::Keep,
        }
    });
    state.flipped = [false, false, bits.flag(), bits.flag()];
    kept
}

impl Segments {
    fn read(&mut self, bits: &mut Bits<'_>) {
        self.are_on = bits.flag();
        self.has_map = false;
        if !self.are_on {
            return;
        }
        self.has_map = bits.flag();
        if bits.flag() {
            self.are_absolute = bits.flag();
            self.quantizer = core::array::from_fn(|_| bits.optional(7).unwrap_or(0));
            self.filter = core::array::from_fn(|_| bits.optional(6).unwrap_or(0));
        }
        if self.has_map {
            self.chances = core::array::from_fn(|_| {
                let told = bits.flag();
                if told { bits.number(8) as u8 } else { 255 }
            });
        }
    }

    /// A value of the frame as it is in a segment.
    pub fn adjusted(&self, own: &[i32; 4], segment: u8, value: i32) -> i32 {
        let own = own[usize::from(segment)];
        match (self.are_on, self.are_absolute) {
            (false, _) => value,
            (true, true) => own,
            (true, false) => value + own,
        }
    }
}

impl Deltas {
    fn read(&mut self, bits: &mut Bits<'_>) {
        self.are_on = bits.flag();
        if self.are_on && bits.flag() {
            for delta in self.source.iter_mut().chain(&mut self.mode) {
                if let Some(told) = bits.optional(6) {
                    *delta = told;
                }
            }
        }
    }
}

impl Chances {
    fn read_coefficients(&mut self, bits: &mut Bits<'_>) {
        let known = self.coefficients.as_flattened_mut().as_flattened_mut();
        let updates = tables::COEFFICIENT_UPDATES.as_flattened().as_flattened();
        for (known, update) in known
            .as_flattened_mut()
            .iter_mut()
            .zip(updates.as_flattened())
        {
            if bits.bit(*update) {
                *known = bits.number(8) as u8;
            }
        }
    }

    fn read_modes(&mut self, bits: &mut Bits<'_>) {
        if bits.flag() {
            self.luma = core::array::from_fn(|_| bits.number(8) as u8);
        }
        if bits.flag() {
            self.chroma = core::array::from_fn(|_| bits.number(8) as u8);
        }
        let updates = tables::VECTOR_UPDATES.as_flattened();
        for (known, update) in self.vectors.as_flattened_mut().iter_mut().zip(updates) {
            if bits.bit(*update) {
                let told = bits.number(7) as u8;
                *known = if told == 0 { 1 } else { told << 1 };
            }
        }
    }
}
