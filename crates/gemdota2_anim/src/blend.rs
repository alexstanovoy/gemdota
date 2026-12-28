//! Integer pose drivers and blend coordinates. Float conversion is confined to import.
use crate::{Cycle, DecodeError, ParameterId, SequenceGraph, Source};
use heatel::anim::{self, BlendDimensions};

const ONE: u32 = 1 << 16;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Weight(u32);

impl Weight {
    pub const ZERO: Self = Self(0);
    pub const ONE: Self = Self(ONE);
    pub fn from_bits(bits: u32) -> Option<Self> {
        (bits <= ONE).then_some(Self(bits))
    }
    pub fn bits(self) -> u32 {
        self.0
    }
    pub(crate) fn import(value: f32) -> Result<Self, DecodeError> {
        if !(0.0..=1.0).contains(&value) {
            return Err(DecodeError::InvalidValue(format!(
                "invalid blend weight {value}"
            )));
        }
        Ok(Self((value * ONE as f32).round() as u32))
    }
    pub(crate) fn ratio(value: u64, total: u64) -> Self {
        if value >= total {
            return Self::ONE;
        }
        Self(((value << 16) / total) as u32)
    }
    pub(crate) fn product(self, other: Self) -> Self {
        Self(((u64::from(self.0) * u64::from(other.0)) >> 16) as u32)
    }
    pub fn complement(self) -> Self {
        Self(ONE - self.0)
    }
}

/// A signed Q16.16 value in the model parameter's own units.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PoseValue(pub i32);

