//! Scatter-free, per-vertex accumulation of flex targets before bone skinning.
//! Mesh deltas use the assets lane's Source-space order and concatenated indices.
use super::Error;
use crate::{PoseValue, face::FacePose};

/// A single sparse contribution from one target of the cooked mesh.
#[derive(Clone, Copy, Debug)]
pub struct Contribution {
    pub vertex: u32,
    pub flex: u16,
    pub position: [i32; 3],
    pub normal: [f32; 3],
}

/// Q16.16 position (inches) and normal changes. Row four is padding.
pub type MorphDelta = [[i32; 4]; 2];

pub struct MorphPage {
    vertices: u32,
    flexes: u32,
    words: Vec<u32>,
}

impl MorphPage {
    /// Transpose the sparse targets once. All descriptions for one vertex are
    /// visited by one invocation in file order, without atomic sums.
    pub fn new(
        vertices: u32,
        flexes: u32,
        contributions: impl IntoIterator<Item = Contribution>,
    ) -> Result<Self, Error> {
        if vertices == 0 || flexes == 0 {
            return Err(Error::Empty);
        }
        if vertices > 1 << 22 || flexes > 512 {
            return Err(Error::Capacity);
        }
        let mut offsets = vec![0u32; vertices as usize + 1];
        let mut records = Vec::new();
        for row in contributions {
            if row.vertex >= vertices || u32::from(row.flex) >= flexes {
                return Err(Error::Range);
            }
            if records.len() >= (super::PAGE_WORDS - offsets.len()) / 7 {
                return Err(Error::Capacity);
            }
            let [a, b, c] = row.normal.map(PoseValue::import);
            let [a, b, c] = [a, b, c].map(|v| v.map_err(|_| Error::Range));
            records.push((
                row.vertex,
                [
                    u32::from(row.flex),
                    row.position[0] as u32,
                    row.position[1] as u32,
                    row.position[2] as u32,
                    a?.0 as u32,
                    b?.0 as u32,
                    c?.0 as u32,
                ],
            ));
            offsets[row.vertex as usize + 1] += 7;
        }
        offsets[0] = vertices + 1;
        for i in 1..offsets.len() {
            offsets[i] += offsets[i - 1]
        }
        let mut words = vec![0; offsets[vertices as usize] as usize];
        words[..offsets.len()].copy_from_slice(&offsets);
        for (vertex, record) in records {
            let offset = &mut offsets[vertex as usize];
            words[*offset as usize..*offset as usize + 7].copy_from_slice(&record);
            *offset += 7;
        }
        Ok(Self {
            vertices,
            flexes,
            words,
        })
    }

    pub fn assets(&self) -> &[u32] {
        &self.words
    }
    pub fn vertices(&self) -> u32 {
        self.vertices
    }
    pub fn flexes(&self) -> u32 {
        self.flexes
    }

    /// One contiguous block per actor, in model description order.
    pub fn write_weights(&self, face: &FacePose<'_>, out: &mut [u32]) -> Result<(), Error> {
        if out.len() != self.flexes as usize || face.weights().len() != out.len() {
            return Err(Error::Range);
        }
        for (word, value) in out.iter_mut().zip(face.weights()) {
            *word = value.0 as u32
        }
        Ok(())
    }

    pub fn dispatch(&self, instances: u32) -> Result<([u32; 4], u32), Error> {
        let count = instances
            .checked_mul(self.vertices)
            .ok_or(Error::Capacity)?;
        let weights = instances.checked_mul(self.flexes).ok_or(Error::Capacity)?;
        if count == 0 {
            return Err(Error::Empty);
        }
        let groups = count.div_ceil(64);
        if groups > 65535 || weights as usize > super::PAGE_WORDS {
            return Err(Error::Capacity);
        }
        Ok(([self.vertices, self.flexes, count, super::VERSION], groups))
    }

    /// Whether these weights leave every vertex where it is.
    pub fn is_still(&self, weights: &[PoseValue]) -> bool {
        weights.iter().all(|weight| weight.0 == 0)
    }

    pub fn delta(&self, vertex: u32, weights: &[PoseValue]) -> Result<MorphDelta, Error> {
        if vertex >= self.vertices || weights.len() != self.flexes as usize {
            return Err(Error::Range);
        }
        let mut out = [[0; 4]; 2];
        let [begin, end] = [self.words[vertex as usize], self.words[vertex as usize + 1]];
        for record in self.words[begin as usize..end as usize].as_chunks::<7>().0 {
            let w = i64::from(weights[record[0] as usize].0);
            for (i, &v) in record[1..].iter().enumerate() {
                let value = (i64::from(v as i32) * w) >> 16;
                let part = &mut out[i / 3][i % 3];
                *part = i32::try_from(i64::from(*part) + value).map_err(|_| Error::Range)?;
            }
        }
        Ok(out)
    }
}

pub const MORPH_SHADER: &str = concat!(include_str!("wide.wgsl"), include_str!("morph.wgsl"));
