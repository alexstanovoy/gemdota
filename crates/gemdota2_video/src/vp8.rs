//! Puts the frames of a VP8 stream together.
use crate::{
    Error, Frame,
    bits::Bits,
    filter,
    header::{self, Header, State, Update},
    modes::{self, Around, Macroblock},
    predict,
    residual::{self, Quantizer, Traces},
};
use std::sync::Arc;

/// Decodes frames one after another.
#[derive(Default)]
pub struct Decoder {
    state: State,
    size: Option<[usize; 2]>,
    /// Those of the last frame, with a row above and a column left of them that stay as they are.
    macroblocks: Vec<Macroblock>,
    /// The last, the golden and the alternative frame.
    kept: Option<[Arc<Frame>; 3]>,
    shown: Option<Arc<Frame>>,
}

impl Decoder {
    /// Decodes a frame and tells whether it is meant to be seen. After an error only a frame that needs
    /// no other one is of use.
    pub fn decode(&mut self, bytes: &[u8]) -> Result<bool, Error> {
        let start = header::preamble(bytes)?;
        let mut bits = Bits::new(start.first);
        if !start.is_key && self.kept.is_none() {
            return Err(Error::Frame("no frame before it"));
        }
        let header = Header::read(&start, &mut bits, &mut self.state);
        let mut frame = self.canvas(&header)?;
        let mut partitions = split(start.rest, header.partitions)?;
        self.draw(&mut frame, &header, &mut bits, &mut partitions);
        let grid = grid(frame.size);
        let known = self.macroblocks.chunks_exact(grid[0] + 1).skip(1);
        let placed = known.enumerate().flat_map(|(row, line)| {
            let line = line[1..].iter().enumerate();
            line.map(move |(column, macroblock)| ([column, row], macroblock))
        });
        filter::smooth(&mut frame, &header, &self.state, placed);
        let is_shown = header.is_shown;
        self.keep(Arc::new(frame), header);
        Ok(is_shown)
    }

    /// The last frame that is meant to be seen.
    #[must_use]
    pub fn shown(&self) -> Option<&Frame> {
        self.shown.as_deref()
    }

    /// An empty frame, and macroblocks to go with it.
    fn canvas(&mut self, header: &Header) -> Result<Frame, Error> {
        let size = header.size.or(self.size).ok_or(Error::Frame("no size"))?;
        if self.size.is_some_and(|known| known != size) {
            return Err(Error::Frame("another size than those before it"));
        }
        self.size = Some(size);
        if header.is_key {
            let [across, down] = grid(size);
            self.macroblocks.clear();
            self.macroblocks
                .resize((across + 1) * (down + 1), Macroblock::default());
        }
        Ok(Frame::new(size))
    }

    fn draw(
        &mut self,
        frame: &mut Frame,
        header: &Header,
        bits: &mut Bits<'_>,
        partitions: &mut [Bits<'_>],
    ) {
        let state = &self.state;
        let [across, down] = grid(frame.size);
        let quantizers: [Quantizer; 4] =
            core::array::from_fn(|segment| Quantizer::new(header, &state.segments, segment as u8));
        let mut above_traces = vec![Traces::default(); across];
        for row in 0..down {
            let packed = &mut partitions[row % header.partitions];
            let mut left_traces = Traces::default();
            for (column, above_traces) in above_traces.iter_mut().enumerate() {
                let index = (row + 1) * (across + 1) + column + 1;
                let (known, coming) = self.macroblocks.split_at_mut(index);
                let around = Around {
                    left: &known[index - 1],
                    above: &known[index - across - 1],
                    corner: &known[index - across - 2],
                    reach: [[row, down], [column, across]]
                        .map(|[at, count]| [-(at as i32 + 1) * 128, (count - at) as i32 * 128]),
                };
                let mut block = modes::read(bits, header, state, &around, coming[0].segment);
                let has_second = block.has_second_order();
                let added = if block.is_bare {
                    residual::pass(has_second, &mut left_traces, above_traces);
                    None
                } else {
                    residual::read(
                        packed,
                        &state.chances.coefficients,
                        &quantizers[usize::from(block.segment)],
                        has_second,
                        [&mut left_traces, above_traces],
                    )
                };
                block.is_bare = added.is_none();
                let source = block.source.checked_sub(1);
                let source = source
                    .zip(self.kept.as_ref())
                    .map(|(index, kept)| &*kept[index]);
                predict::draw(frame, source, [column, row], &block, added.as_deref());
                coming[0] = block;
            }
        }
    }

    /// Takes a frame in among those that later ones are predicted from.
    fn keep(&mut self, frame: Arc<Frame>, header: Header) {
        if header.is_shown {
            self.shown = Some(Arc::clone(&frame));
        }
        let [last, golden, alternative] = self.kept.get_or_insert_with(|| {
            // Only a frame that replaces all of them comes first.
            [&frame, &frame, &frame].map(Arc::clone)
        });
        // Copies are made in this order, so a golden frame may come from the new alternative one.
        *alternative = Arc::clone(match header.alternative {
            Update::Keep => alternative,
            Update::New => &frame,
            Update::Last => last,
            Update::Other => golden,
        });
        *golden = Arc::clone(match header.golden {
            Update::Keep => golden,
            Update::New => &frame,
            Update::Last => last,
            Update::Other => alternative,
        });
        if header.updates_last {
            *last = frame;
        }
        if let Some(chances) = header.restored {
            self.state.chances = *chances;
        }
    }
}

/// How many macroblocks a frame has across and down.
fn grid(size: [usize; 2]) -> [usize; 2] {
    size.map(|side| side.div_ceil(16))
}

/// The packed coefficients of every first, second and further row of macroblocks.
fn split(bytes: &[u8], count: usize) -> Result<Vec<Bits<'_>>, Error> {
    const CUT: Error = Error::Frame("a partition that is cut");
    let (sizes, mut rest) = bytes.split_at_checked(3 * (count - 1)).ok_or(CUT)?;
    let mut partitions = Vec::with_capacity(count);
    for size in sizes.as_chunks::<3>().0 {
        let [a, b, c] = *size;
        let size = u32::from_le_bytes([a, b, c, 0]) as usize;
        let (partition, after) = rest.split_at_checked(size).ok_or(CUT)?;
        partitions.push(Bits::new(partition));
        rest = after;
    }
    partitions.push(Bits::new(rest));
    Ok(partitions)
}
