//! How far a sequence takes what hangs on its bones, and whether it moves any of it.
use crate::{Age, SequenceGraph, SequenceId};
use glam::{Mat4, Vec3};

/// A sequence is looked at twice for each frame of the 30 a second that clips have.
const STEP_MICROS: u32 = 1_000_000 / 60;
/// So many times even one that is over before a second look: where it began it also ends.
const FEWEST_LOOKS: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sweep {
    /// Nothing gets farther than this from the origin of the model.
    pub reach: f32,
    /// Whether anything is ever elsewhere than at the start.
    pub moves: bool,
}

impl SequenceGraph {
    /// What playing `sequence` does to vertices, each given by its place in the model and a bone it
    /// hangs on, if on any. None for a sequence the model does not have.
    #[must_use]
    pub fn sweep(
        &self,
        sequence: SequenceId,
        vertices: impl IntoIterator<Item = (Option<u16>, [f32; 3])>,
    ) -> Option<Sweep> {
        let mut fixed = 0.0_f32;
        // How far from each bone the vertices on it are.
        let mut arms: Vec<Option<f32>> = vec![None; self.bind_pose().len()];
        for (bone, at) in vertices {
            let at = Vec3::from_array(at);
            let Some(bone) = bone.map(usize::from) else {
                fixed = fixed.max(at.length());
                continue;
            };
            let from_bone = self.inverse_bind().get(bone)?.transform_point3(at);
            let arm = arms.get_mut(bone)?.get_or_insert(0.0);
            *arm = arm.max(from_bone.length());
        }
        let arms: Vec<_> = (0..)
            .zip(arms)
            .filter_map(|(bone, arm): (usize, _)| Some((bone, arm?)))
            .collect();

        let first = self.pose(sequence, Age::ZERO, true)?;
        let span = self.duration(sequence, &crate::PoseInputs::new(self))?;
        let mut sweep = Sweep {
            reach: fixed,
            moves: false,
        };
        for at in looks(span.0) {
            let bones = self.pose(sequence, Age::from_micros(at.into())?, true)?;
            for &(bone, arm) in &arms {
                let placed = bones.model()[bone];
                sweep.reach = sweep.reach.max(farthest(placed, arm));
                sweep.moves |= placed != first.model()[bone];
            }
        }
        Some(sweep)
    }
}

/// The moments that a clip of so many microseconds is looked at.
fn looks(span: u32) -> impl Iterator<Item = u32> {
    let step = STEP_MICROS.min(span / FEWEST_LOOKS).max(1);
    (0..=span).step_by(step as usize)
}

/// How far from the origin anything can be that is `arm` away from a bone.
fn farthest(bone: Mat4, arm: f32) -> f32 {
    let axes = [bone.x_axis, bone.y_axis, bone.z_axis].map(|axis| axis.truncate().length());
    let stretch = axes.into_iter().fold(0.0, f32::max);
    bone.w_axis.truncate().length() + arm * stretch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic_vmdl::{SyntheticSequence, synthetic_sequences_vmdl};

    fn still() -> SequenceGraph {
        let bytes = synthetic_sequences_vmdl(&[SyntheticSequence {
            name: "still",
            activity: "ACT_DOTA_IDLE",
            frames: 30,
            looping: true,
        }]);
        SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap()).unwrap()
    }

    #[test]
    fn a_bone_at_rest_moves_nothing_and_reaches_its_farthest_vertex() {
        let graph = still();
        let sequence = graph.sequence_named("still").unwrap();
        let vertices = [(Some(0), [3.0, 4.0, 0.0]), (Some(0), [0.0, 0.0, 1.0])];
        let sweep = graph.sweep(sequence, vertices).unwrap();
        assert!(!sweep.moves);
        assert!((sweep.reach - 5.0).abs() < 1e-4, "{sweep:?}");
    }

    #[test]
    fn a_clip_is_looked_at_while_it_plays_however_short_it_is() {
        for span in [8, 4_166, STEP_MICROS - 1, STEP_MICROS, 100_000, 25_000_000] {
            let at: Vec<_> = looks(span).collect();
            let within = at.iter().filter(|&&at| 0 < at && at < span).count();
            assert_eq!(at[0], 0);
            assert!(within >= 7, "{within} looks while {span} last");
            let steps = at.windows(2).map(|pair| pair[1] - pair[0]);
            assert!(steps.max() <= Some(STEP_MICROS), "{span}");
            assert!(span - at[at.len() - 1] < STEP_MICROS, "{span}");
        }
        assert_eq!(looks(0).collect::<Vec<_>>(), [0], "a clip of one frame");
    }

    #[test]
    fn what_hangs_on_no_bone_counts_from_where_it_is() {
        let graph = still();
        let sequence = graph.sequence_named("still").unwrap();
        let sweep = graph.sweep(sequence, [(None, [0.0, -7.0, 0.0])]).unwrap();
        assert_eq!((sweep.reach, sweep.moves), (7.0, false));
    }

    #[test]
    fn a_vertex_on_a_bone_the_model_lacks_has_no_sweep() {
        let graph = still();
        let sequence = graph.sequence_named("still").unwrap();
        assert_eq!(graph.sweep(sequence, [(Some(1), [0.0; 3])]), None);
    }

    #[test]
    fn a_bone_that_grows_takes_what_hangs_on_it_farther() {
        let bone = Mat4::from_scale_rotation_translation(
            Vec3::splat(2.0),
            glam::Quat::IDENTITY,
            Vec3::new(0.0, 10.0, 0.0),
        );
        assert_eq!(farthest(bone, 3.0), 16.0);
    }
}
