//! What pixels are likely to be, from those around them or from an earlier frame (RFC 6386, 12, 18).
use crate::{
    frame::{Frame, Plane},
    modes::{Intra, Macroblock, Mode, Vector},
    residual::{self, Block, Residual},
    tables,
};

/// What stands for pixels above and left of the frame.
const ABOVE: u8 = 127;
const LEFT: u8 = 129;

/// Draws a macroblock at a column and a row of them.
pub fn draw(
    frame: &mut Frame,
    source: Option<&Frame>,
    at: [usize; 2],
    macroblock: &Macroblock,
    residual: Option<&Residual>,
) {
    let [luma, chroma @ ..] = &mut frame.planes;
    let corner = at.map(|index| index * 16);
    let halved = at.map(|index| index * 8);
    match (macroblock.mode, source) {
        (Mode::Whole(mode), _) => luma.predict_whole(corner, 16, mode),
        (Mode::Blocks, _) => {
            let nothing = Residual::default();
            let added = &residual.unwrap_or(&nothing).luma;
            luma.predict_blocks(corner, &macroblock.blocks, added);
        }
        (Mode::Split, Some(source)) => {
            for (index, vector) in macroblock.vectors.iter().enumerate() {
                luma.predict_moved(&source.planes[0], block_at(corner, index, 4), 4, *vector);
            }
        }
        (_, Some(source)) => {
            luma.predict_moved(&source.planes[0], corner, 16, macroblock.vectors[0]);
        }
        (_, None) => {}
    }
    for (index, plane) in chroma.iter_mut().enumerate() {
        match source {
            None => plane.predict_whole(halved, 8, macroblock.chroma),
            Some(source) => {
                let source = &source.planes[index + 1];
                for part in 0..4 {
                    let vector = chroma_vector(macroblock, part);
                    plane.predict_moved(source, block_at(halved, part, 2), 4, vector);
                }
            }
        }
    }
    let Some(residual) = residual else {
        return;
    };
    if macroblock.mode != Mode::Blocks {
        for (index, block) in residual.luma.iter().enumerate() {
            luma.add(block_at(corner, index, 4), block);
        }
    }
    for (plane, blocks) in chroma.iter_mut().zip(&residual.chroma) {
        for (index, block) in blocks.iter().enumerate() {
            plane.add(block_at(halved, index, 2), block);
        }
    }
}

/// Where a block of a macroblock is that has so many of them in a row.
fn block_at([x, y]: [usize; 2], index: usize, across: usize) -> [usize; 2] {
    [x + index % across * 4, y + index / across * 4]
}

/// How far a quarter of the colours moves: as far as its four blocks of brightness on average.
/// Colours have half the pixels, so the same number stands for eighths of a pixel there.
fn chroma_vector(macroblock: &Macroblock, part: usize) -> Vector {
    let first = part / 2 * 8 + part % 2 * 2;
    core::array::from_fn(|axis| {
        let sum: i32 = [0, 1, 4, 5]
            .iter()
            .map(|block| macroblock.vectors[first + block][axis])
            .sum();
        (sum + if sum < 0 { -4 } else { 4 }) / 8
    })
}

impl Plane {
    /// The pixels above, from `x` on.
    fn above(&self, [x, y]: [usize; 2], out: &mut [u8]) {
        match y.checked_sub(1) {
            Some(y) => out.copy_from_slice(&self.pixels[y * self.width + x..][..out.len()]),
            None => out.fill(ABOVE),
        }
    }

    fn left(&self, [x, y]: [usize; 2], out: &mut [u8]) {
        for (row, out) in out.iter_mut().enumerate() {
            *out = match x.checked_sub(1) {
                Some(x) => self.pixels[(y + row) * self.width + x],
                None => LEFT,
            };
        }
    }

    fn corner(&self, [x, y]: [usize; 2]) -> u8 {
        match (x.checked_sub(1), y.checked_sub(1)) {
            (_, None) => ABOVE,
            (None, _) => LEFT,
            (Some(x), Some(y)) => self.pixels[y * self.width + x],
        }
    }

    fn rows(&mut self, [x, y]: [usize; 2], side: usize) -> impl Iterator<Item = &mut [u8]> {
        self.pixels
            .chunks_exact_mut(self.width)
            .skip(y)
            .take(side)
            .map(move |row| &mut row[x..x + side])
    }

