//! What is added to a prediction: packed coefficients and their transforms (RFC 6386, 13 and 14).
use crate::{
    bits::Bits,
    header::{Header, Segments},
    tables,
};

/// What a macroblock leaves for those right of and below it: which of its blocks held anything.
#[derive(Clone, Copy, Default)]
pub struct Traces {
    luma: [bool; 4],
    chroma: [[bool; 2]; 2],
    second: bool,
}

/// How much one step of the first coefficient and of the others is worth.
type Steps = [i32; 2];

pub struct Quantizer {
    luma: Steps,
    second: Steps,
    chroma: Steps,
}

impl Quantizer {
    pub fn new(header: &Header, segments: &Segments, segment: u8) -> Self {
        let base = segments
            .adjusted(&segments.quantizer, segment, header.quantizer)
            .clamp(0, 127);
        let [luma, second, second_rest, chroma, chroma_rest] = header
            .quantizer_deltas
            .map(|delta| (base + delta).clamp(0, 127) as usize);
        Self {
            luma: [tables::DC_STEPS[luma], tables::AC_STEPS[base as usize]],
            second: [
                tables::DC_STEPS[second] * 2,
                (tables::AC_STEPS[second_rest] * 155 / 100).max(8),
            ],
            chroma: [
                tables::DC_STEPS[chroma].min(132),
                tables::AC_STEPS[chroma_rest],
            ],
        }
    }
}

pub type Block = [i32; 16];

/// The coefficients of the 16 blocks of brightness and the four of each colour.
#[derive(Default)]
pub struct Residual {
    pub luma: [Block; 16],
    pub chroma: [[Block; 4]; 2],
}

/// Leaves the traces of a macroblock that nothing is added to.
pub fn pass(has_second: bool, left: &mut Traces, above: &mut Traces) {
    for traces in [left, above] {
        *traces = Traces {
            second: traces.second && !has_second,
            ..Traces::default()
        };
    }
}

/// Reads what is added to a macroblock, if anything is.
pub fn read(
    bits: &mut Bits<'_>,
    chances: &[Kind; 4],
    quantizer: &Quantizer,
    has_second: bool,
    [left, above]: [&mut Traces; 2],
) -> Option<Box<Residual>> {
    let mut residual = Box::<Residual>::default();
    let mut holds_any = false;
    let mut kind = &chances[3];
    if has_second {
        let mut second = [0; 16];
        let context = usize::from(left.second) + usize::from(above.second);
        let holds = coefficients(bits, &chances[1], 0, context, quantizer.second, &mut second);
        (left.second, above.second) = (holds, holds);
        holds_any |= holds;
        for (block, first) in residual.luma.iter_mut().zip(second_order(&second)) {
            block[0] = first;
        }
        kind = &chances[0];
    }
    let first = usize::from(has_second);
    for (index, block) in residual.luma.iter_mut().enumerate() {
        let sides = [&mut left.luma[index / 4], &mut above.luma[index % 4]];
        holds_any |= traced(sides, |context| {
            coefficients(bits, kind, first, context, quantizer.luma, block)
        });
    }
    for (colour, blocks) in residual.chroma.iter_mut().enumerate() {
        for (index, block) in blocks.iter_mut().enumerate() {
            let sides = [
                &mut left.chroma[colour][index / 2],
                &mut above.chroma[colour][index % 2],
            ];
            holds_any |= traced(sides, |context| {
                coefficients(bits, &chances[2], 0, context, quantizer.chroma, block)
            });
        }
    }
    holds_any.then_some(residual)
}

/// Reads a block between its neighbours and leaves its own trace.
fn traced([left, above]: [&mut bool; 2], read: impl FnOnce(usize) -> bool) -> bool {
    let holds = read(usize::from(*left) + usize::from(*above));
    (*left, *above) = (holds, holds);
    holds
}

/// The chances of a kind of blocks, by band and by how large the coefficient before was.
type Kind = [[[u8; 11]; 3]; 8];

