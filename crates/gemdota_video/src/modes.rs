//! How each macroblock is predicted: from its neighbours or from an earlier frame (RFC 6386, 11, 16, 17).
use crate::{
    bits::Bits,
    header::{Header, State},
    tables,
};

/// Ways to predict a whole macroblock from its neighbours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Intra {
    #[default]
    Mean,
    Down,
    Across,
    Slope,
}

/// How the brightness of a macroblock is predicted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Whole(Intra),
    /// Each of 16 blocks in a way of its own.
    Blocks,
    /// From a kept frame: where the vector comes from matters to the loop filter.
    Still,
    Moved,
    Split,
}

/// Rows and columns, in eighths of a pixel of which only even ones occur for brightness.
pub type Vector = [i32; 2];

#[derive(Clone, Debug)]
pub struct Macroblock {
    pub mode: Mode,
    pub chroma: Intra,
    /// 0 for none, 1 the last frame, 2 the golden and 3 the alternative one.
    pub source: usize,
    /// Of each block, all the same unless it is split. Zero without a source.
    pub vectors: [Vector; 16],
    /// How each block is predicted from its neighbours.
    pub blocks: [u8; 16],
    pub segment: u8,
    /// Whether nothing is added to what is predicted.
    pub is_bare: bool,
}

impl Default for Macroblock {
    fn default() -> Self {
        Self {
            mode: Mode::Whole(Intra::Mean),
            chroma: Intra::Mean,
            source: 0,
            vectors: [[0; 2]; 16],
            blocks: [0; 16],
            segment: 0,
            is_bare: false,
        }
    }
}

impl Macroblock {
    /// Whether its first coefficients are packed in a block of their own.
    pub fn has_second_order(&self) -> bool {
        !matches!(self.mode, Mode::Blocks | Mode::Split)
    }
}

/// Where a macroblock is, and those around it that are already read.
pub struct Around<'a> {
    pub left: &'a Macroblock,
    pub above: &'a Macroblock,
    pub corner: &'a Macroblock,
    /// Least and greatest vectors that stay near the frame, down and across.
    pub reach: [[i32; 2]; 2],
}

pub fn read(
    bits: &mut Bits<'_>,
    header: &Header,
    state: &State,
    around: &Around<'_>,
    segment: u8,
) -> Macroblock {
    let mut block = Macroblock {
        segment,
        ..Macroblock::default()
    };
    if state.segments.has_map {
        let [first, low, high] = state.segments.chances;
        block.segment = if bits.bit(first) {
            2 + u8::from(bits.bit(high))
        } else {
            u8::from(bits.bit(low))
        };
    }
    block.is_bare = header.skip_chance.is_some_and(|chance| bits.bit(chance));
    if header.is_key {
        key_modes(bits, around, &mut block);
    } else if bits.bit(header.inter_chance) {
        block.source = if bits.bit(header.last_chance) {
            2 + usize::from(bits.bit(header.golden_chance))
        } else {
            1
        };
        motion(bits, state, around, &mut block);
    } else {
        intra_modes(bits, state, &mut block);
    }
    block
}

/// The mode of a block that goes with that of a whole macroblock.
fn block_mode(mode: Intra) -> u8 {
    match mode {
        Intra::Mean => 0,
        Intra::Slope => 1,
        Intra::Down => 2,
        Intra::Across => 3,
    }
}

