//! Smooths the seams between blocks (RFC 6386, 15).
use crate::{
    frame::{Frame, Plane},
    header::{Header, State},
    modes::{Macroblock, Mode},
};

/// How strongly the seams of a macroblock are smoothed.
struct Strength {
    /// Greatest step over the seam around a macroblock and over those within it.
    outer: i32,
    inner: i32,
    /// Greatest step beside a seam.
    beside: i32,
    /// A step beside a seam from which on it is no longer flat there.
    rough: i32,
}

impl Strength {
    /// None when a macroblock is left as it is.
    fn new(header: &Header, state: &State, macroblock: &Macroblock) -> Option<Self> {
        let segments = &state.segments;
        let mut level = segments
            .adjusted(&segments.filter, macroblock.segment, header.filter_level)
            .clamp(0, 63);
        if state.deltas.are_on {
            level += state.deltas.source[macroblock.source];
            level += match macroblock.mode {
                Mode::Whole(_) => 0,
                Mode::Blocks => state.deltas.mode[0],
                Mode::Still => state.deltas.mode[1],
                Mode::Moved => state.deltas.mode[2],
                Mode::Split => state.deltas.mode[3],
            };
            level = level.clamp(0, 63);
        }
        if level == 0 {
            return None;
        }
        let sharpness = header.sharpness;
        let mut beside = level >> (i32::from(sharpness > 0) + i32::from(sharpness > 4));
        if sharpness > 0 {
            beside = beside.min(9 - sharpness);
        }
        let beside = beside.max(1);
        let rough = match (header.is_key, level) {
            (_, ..15) => 0,
            (true, ..40) | (false, ..20) => 1,
            (true, _) | (false, ..40) => 2,
            (false, _) => 3,
        };
        Some(Self {
            outer: (level + 2) * 2 + beside,
            inner: level * 2 + beside,
            beside,
            rough,
        })
    }
}

/// Smooths a frame. `macroblocks` go along its rows.
pub fn smooth<'a>(
    frame: &mut Frame,
    header: &Header,
    state: &State,
    macroblocks: impl Iterator<Item = ([usize; 2], &'a Macroblock)>,
) {
    if header.filter_level == 0 {
        return;
    }
    for ([column, row], macroblock) in macroblocks {
        let Some(strength) = Strength::new(header, state, macroblock) else {
            continue;
        };
        let has_seams = !macroblock.is_bare || !macroblock.has_second_order();
        for (index, plane) in frame.planes.iter_mut().enumerate() {
            let side = if index == 0 { 16 } else { 8 };
            if index > 0 && header.simple_filter {
                break;
            }
            let start = row * side * plane.width + column * side;
            // Seams that go down are smoothed across them, and the other way round.
            for (along, over, is_edge) in
                [(plane.width, 1, column == 0), (1, plane.width, row == 0)]
            {
                for seam in (0..side).step_by(4) {
                    if if seam == 0 { is_edge } else { !has_seams } {
                        continue;
                    }
                    for pixel in 0..side {
                        let at = start + seam * over + pixel * along;
                        plane.smooth(at, over, &strength, seam == 0, header.simple_filter);
                    }
                }
            }
        }
    }
}

fn clamped(value: i32) -> i32 {
    value.clamp(-128, 127)
}

impl Plane {
    /// Smooths over a seam before the pixel `at`, with neighbours `over` apart.
    fn smooth(
        &mut self,
        at: usize,
        over: usize,
        strength: &Strength,
        is_outer: bool,
        is_simple: bool,
    ) {
        let read = |distance: usize| i32::from(self.pixels[distance]);
        let [p1, p0, q0, q1] = [at - 2 * over, at - over, at, at + over].map(read);
        let limit = if is_outer {
            strength.outer
        } else {
            strength.inner
        };
        if (p0 - q0).abs() * 2 + (p1 - q1).abs() / 2 > limit {
            return;
        }
        let step = 3 * (q0 - p0);
        if is_simple {
            self.shift_nearest(at, over, clamped(clamped(p1 - q1) + step));
            return;
        }
        let [p3, p2] = [at - 4 * over, at - 3 * over].map(read);
        let [q2, q3] = [at + 2 * over, at + 3 * over].map(read);
        let steps = [p3 - p2, p2 - p1, p1 - p0, q1 - q0, q2 - q1, q3 - q2];
        if steps.iter().any(|step| step.abs() > strength.beside) {
            return;
        }
        let is_rough = (p1 - p0).abs() > strength.rough || (q1 - q0).abs() > strength.rough;
        if is_rough {
            self.shift_nearest(at, over, clamped(clamped(p1 - q1) + step));
        } else if is_outer {
            let whole = clamped(clamped(p1 - q1) + step);
            for (distance, weight) in [27, 18, 9].into_iter().enumerate() {
                let shift = clamped((63 + whole * weight) >> 7);
                self.shift(at - (distance + 1) * over, shift);
                self.shift(at + distance * over, -shift);
            }
        } else {
            let shift = (self.shift_nearest(at, over, clamped(step)) + 1) >> 1;
            self.shift(at - 2 * over, shift);
            self.shift(at + over, -shift);
        }
    }

    /// Moves the two pixels at a seam towards each other. By how much the second is moved.
    fn shift_nearest(&mut self, at: usize, over: usize, whole: i32) -> i32 {
        let shift = clamped(whole + 4) >> 3;
        self.shift(at - over, clamped(whole + 3) >> 3);
        self.shift(at, -shift);
        shift
    }

    fn shift(&mut self, at: usize, by: i32) {
        self.pixels[at] = (i32::from(self.pixels[at]) + by).clamp(0, 255) as u8;
    }
}
