//! Reference for the compute-to-skinning seam. Local samples are exactly those
//! of PoseSampler. The hierarchy and inverse bind use row-major Q16.16.
use super::Error;
use crate::{BonePose, PoseValue, SequenceGraph};
use glam::Mat4;

pub type Bone = [[i32; 4]; 3];
const ONE: i32 = 65536;
/// The farthest a bone is posed from its parent. A clip of build 7029 hides a part of its model by
/// putting it 47,000 units away, another by 6,000,000, and a shader counts no farther than 32,767.
/// No picture shows both a unit and what is this far from it.
pub(super) const PARKED: i64 = 8192 << 16;

pub(super) fn inverse(matrix: Mat4) -> Result<Bone, Error> {
    let columns = matrix.to_cols_array_2d();
    let mut rows = [[0; 4]; 3];
    for (i, row) in rows.iter_mut().enumerate() {
        for (dst, col) in row.iter_mut().zip(columns) {
            *dst = PoseValue::import(col[i]).map_err(|_| Error::Range)?.0;
        }
    }
    Ok(rows)
}

pub(super) fn local_words(pose: BonePose) -> [u32; 8] {
    let p = position(pose.translation);
    let [x, y, z, w] = pose.rotation.bits();
    [p[0], p[1], p[2], pose.scale, x, y, z, w].map(|x| x as u32)
}

pub(super) fn position(x: [i64; 3]) -> [i32; 3] {
    x.map(|n| n.clamp(-PARKED, PARKED) as i32)
}

fn matrix(pose: BonePose) -> Result<Bone, Error> {
    let [x, y, z, w] = pose.rotation.bits().map(i64::from);
    let q = |a: i64| a >> 43;
    let components = [
        [65536 - q(y * y + z * z), q(x * y - z * w), q(x * z + y * w)],
        [q(x * y + z * w), 65536 - q(x * x + z * z), q(y * z - x * w)],
        [q(x * z - y * w), q(y * z + x * w), 65536 - q(x * x + y * y)],
    ];
    let mut rows = [[0; 4]; 3];
    for (i, t) in position(pose.translation).into_iter().enumerate() {
        for (j, c) in components[i].iter().enumerate() {
            rows[i][j] =
                i32::try_from((c * i64::from(pose.scale)) >> 16).map_err(|_| Error::Range)?;
        }
        rows[i][3] = t;
    }
    Ok(rows)
}

fn compose(a: Bone, b: Bone) -> Result<Bone, Error> {
    let mut result = [[0; 4]; 3];
    for (i, row) in result.iter_mut().enumerate() {
        for (j, dst) in row.iter_mut().enumerate() {
            let product = |k: usize| (i64::from(a[i][k]) * i64::from(b[k][j])) >> 16;
            let offset = if j == 3 { i64::from(a[i][3]) } else { 0 };
            *dst = i32::try_from(product(0) + product(1) + product(2) + offset)
                .map_err(|_| Error::Range)?;
        }
    }
    Ok(result)
}

/// Reusable CPU reference. The three signed vec4 rows can go directly to the renderer.
pub struct Palette<'a> {
    graph: &'a SequenceGraph,
    inverse: Vec<Bone>,
    model: Vec<Bone>,
    skin: Vec<Bone>,
}

impl<'a> Palette<'a> {
    pub fn new(graph: &'a SequenceGraph) -> Result<Self, Error> {
        let inverse = graph
            .inverse_bind()
            .iter()
            .copied()
            .map(inverse)
            .collect::<Result<Vec<_>, _>>()?;
        let model = vec![[[ONE, 0, 0, 0], [0, ONE, 0, 0], [0, 0, ONE, 0]]; inverse.len()];
        Ok(Self {
            graph,
            inverse,
            skin: model.clone(),
            model,
        })
    }
    pub fn solve(&mut self, pose: &[BonePose]) -> Result<&[Bone], Error> {
        if pose.len() != self.model.len() {
            return Err(Error::BoneCount);
        }
        for (i, &pose) in pose.iter().enumerate() {
            let local = matrix(pose)?;
            self.model[i] = match self.graph.rig().bones[i].parent {
                Some(p) => compose(self.model[p], local)?,
                None => local,
            };
            self.skin[i] = compose(self.model[i], self.inverse[i])?;
        }
        Ok(&self.skin)
    }
    pub fn model(&self) -> &[Bone] {
        &self.model
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bone_put_too_far_away_is_parked_on_the_side_it_was_put() {
        // The lower half of either number alone is four units.
        let far = 65_540 << 16;
        let parked = PARKED as i32;
        assert_eq!(position([far, 0, 0]), [parked, 0, 0]);
        assert_eq!(position([-far, 0, 0]), [-parked, 0, 0]);
        assert_eq!(position([0, PARKED, -PARKED]), [0, parked, -parked]);
        assert_eq!(
            position([PARKED - 1, 0, 1 - PARKED]),
            [parked - 1, 0, 1 - parked]
        );
    }
}
