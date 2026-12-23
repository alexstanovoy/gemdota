//! How high the ground of a map is, from `maps/<map>.vhcg`, which build 7029 stands its units by.
//! The file keeps the ground apart from the water over it, so who wades through a river stands on
//! its bed while what is marked around them lies on the water.
use super::{Install, fields::fixed};
use crate::{Error, Result};
use gemdota2_assets::{
    HeightField, MAX_HEIGHTFIELD_SIDE, dota_7029_constants::CAMERA_VALID_GROUND_MIN_Q16,
};

const MAGIC: [u8; 4] = *b"vhcg";
const VERSION: u32 = 1;
/// The height of its ground, that of its water, and whether [`GroundGrid::slopes`] has it.
const CELL_BYTES: usize = 9;
/// The most cells a side may have. Those of build 7029 have fewer than a thousand.
const MAX_SIDE: usize = 4096;
/// Where there is no ground.
const HOLE: i32 = i32::MIN;

/// Square cells, each flat or with heights of its own at every node of a finer grid.
struct GroundGrid {
    columns: usize,
    rows: usize,
    /// Whole units from a node to the next, and where the first one lies.
    step: i32,
    origin: [i32; 2],
    /// Nodes along the side of a cell, both corners included.
    side: usize,
    cells: Vec<Cell>,
    /// Over each cell, no lower than its ground unless that is sloped.
    water: Vec<i32>,
    slopes: Vec<i32>,
}

#[derive(Clone, Copy)]
enum Cell {
    Flat(i32),
    /// Where its heights start in [`GroundGrid::slopes`].
    Sloped(usize),
}

/// The ground under `source_bounds` of a map, moved by `sim_offset` to where the match has it.
/// None for a map without such a file, which no match is played on.
pub(super) fn cook_heightfield(
    install: &Install,
    map: &str,
    source_bounds: [i32; 4],
    sim_offset: [i32; 2],
) -> Result<Option<HeightField>> {
    let path = format!("maps/{map}.vhcg");
    if !install.contains(&path) {
        return Ok(None);
    }
    let ground = GroundGrid::read(&install.read(&path)?).map_err(|source| Error::Import {
        path,
        source: Box::new(source),
    })?;
    ground.under(source_bounds, sim_offset)
}

impl GroundGrid {
    fn read(bytes: &[u8]) -> Result<Self> {
        let invalid = Error::Invalid("ground heights");
        let (header, _) = bytes.split_at_checked(36).ok_or(invalid)?;
        let word = |at: usize| [0, 1, 2, 3].map(|byte| header[4 * at + byte]);
        let count = |at: usize| u32::from_le_bytes(word(at)) as usize;
        let whole = |at: usize| fixed(f32::from_le_bytes(word(at)), 0);
        let [columns, rows, side] = [count(3), count(4), count(5)];
        let cell = whole(6)?;
        let gaps = i32::try_from(side.saturating_sub(1)).unwrap_or(0);
        let is_known = word(0) == MAGIC && count(1) == VERSION as usize;
        let is_bounded = [columns, rows].iter().all(|n| (1..=MAX_SIDE).contains(n));
        if !is_known || !is_bounded || !(1..=64).contains(&gaps) || cell < gaps || cell % gaps != 0
        {
            return Err(Error::Invalid("header of ground heights"));
        }
        let body = bytes.get(count(2)..);
        let (cells, slopes) = body
            .and_then(|body| body.split_at_checked(columns * rows * CELL_BYTES))
            .ok_or(Error::Invalid("cells of ground heights"))?;
        let mut sloped = 0;
        let cells = cells.as_chunks::<CELL_BYTES>().0;
        let water = cells
            .iter()
            .map(|&[_, _, _, _, a, b, c, d, _]| height([a, b, c, d]));
        let water = water.collect::<Result<_>>()?;
        let cells: Vec<_> = cells
            .iter()
            .map(|&[a, b, c, d, .., is_sloped]| {
                if is_sloped == 0 {
                    return Ok(Cell::Flat(height([a, b, c, d])?));
                }
                sloped += 1;
                Ok(Cell::Sloped((sloped - 1) * side * side))
            })
            .collect::<Result<_>>()?;
        let slopes = slopes.as_chunks::<4>();
        if !slopes.1.is_empty() || slopes.0.len() != sloped * side * side {
            return Err(Error::Invalid("slopes of ground heights"));
        }
        let slopes = slopes.0.iter().map(|&bytes| height(bytes));
        Ok(Self {
            columns,
            rows,
            step: cell / gaps,
            origin: [whole(7)?, whole(8)?],
            side,
            cells,
            water,
            slopes: slopes.collect::<Result<_>>()?,
        })
    }