fn key_modes(bits: &mut Bits<'_>, around: &Around<'_>, block: &mut Macroblock) {
    if bits.bit(145) {
        let mode = if bits.bit(156) {
            let slopes = bits.bit(128);
            if slopes { Intra::Slope } else { Intra::Across }
        } else {
            let goes_down = bits.bit(163);
            if goes_down { Intra::Down } else { Intra::Mean }
        };
        block.mode = Mode::Whole(mode);
        block.blocks = [block_mode(mode); 16];
    } else {
        block.mode = Mode::Blocks;
        for index in 0..16_usize {
            let above = match index.checked_sub(4) {
                Some(above) => block.blocks[above],
                None => around.above.blocks[index + 12],
            };
            let left = if index % 4 > 0 {
                block.blocks[index - 1]
            } else {
                around.left.blocks[index + 3]
            };
            let chances = &tables::KEY_BLOCK_MODES[usize::from(above)][usize::from(left)];
            block.blocks[index] = read_block_mode(bits, chances);
        }
    }
    block.chroma = read_chroma(bits, [142, 114, 183]);
}

fn intra_modes(bits: &mut Bits<'_>, state: &State, block: &mut Macroblock) {
    let [first, second, third, fourth] = state.chances.luma;
    block.mode = if !bits.bit(first) {
        Mode::Whole(Intra::Mean)
    } else if !bits.bit(second) {
        let across = bits.bit(third);
        Mode::Whole(if across { Intra::Across } else { Intra::Down })
    } else if bits.bit(fourth) {
        Mode::Blocks
    } else {
        Mode::Whole(Intra::Slope)
    };
    if block.mode == Mode::Blocks {
        let chances = [120, 90, 79, 133, 87, 85, 80, 111, 151];
        block.blocks = core::array::from_fn(|_| read_block_mode(bits, &chances));
    }
    block.chroma = read_chroma(bits, state.chances.chroma);
}

fn read_chroma(bits: &mut Bits<'_>, chances: [u8; 3]) -> Intra {
    if !bits.bit(chances[0]) {
        Intra::Mean
    } else if !bits.bit(chances[1]) {
        Intra::Down
    } else if !bits.bit(chances[2]) {
        Intra::Across
    } else {
        Intra::Slope
    }
}

/// The ten ways are numbered as the standard lists them: mean, slope, down, across, down to the
/// left, down to the right, and between those right of down, left of down, below and above across.
fn read_block_mode(bits: &mut Bits<'_>, chances: &[u8; 9]) -> u8 {
    for (mode, chance) in chances[..3].iter().enumerate() {
        if !bits.bit(*chance) {
            return mode as u8;
        }
    }
    if !bits.bit(chances[3]) {
        return if !bits.bit(chances[4]) {
            3
        } else {
            5 + u8::from(bits.bit(chances[5]))
        };
    }
    if !bits.bit(chances[6]) {
        4
    } else if !bits.bit(chances[7]) {
        7
    } else {
        8 + u8::from(bits.bit(chances[8]))
    }
}

/// The vectors that neighbours suggest: the best, the nearest and the next one, and how much
/// speaks for each kind of motion.
fn suggestions(state: &State, around: &Around<'_>, source: usize) -> ([Vector; 3], [usize; 4]) {
    let mut found = [[0; 2]; 4];
    let mut votes = [0; 4];
    let mut last = 0;
    for (neighbour, weight) in [(around.above, 2), (around.left, 2), (around.corner, 1)] {
        if neighbour.source == 0 {
            continue;
        }
        let mut vector = neighbour.vectors[15];
        if vector == [0; 2] {
            votes[0] += weight;
            continue;
        }
        if state.flipped[neighbour.source] != state.flipped[source] {
            vector = vector.map(|part| -part);
        }
        if last == 0 || vector != found[last] {
            last += 1;
            found[last] = vector;
        }
        votes[last] += weight;
    }
    // The third vector may be the first again.
    if votes[3] > 0 && found[3] == found[1] {
        votes[1] += 1;
    }
    let split = |block: &Macroblock| usize::from(block.mode == Mode::Split);
    votes[3] = 2 * (split(around.above) + split(around.left)) + split(around.corner);
    if votes[2] > votes[1] {
        votes.swap(1, 2);
        found.swap(1, 2);
    }
    if votes[1] >= votes[0] {
        found[0] = found[1];
    }
    ([found[0], found[1], found[2]], votes)
}