/// Reads a block from coefficient `first` on. Whether anything was written for it.
fn coefficients(
    bits: &mut Bits<'_>,
    kind: &Kind,
    first: usize,
    context: usize,
    steps: Steps,
    block: &mut Block,
) -> bool {
    let mut chances = &kind[tables::BANDS[first]][context];
    if !bits.bit(chances[0]) {
        return false;
    }
    let mut index = first;
    while index < 16 {
        if !bits.bit(chances[1]) {
            index += 1;
            chances = &kind[tables::BANDS[index]][0];
            continue;
        }
        let size = size(bits, chances);
        let value = if bits.flag() { -size } else { size };
        // Sixteen bits are kept, as in all decoders, so that no sum of a broken file overflows.
        block[tables::ZIGZAG[index]] = i32::from((value * steps[usize::from(index > 0)]) as i16);
        index += 1;
        chances = &kind[tables::BANDS[index]][if size > 1 { 2 } else { 1 }];
        if index < 16 && !bits.bit(chances[0]) {
            break;
        }
    }
    true
}

/// How large a coefficient is that is not zero.
fn size(bits: &mut Bits<'_>, chances: &[u8; 11]) -> i32 {
    if !bits.bit(chances[2]) {
        return 1;
    }
    if !bits.bit(chances[3]) {
        if !bits.bit(chances[4]) {
            return 2;
        }
        return 3 + i32::from(bits.bit(chances[5]));
    }
    if !bits.bit(chances[6]) {
        if !bits.bit(chances[7]) {
            return 5 + i32::from(bits.bit(159));
        }
        return 7 + 2 * i32::from(bits.bit(165)) + i32::from(bits.bit(145));
    }
    let high = usize::from(bits.bit(chances[8]));
    let class = 2 * high + usize::from(bits.bit(chances[9 + high]));
    let extra = tables::LARGE_BITS[class]
        .iter()
        .fold(0, |extra, chance| extra << 1 | i32::from(bits.bit(*chance)));
    3 + (8 << class) + extra
}

/// The first coefficients of the 16 blocks of brightness (14.3).
fn second_order(block: &Block) -> Block {
    let pass = |[a, b, c, d]: [i32; 4]| {
        let [outer, inner] = [a + d, b + c];
        let [outer_change, inner_change] = [a - d, b - c];
        [
            outer + inner,
            inner_change + outer_change,
            outer - inner,
            outer_change - inner_change,
        ]
    };
    by_columns_and_rows(block, pass).map(|sum| i32::from(((sum + 3) >> 3) as i16))
}

/// What a block adds to its pixels (14.4).
pub fn pixels(block: &Block) -> Block {
    let pass = |[a, b, c, d]: [i32; 4]| {
        let large = |part: i32| part + ((part * 20_091) >> 16);
        let small = |part: i32| (part * 35_468) >> 16;
        let [even, even_change] = [a + c, a - c];
        let [odd, odd_change] = [large(b) + small(d), small(b) - large(d)];
        [
            even + odd,
            even_change + odd_change,
            even_change - odd_change,
            even - odd,
        ]
    };
    by_columns_and_rows(block, pass).map(|sum| (sum + 4) >> 3)
}

/// Transforms the columns and then the rows, which is not the same as the other way round.
fn by_columns_and_rows(block: &Block, pass: impl Fn([i32; 4]) -> [i32; 4]) -> Block {
    let mut half = [0; 16];
    for column in 0..4 {
        let done = pass(core::array::from_fn(|row| block[row * 4 + column]));
        for (row, value) in done.into_iter().enumerate() {
            half[row * 4 + column] = i32::from(value as i16);
        }
    }
    let mut out = [0; 16];
    for row in 0..4 {
        let done = pass(core::array::from_fn(|column| half[row * 4 + column]));
        out[row * 4..][..4].copy_from_slice(&done);
    }
    out
}