    /// The height of the ground at a node, counted from the first one, and that of the water over
    /// the cell it is in.
    fn node(&self, [x, y]: [i64; 2]) -> (i32, i32) {
        let gaps = self.side - 1;
        let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
            return (HOLE, HOLE);
        };
        let (column, row) = (x / gaps, y / gaps);
        if column >= self.columns || row >= self.rows {
            return (HOLE, HOLE);
        }
        let cell = row * self.columns + column;
        let water = self.water[cell];
        match self.cells[cell] {
            Cell::Flat(ground) => (ground, if water > ground { water } else { HOLE }),
            Cell::Sloped(at) => (self.slopes[at + y % gaps * self.side + x % gaps], water),
        }
    }

    fn under(
        &self,
        [min_x, min_y, width, height]: [i32; 4],
        sim_offset: [i32; 2],
    ) -> Result<Option<HeightField>> {
        let cell_q16 = self.step.checked_mul(1 << 16);
        let cell_q16 = cell_q16.ok_or(Error::Limit("distance between ground heights"))?;
        // Before a node is looked at: the bounds come from a file as well.
        let size = [self.nodes_along(width)?, self.nodes_along(height)?];
        let step = i64::from(self.step);
        let origin = self.origin.map(i64::from);
        let first = [(min_x, 0), (min_y, 1)]
            .map(|(min, axis)| (i64::from(min) - origin[axis]).div_euclid(step));
        let nodes = (0..size[1]).flat_map(|y| (0..size[0]).map(move |x| [x, y].map(i64::from)));
        let (heights, water): (Vec<_>, Vec<_>) = nodes
            .map(|[x, y]| self.node([first[0] + x, first[1] + y]))
            .unzip();
        if heights.iter().all(|&height| height == HOLE) {
            return Ok(None);
        }
        let place = |axis: usize| {
            let at = first[axis] * step + origin[axis] + i64::from(sim_offset[axis]);
            i32::try_from(at).map_err(|_| Error::Limit("place of ground heights"))
        };
        let field = HeightField {
            min_xy: [place(0)?, place(1)?],
            cell_q16,
            size,
            heights,
            water,
        };
        field.validate()?;
        Ok(Some(field))
    }

    /// How many nodes lie along `length` units.
    fn nodes_along(&self, length: i32) -> Result<u32> {
        let nodes = (length.max(0) / self.step).checked_add(1);
        nodes
            .and_then(|nodes| u32::try_from(nodes).ok())
            .filter(|&nodes| nodes <= MAX_HEIGHTFIELD_SIDE)
            .ok_or(Error::Limit("extent of ground heights"))
    }
}