fn motion(bits: &mut Bits<'_>, state: &State, around: &Around<'_>, block: &mut Macroblock) {
    let (found, votes) = suggestions(state, around, block.source);
    let near = |vector: Vector| -> Vector {
        core::array::from_fn(|axis| {
            let [least, most] = around.reach[axis];
            vector[axis].clamp(least, most)
        })
    };
    let [best, nearest, next] = found.map(near);
    let mut is_beyond = |kind: usize| bits.bit(tables::MOTION_MODES[votes[kind]][kind]);
    block.mode = Mode::Moved;
    if !is_beyond(0) {
        block.mode = Mode::Still;
    } else if !is_beyond(1) {
        block.vectors = [nearest; 16];
    } else if !is_beyond(2) {
        block.vectors = [next; 16];
    } else if !is_beyond(3) {
        block.vectors = [read_vector(bits, state, best); 16];
    } else {
        block.mode = Mode::Split;
        split_vectors(bits, state, around, best, block);
    }
}

fn split_vectors(
    bits: &mut Bits<'_>,
    state: &State,
    around: &Around<'_>,
    best: Vector,
    block: &mut Macroblock,
) {
    let kind = if !bits.bit(110) {
        3
    } else if !bits.bit(111) {
        2
    } else {
        usize::from(bits.bit(150))
    };
    let (parts, owners) = &tables::SPLITS[kind];
    for part in 0..*parts {
        let first = owners.iter().position(|owner| *owner == part).unwrap_or(0);
        let left = if first % 4 > 0 {
            block.vectors[first - 1]
        } else {
            around.left.vectors[first + 3]
        };
        let above = match first.checked_sub(4) {
            Some(above) => block.vectors[above],
            None => around.above.vectors[first + 12],
        };
        let context = match (left == above, left == [0; 2], above == [0; 2]) {
            (true, _, true) => 4,
            (true, _, false) => 3,
            (false, _, true) => 2,
            (false, true, false) => 1,
            (false, false, false) => 0,
        };
        let chances = tables::PART_VECTORS[context];
        let vector = if !bits.bit(chances[0]) {
            left
        } else if !bits.bit(chances[1]) {
            above
        } else if !bits.bit(chances[2]) {
            [0; 2]
        } else {
            read_vector(bits, state, best)
        };
        for (known, _) in block
            .vectors
            .iter_mut()
            .zip(owners)
            .filter(|(_, owner)| **owner == part)
        {
            *known = vector;
        }
    }
}

/// A vector told by how far it is from `best`.
fn read_vector(bits: &mut Bits<'_>, state: &State, best: Vector) -> Vector {
    core::array::from_fn(|axis| best[axis] + 2 * read_part(bits, &state.chances.vectors[axis]))
}

fn read_part(bits: &mut Bits<'_>, chances: &[u8; 19]) -> i32 {
    /// Where the chances of short parts and of the bits of long ones start.
    const SHORT: usize = 2;
    const LONG: usize = 9;
    let size = if bits.bit(chances[0]) {
        let mut size = 0;
        for bit in [0, 1, 2, 9, 8, 7, 6, 5, 4] {
            size += i32::from(bits.bit(chances[LONG + bit])) << bit;
        }
        // Without greater bits this one must be set, or the part would be a short one.
        if size & 0xFFF0 == 0 || bits.bit(chances[LONG + 3]) {
            size += 8;
        }
        size
    } else {
        // Three bits, the greatest first, each with the chance of those before it.
        let high = usize::from(bits.bit(chances[SHORT]));
        let middle = usize::from(bits.bit(chances[SHORT + 1 + 3 * high]));
        let low = usize::from(bits.bit(chances[SHORT + 2 + 3 * high + middle]));
        (4 * high + 2 * middle + low) as i32
    };
    if size != 0 && bits.bit(chances[1]) {
        -size
    } else {
        size
    }
}