    fn predict_whole(&mut self, at: [usize; 2], side: usize, mode: Intra) {
        let [mut above, mut left] = [[0; 16]; 2];
        let [above, left] = [&mut above[..side], &mut left[..side]];
        self.above(at, above);
        self.left(at, left);
        let corner = i32::from(self.corner(at));
        let mean = mean(above, left, at);
        for (row, left) in self.rows(at, side).zip(left) {
            match mode {
                Intra::Mean => row.fill(mean),
                Intra::Down => row.copy_from_slice(above),
                Intra::Across => row.fill(*left),
                Intra::Slope => slope(row, above, i32::from(*left) - corner),
            }
        }
    }

    /// Each block is predicted from those before it, so what is added goes in between.
    fn predict_blocks(&mut self, corner: [usize; 2], modes: &[u8; 16], added: &[Block; 16]) {
        let [x, y] = corner;
        // Blocks at the right edge look at the macroblock above and right, all four of them.
        let mut beyond = [0; 4];
        if y > 0 && x + 16 == self.width {
            beyond = [self.pixels[y * self.width - 1]; 4];
        } else {
            self.above([x + 16, y], &mut beyond);
        }
        for (index, (mode, added)) in modes.iter().zip(added).enumerate() {
            let at = block_at(corner, index, 4);
            let mut above = [0; 8];
            let mut left = [0; 4];
            if index % 4 == 3 {
                self.above(at, &mut above[..4]);
                above[4..].copy_from_slice(&beyond);
            } else {
                self.above(at, &mut above);
            }
            self.left(at, &mut left);
            let predicted = block(*mode, &above, &left, self.corner(at));
            for (row, predicted) in self.rows(at, 4).zip(predicted.as_chunks::<4>().0) {
                row.copy_from_slice(predicted);
            }
            self.add(at, added);
        }
    }

    fn predict_moved(&mut self, source: &Plane, at: [usize; 2], side: usize, vector: Vector) {
        let [down, across] = vector;
        let [x, y] = at.map(|start| start as i32);
        let [x, y] = [x + (across >> 3), y + (down >> 3)];
        if (across | down) & 7 == 0 {
            return self.copy_moved(source, at, side, [x, y]);
        }
        let taps = |part: i32| &tables::TAPS[(part & 7) as usize];
        // Rows from two above to three below, moved across, and then those moved down.
        let mut moved = [[0_u8; 16]; 21];
        for (row, moved) in moved.iter_mut().take(side + 5).enumerate() {
            let line = source.line(y + row as i32 - 2);
            for (column, moved) in moved[..side].iter_mut().enumerate() {
                let start = x + column as i32 - 2;
                *moved = weigh(taps(across), |tap| {
                    line[(start + tap as i32).clamp(0, line.len() as i32 - 1) as usize]
                });
            }
        }
        for (row, out) in self.rows(at, side).enumerate() {
            for (column, out) in out.iter_mut().enumerate() {
                *out = weigh(taps(down), |tap| moved[row + tap][column]);
            }
        }
    }

    /// What moved by whole pixels only is the same as it was, which saves weighing it.
    fn copy_moved(&mut self, source: &Plane, at: [usize; 2], side: usize, [x, y]: [i32; 2]) {
        for (row, out) in self.rows(at, side).enumerate() {
            let line = source.line(y + row as i32);
            let inside = usize::try_from(x).ok().and_then(|x| line.get(x..x + side));
            if let Some(inside) = inside {
                out.copy_from_slice(inside);
                continue;
            }
            for (column, out) in out.iter_mut().enumerate() {
                *out = line[(x + column as i32).clamp(0, line.len() as i32 - 1) as usize];
            }
        }
    }

    /// A row of pixels. Those beyond the frame are like the nearest in it.
    fn line(&self, y: i32) -> &[u8] {
        let y = y.clamp(0, self.height as i32 - 1) as usize;
        &self.pixels[y * self.width..][..self.width]
    }

    fn add(&mut self, at: [usize; 2], block: &Block) {
        if *block == [0; 16] {
            return;
        }
        let added = residual::pixels(block);
        for (row, added) in self.rows(at, 4).zip(added.as_chunks::<4>().0) {
            for (pixel, added) in row.iter_mut().zip(added) {
                *pixel = (i32::from(*pixel) + added).clamp(0, 255) as u8;
            }
        }
    }
}