/// A height of the file, or a hole where the camera of the game finds no ground either.
fn height(bytes: [u8; 4]) -> Result<i32> {
    let height = fixed(f32::from_le_bytes(bytes), 16)?;
    Ok(if height > CAMERA_VALID_GROUND_MIN_Q16 {
        height
    } else {
        HOLE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: f32 = -16384.0;

    /// Cells of 128 units from -256 on, given as their ground, their water and their slope.
    fn file(columns: u32, rows: u32, cells: &[(f32, f32, Option<[f32; 25]>)]) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        for word in [VERSION, 36, columns, rows, 5] {
            bytes.extend(word.to_le_bytes());
        }
        for place in [128.0_f32, -256.0, -256.0] {
            bytes.extend(place.to_le_bytes());
        }
        for (ground, water, slope) in cells {
            bytes.extend(ground.to_le_bytes());
            bytes.extend(water.to_le_bytes());
            bytes.push(u8::from(slope.is_some()));
        }
        for height in cells.iter().filter_map(|cell| cell.2).flatten() {
            bytes.extend(height.to_le_bytes());
        }
        bytes
    }

    fn cooked(bytes: &[u8], width: i32) -> HeightField {
        let ground = GroundGrid::read(bytes).unwrap();
        let field = ground.under([-256, -256, width, 32], [9216, 9216]);
        field.unwrap().unwrap()
    }

    /// The lowest row of nodes, in whole units.
    fn row(field: &HeightField) -> Vec<i32> {
        let row = &field.heights[..field.size[0] as usize];
        row.iter().map(|height| height >> 16).collect()
    }

    #[test]
    fn a_river_is_as_high_as_its_bed_and_not_as_its_water() {
        let field = cooked(&file(1, 1, &[(0.0, 16.0, None)]), 96);
        assert_eq!(field.heights, [0; 8]);
        assert_eq!(field.water, [16 << 16; 8]);
        assert_eq!((field.min_xy, field.size), ([8960, 8960], [4, 2]));
        assert_eq!(field.cell_q16, 32 << 16);
    }

    #[test]
    fn a_slope_keeps_every_node_and_meets_the_flat_cell_beside_it() {
        let slope = std::array::from_fn(|node| (node % 5) as f32 * 32.0);
        let cells = [(EMPTY, EMPTY, Some(slope)), (128.0, EMPTY, None)];
        let field = cooked(&file(2, 1, &cells), 224);
        assert_eq!(row(&field), [0, 32, 64, 96, 128, 128, 128, 128]);
        assert_eq!(field.water, [HOLE; 16]);
    }

    #[test]
    fn water_reaches_over_the_slope_of_its_shore_and_not_over_dry_land() {
        let shore = std::array::from_fn(|node| (node % 5) as f32 * 32.0);
        let cells = [
            (0.0, 144.0, None),
            (EMPTY, 144.0, Some(shore)),
            (128.0, 128.0, None),
        ];
        let field = cooked(&file(3, 1, &cells), 352);
        let water = [[144 << 16; 8].as_slice(), &[HOLE; 4]].concat();
        assert_eq!(field.water[..12], water);
    }

    #[test]
    fn a_hole_stays_a_hole_beside_the_ground_around_it() {
        let cells = [
            (128.0, EMPTY, None),
            (EMPTY, EMPTY, None),
            (256.0, EMPTY, None),
        ];
        let field = cooked(&file(3, 1, &cells), 352);
        let hole = HOLE >> 16;
        assert_eq!(row(&field), [[128; 4], [hole; 4], [256; 4]].concat());
    }

    /// One flat cell with a node every `step` units.
    fn ground(step: i32) -> GroundGrid {
        GroundGrid {
            columns: 1,
            rows: 1,
            step,
            origin: [0, 0],
            side: 2,
            cells: vec![Cell::Flat(0)],
            water: vec![HOLE],
            slopes: Vec::new(),
        }
    }

    fn refusal(ground: &GroundGrid, bounds: [i32; 4]) -> String {
        ground.under(bounds, [0, 0]).unwrap_err().to_string()
    }

    #[test]
    fn a_width_whose_nodes_cannot_be_counted_is_refused() {
        let refused = refusal(&ground(1), [0, 0, i32::MAX, 1]);
        assert_eq!(refused, "exceeded extent of ground heights limit");
    }

    #[test]
    fn bounds_with_more_nodes_than_a_field_may_have_are_refused_before_any_is_read() {
        // To collect the nodes of these would take 32 exbibytes.
        let refused = refusal(&ground(1), [0, 0, i32::MAX - 1, i32::MAX - 1]);
        assert_eq!(refused, "exceeded extent of ground heights limit");
        let widest = MAX_HEIGHTFIELD_SIDE as i32 - 1;
        let refused = refusal(&ground(1), [0, 0, 1, widest + 1]);
        assert_eq!(refused, "exceeded extent of ground heights limit");
        let field = ground(1).under([0, 0, widest, 1], [0, 0]).unwrap().unwrap();
        assert_eq!(field.size, [MAX_HEIGHTFIELD_SIDE, 2]);
    }

    #[test]
    fn nodes_too_far_apart_for_a_field_are_refused() {
        // Shifted out of its 32 bits, this distance would pass for one unit.
        let refused = refusal(&ground(65_537), [0, 0, 65_537, 65_537]);
        assert_eq!(refused, "exceeded distance between ground heights limit");
        let farthest = 32_767;
        let field = ground(farthest).under([0, 0, farthest, farthest], [0, 0]);
        assert_eq!(field.unwrap().unwrap().cell_q16, farthest << 16);
    }

    #[test]
    fn a_field_whose_place_is_out_of_range_is_refused() {
        let field = ground(1).under([0, 0, 1, 1], [i32::MAX, 0]);
        assert_eq!(field.unwrap().unwrap().min_xy, [i32::MAX, 0]);
        let mut far = ground(1);
        far.origin = [1, 0];
        let refused = far.under([1, 0, 1, 1], [i32::MAX, 0]).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "exceeded place of ground heights limit"
        );
    }

    #[test]
    fn a_file_cut_short_or_of_another_kind_is_refused() {
        let whole = file(1, 1, &[(EMPTY, EMPTY, Some([0.0; 25]))]);
        for length in 0..whole.len() {
            assert!(GroundGrid::read(&whole[..length]).is_err(), "{length}");
        }
        for (at, value) in [(0, b'x'), (4, 2), (12, 0), (20, 1)] {
            let mut other = whole.clone();
            other[at] = value;
            assert!(GroundGrid::read(&other).is_err(), "byte {at}");
        }
        assert!(GroundGrid::read(&whole).is_ok());
    }
}