impl PoseValue {
    pub(crate) fn import(x: f32) -> Result<Self, DecodeError> {
        let scaled = (f64::from(x) * 65536.0).round();
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&scaled) {
            return Err(DecodeError::InvalidValue(format!(
                "invalid pose scalar {x}"
            )));
        }
        Ok(Self(scaled as i32))
    }

    /// Signed travel and the effective turn limit in brads for the same disclosed step.
    pub fn turn(signed_brads: i32, limit_brads: u32) -> Option<Self> {
        if limit_brads == 0 {
            return None;
        }
        let ratio = (i64::from(signed_brads) << 16) / i64::from(limit_brads);
        Some(Self(ratio.clamp(-65536, 65536) as i32))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Parameter {
    pub name: String,
    pub start: PoseValue,
    pub end: PoseValue,
    pub period: Option<PoseValue>,
}

impl Parameter {
    pub(crate) fn read(p: &anim::PoseParameter) -> Result<Self, DecodeError> {
        let period = p
            .looping
            .then(|| PoseValue::import(p.loop_range))
            .transpose()?;
        if period.is_some_and(|v| v.0 <= 0) {
            return Err(DecodeError::InvalidValue(format!(
                "invalid period on {}",
                p.name
            )));
        }
        Ok(Self {
            name: p.name.clone(),
            start: PoseValue::import(p.start)?,
            end: PoseValue::import(p.end)?,
            period,
        })
    }
}

/// Zero is the neutral input. Bind a named driver once, then set it on disclosed changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoseInputs(Box<[PoseValue]>);

impl PoseInputs {
    pub fn reset(&mut self) {
        self.0.fill(PoseValue(0));
    }
    pub(crate) fn fits(&self, graph: &SequenceGraph) -> bool {
        self.0.len() == graph.parameters().len()
    }
    pub fn new(graph: &SequenceGraph) -> Self {
        Self(vec![PoseValue(0); graph.parameters().len()].into_boxed_slice())
    }
    pub fn set(&mut self, parameter: ParameterId, value: PoseValue) -> Option<()> {
        *self.0.get_mut(parameter.index())? = value;
        Some(())
    }
    pub fn get(&self, parameter: ParameterId) -> Option<PoseValue> {
        self.0.get(parameter.index()).copied()
    }
    pub fn values(&self) -> &[PoseValue] {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisDriver {
    Parameter(ParameterId),
    Fixed(PoseValue),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Axis {
    pub driver: AxisDriver,
    pub keys: Box<[PoseValue]>,
    period: Option<PoseValue>,
}

#[derive(Clone, Copy, Default)]
struct Pair {
    low: usize,
    high: usize,
    weight: Weight,
}

impl Axis {
    pub fn parameter(&self) -> Option<ParameterId> {
        match self.driver {
            AxisDriver::Parameter(id) => Some(id),
            AxisDriver::Fixed(_) => None,
        }
    }

    fn read(
        grid: &anim::BlendGrid,
        axis: usize,
        parameters: &[Parameter],
    ) -> Result<Self, DecodeError> {
        let (driver, period, label) = if let Some(fixed) = grid.fixed_blend_weights {
            (
                AxisDriver::Fixed(PoseValue::import(fixed[axis])?),
                None,
                "fixed blend axis",
            )
        } else {
            let parameter = grid.pose_parameters[axis]
                .ok_or(DecodeError::InvalidFormat("missing blend parameter"))?;
            let info = parameters
                .get(parameter)
                .ok_or(DecodeError::InvalidFormat("invalid blend parameter"))?;
            (
                AxisDriver::Parameter(ParameterId(parameter)),
                info.period,
                info.name.as_str(),
            )
        };
        let size = grid.size[axis];
        let raw = &grid.pose_keys[axis];
        let stride = if axis == 1 && raw.len() != size {
            grid.size[0]
        } else {
            1
        };
        let keys = (0..size)
            .map(|i| {
                PoseValue::import(
                    *raw.get(i * stride)
                        .ok_or(DecodeError::InvalidFormat("missing grid coordinate"))?,
                )
            })
            .collect::<Result<Box<[_]>, DecodeError>>()?;
        let direction = keys[0].cmp(&keys[size - 1]);
        if keys
            .windows(2)
            .any(|w| w[0] == w[1] || w[0].cmp(&w[1]) != direction)
        {
            return Err(DecodeError::InvalidValue(format!(
                "non-monotone keys for {label}"
            )));
        }
        Ok(Self {
            driver,
            keys,
            period,
        })
    }

    fn bracket(&self, value: PoseValue) -> Pair {
        let first = self.keys[0];
        let last = self.keys.len() - 1;
        let sign = if first > self.keys[last] { -1 } else { 1 };
        let position = |x: PoseValue| sign * (i64::from(x.0) - i64::from(first.0));
        let mut x = position(value);
        if let Some(period) = self.period {
            let period = i64::from(period.0);
            x = x.rem_euclid(period);
            let end = position(self.keys[last]);
            if x > end {
                return Pair {
                    low: last,
                    high: 0,
                    weight: Weight::ratio((x - end) as u64, (period - end) as u64),
                };
            }
        }
        if x <= 0 {
            return Pair::default();
        }
        let high = self.keys.partition_point(|&key| position(key) < x);
        if high > last {
            return Pair {
                low: last,
                high: last,
                weight: Weight::ZERO,
            };
        }
        let low = high - 1;
        let a = position(self.keys[low]);
        let b = position(self.keys[high]);
        Pair {
            low,
            high,
            weight: Weight::ratio((x - a) as u64, (b - a) as u64),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct BlendGrid {
    pub dimensions: BlendDimensions,
    pub axes: [Option<Axis>; 2],
    cells: Box<[Source]>,
    width: usize,
}

/// Up to four nonzero corners in row-major order, weights summing to exactly 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub source: Source,
    pub weight: Weight,
}

impl BlendGrid {
    pub(crate) fn read(
        grid: &anim::BlendGrid,
        cells: Box<[Source]>,
        parameters: &[Parameter],
    ) -> Result<Self, DecodeError> {
        let mut axes = [None, None];
        let [width, height] = grid.size;
        if grid.cycle_pose || grid.realtime || grid.calculate_pose_parameters {
            return Err(DecodeError::InvalidFormat("unsupported grid driver"));
        }
        if grid.dimensions == BlendDimensions::Single {
            if cells.len() > 1 {
                return Err(DecodeError::InvalidFormat(
                    "multiple references in a single cell",
                ));
            }
        } else {
            if width == 0 || height == 0 || width.checked_mul(height) != Some(cells.len()) {
                return Err(DecodeError::InvalidFormat(
                    "grid size differs from reference count",
                ));
            }
            axes[0] = Some(Axis::read(grid, 0, parameters)?);
            if grid.dimensions != BlendDimensions::One {
                axes[1] = Some(Axis::read(grid, 1, parameters)?);
            } else if height != 1 {
                return Err(DecodeError::InvalidFormat(
                    "more than one row in a linear blend",
                ));
            }
        }
        Ok(Self {
            dimensions: grid.dimensions,
            axes,
            cells,
            width,
        })
    }

    pub fn cells(&self) -> &[Source] {
        &self.cells
    }

    pub fn samples(&self, pose: &PoseInputs) -> impl Iterator<Item = Sample> + '_ {
        let axis = |i: usize| {
            self.axes[i]
                .as_ref()
                .map(|a| {
                    let value = match a.driver {
                        AxisDriver::Parameter(id) => pose.get(id).unwrap_or_default(),
                        AxisDriver::Fixed(value) => value,
                    };
                    a.bracket(value)
                })
                .unwrap_or_default()
        };
        let x = axis(0);
        let y = axis(1);
        let indices = [
            x.low + y.low * self.width,
            x.high + y.low * self.width,
            x.low + y.high * self.width,
            x.high + y.high * self.width,
        ];
        let w = weights(self.dimensions, x, y);
        indices.into_iter().zip(w).filter_map(|(cell, weight)| {
            if weight == Weight::ZERO {
                return None;
            }
            Some(Sample {
                source: *self.cells.get(cell)?,
                weight,
            })
        })
    }
}

fn weights(dimensions: BlendDimensions, column: Pair, row: Pair) -> [Weight; 4] {
    let (x, y) = (column.weight, row.weight);
    // Alternate diagonals so every quadrant in a directional grid meets at the center.
    let xy = match dimensions {
        BlendDimensions::Triangular if (column.low + row.low) % 2 == 1 => {
            Weight((x.0 + y.0).saturating_sub(ONE))
        }
        BlendDimensions::Triangular => x.min(y),
        _ => x.product(y),
    };
    [
        Weight(ONE + xy.0 - x.0 - y.0),
        Weight(x.0 - xy.0),
        Weight(y.0 - xy.0),
        xy,
    ]
}

/// Four authored envelope keys. Equal endpoints mean an unconditional layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Envelope(pub [PoseValue; 4]);

impl Envelope {
    pub fn sample(self, parent: Cycle, driver: Option<PoseValue>) -> (Weight, Cycle) {
        let [a, b, c, d] = self.0.map(|p| i64::from(p.0) << 16);
        if a == d {
            return (Weight::ONE, parent);
        }
        let x = driver.map_or(parent.bits() as i64, |p| i64::from(p.0) << 16);
        if x < a || x > d {
            return (Weight::ZERO, parent);
        }
        let weight = if x < b {
            Weight::ratio((x - a) as u64, (b - a) as u64)
        } else if x > c {
            Weight::ratio((d - x) as u64, (d - c) as u64)
        } else {
            Weight::ONE
        };
        let cycle = if driver.is_some() {
            parent
        } else {
            Cycle((((x - a) as u128) << 32).div_euclid((d - a) as u128) as u64)
        };
        (weight, cycle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decreasing_keys_and_wrapped_seams_keep_their_authored_order() {
        let axis = Axis {
            driver: AxisDriver::Parameter(ParameterId(0)),
            keys: Box::new([PoseValue(65536), PoseValue(0)]),
            period: Some(PoseValue(131072)),
        };
        let forward = axis.bracket(PoseValue(16384));
        assert_eq!(
            (forward.low, forward.high, forward.weight.bits()),
            (0, 1, 49152)
        );
        let seam = axis.bracket(PoseValue(-32768));
        assert_eq!((seam.low, seam.high, seam.weight.bits()), (1, 0, 32768));
    }

    #[test]
    fn fixed_blend_driver_interpolates_axis_coordinate_across_pose_keys() {
        let raw = anim::BlendGrid {
            dimensions: BlendDimensions::One,
            size: [2, 1],
            pose_parameters: [None, None],
            pose_keys: [vec![0.0, 1.0], vec![0.0, 0.0]],
            references: vec![Some(0), Some(1)],
            calculate_pose_parameters: false,
            fixed_blend_weights: Some([0.5, 0.0]),
            cycle_pose_parameter: None,
            cycle_pose: false,
            realtime: false,
        };
        let cells = Box::new([
            Source::Clip(crate::ClipId(0)),
            Source::Clip(crate::ClipId(1)),
        ]);
        let grid = BlendGrid::read(&raw, cells, &[]).expect("fixed 1D grid");
        assert_eq!(
            grid.axes[0].as_ref().unwrap().driver,
            AxisDriver::Fixed(PoseValue(32768))
        );
        let pose = PoseInputs(Box::new([]));
        let samples: Vec<_> = grid.samples(&pose).collect();
        assert_eq!(
            samples,
            vec![
                Sample {
                    source: Source::Clip(crate::ClipId(0)),
                    weight: Weight(32768),
                },
                Sample {
                    source: Source::Clip(crate::ClipId(1)),
                    weight: Weight(32768),
                },
            ]
        );
    }

    #[test]
    fn automatic_layer_remaps_only_cycle_driven_time() {
        let envelope = Envelope([
            PoseValue(16384),
            PoseValue(32768),
            PoseValue(32768),
            PoseValue(49152),
        ]);
        let parent = Cycle::fraction(3 << 29);
        let (weight, time) = envelope.sample(parent, None);
        assert_eq!(weight.bits(), 32768);
        assert_eq!(time.bits(), 1 << 30);
        assert_eq!(
            envelope.sample(parent, Some(PoseValue(32768))),
            (Weight::ONE, parent)
        );
        assert_eq!(envelope.sample(Cycle::END, None).0, Weight::ZERO);
    }
}