fn weigh(taps: &[i32; 6], pixel: impl Fn(usize) -> u8) -> u8 {
    let sum: i32 = taps
        .iter()
        .enumerate()
        .map(|(tap, weight)| weight * i32::from(pixel(tap)))
        .sum();
    ((sum + 64) >> 7).clamp(0, 255) as u8
}

/// The mean of the sides that are within the frame.
fn mean(above: &[u8], left: &[u8], [x, y]: [usize; 2]) -> u8 {
    let sum = |pixels: &[u8]| pixels.iter().map(|pixel| u32::from(*pixel)).sum::<u32>();
    let side = above.len() as u32;
    let (sum, count) = match (y > 0, x > 0) {
        (true, true) => (sum(above) + sum(left), side * 2),
        (true, false) => (sum(above), side),
        (false, true) => (sum(left), side),
        (false, false) => return 128,
    };
    ((sum + count / 2) / count) as u8
}

fn slope(row: &mut [u8], above: &[u8], change: i32) {
    for (pixel, above) in row.iter_mut().zip(above) {
        *pixel = (i32::from(*above) + change).clamp(0, 255) as u8;
    }
}

/// Halfway between two pixels of the edge, told apart from the mean of three by a high bit.
const HALF: usize = 16;

/// Which mean of pixels of the edge each pixel of a block is, for the ways that go in a direction.
/// The edge starts below on the left, goes up to the corner and on to the right.
const DIRECTIONS: [[usize; 16]; 8] = [
    // Down.
    [6, 7, 8, 9, 6, 7, 8, 9, 6, 7, 8, 9, 6, 7, 8, 9],
    // Across.
    [4, 4, 4, 4, 3, 3, 3, 3, 2, 2, 2, 2, 1, 1, 1, 1],
    // Down to the left.
    [7, 8, 9, 10, 8, 9, 10, 11, 9, 10, 11, 12, 10, 11, 12, 13],
    // Down to the right.
    [5, 6, 7, 8, 4, 5, 6, 7, 3, 4, 5, 6, 2, 3, 4, 5],
    // Right of down.
    [
        HALF + 6,
        HALF + 7,
        HALF + 8,
        HALF + 9, //
        5,
        6,
        7,
        8, //
        4,
        HALF + 6,
        HALF + 7,
        HALF + 8, //
        3,
        5,
        6,
        7,
    ],
    // Left of down.
    [
        HALF + 7,
        HALF + 8,
        HALF + 9,
        HALF + 10, //
        7,
        8,
        9,
        10, //
        HALF + 8,
        HALF + 9,
        HALF + 10,
        11, //
        8,
        9,
        10,
        12,
    ],
    // Below across.
    [
        HALF + 5,
        5,
        6,
        7, //
        HALF + 4,
        4,
        HALF + 5,
        5, //
        HALF + 3,
        3,
        HALF + 4,
        4, //
        HALF + 2,
        2,
        HALF + 3,
        3,
    ],
    // Above across.
    [
        HALF + 4,
        3,
        HALF + 3,
        2, //
        HALF + 3,
        2,
        HALF + 2,
        1, //
        HALF + 2,
        1,
        0,
        0, //
        0,
        0,
        0,
        0,
    ],
];

fn block(mode: u8, above: &[u8; 8], left: &[u8; 4], corner: u8) -> [u8; 16] {
    let mut out = [0; 16];
    let Some(direction) = usize::from(mode).checked_sub(2) else {
        let mean = mean(&above[..4], left, [1; 2]);
        for (row, left) in out.as_chunks_mut::<4>().0.iter_mut().zip(left) {
            if mode == 0 {
                row.fill(mean);
            } else {
                slope(row, above, i32::from(*left) - i32::from(corner));
            }
        }
        return out;
    };
    let [.., last] = above;
    let mut edge = [u32::from(left[3]); 16];
    for (edge, pixel) in edge[2..].iter_mut().zip(left.iter().rev()) {
        *edge = u32::from(*pixel);
    }
    edge[6] = u32::from(corner);
    for (edge, pixel) in edge[7..].iter_mut().zip(above.iter().chain([last])) {
        *edge = u32::from(*pixel);
    }
    for (out, from) in out.iter_mut().zip(&DIRECTIONS[direction]) {
        *out = if let Some(half) = from.checked_sub(HALF) {
            (edge[half] + edge[half + 1] + 1) >> 1
        } else {
            (edge[*from] + 2 * edge[from + 1] + edge[from + 2] + 2) >> 2
        } as u8;
    }
    out
}
