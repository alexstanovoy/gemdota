//! Source-space hierarchy and renderer-facing transforms. A wearable copies matching
//! model matrices before resolving its own children and uses its own inverse binds.
use crate::{
    AttachmentId, BonePose, DecodeError, PoseValue, Rotation, SequenceGraph, clip::position,
};
use glam::{Mat4, Quat, Vec3};
use heatel::model::{ModelRig, WeightedAttachment};

impl BonePose {
    pub fn matrix(self) -> Mat4 {
        let translation = Vec3::from_array(self.translation.map(|x| x as f32 / 65536.0));
        let rotation = Quat::from_array(self.rotation.bits().map(|x| x as f32 / (1 << 30) as f32));
        Mat4::from_scale_rotation_translation(
            Vec3::splat(self.scale as f32 / 65536.0),
            rotation,
            translation,
        )
    }
}

pub(crate) struct Skeleton {
    pub bind: Box<[BonePose]>,
    pub inverse: Box<[Mat4]>,
}

impl Skeleton {
    pub fn new(rig: &ModelRig) -> Result<Self, DecodeError> {
        let mut bind = Vec::with_capacity(rig.bones.len());
        let mut model = Vec::with_capacity(rig.bones.len());
        for (i, b) in rig.bones.iter().enumerate() {
            let pose = BonePose {
                translation: position(b.position)?,
                rotation: Rotation::import(b.rotation)?,
                scale: PoseValue::import(b.scale)?.0,
            };
            let matrix = b.parent.map_or(Mat4::IDENTITY, |p| model[p]) * pose.matrix();
            if !matrix.is_finite() || matrix.determinant() == 0.0 {
                return Err(DecodeError::SingularBind { bone: i });
            }
            bind.push(pose);
            model.push(matrix);
        }
        for transform in &mut model {
            *transform = transform.inverse();
            if !transform.is_finite() {
                return Err(DecodeError::NonFiniteInverseBind);
            }
        }
        Ok(Self {
            bind: bind.into(),
            inverse: model.into(),
        })
    }
}

impl SequenceGraph {
    pub fn bind_pose(&self) -> &[BonePose] {
        &self.skeleton.bind
    }
    pub fn inverse_bind(&self) -> &[Mat4] {
        &self.skeleton.inverse
    }
}

/// Mutable storage allocated at rig load. Keep an unsimulated copy for picks.
#[derive(Clone)]
pub struct BoneMatrices {
    pub(crate) model: Box<[Mat4]>,
    pub(crate) palette: Box<[Mat4]>,
}

impl BoneMatrices {
    pub fn new(graph: &SequenceGraph) -> Self {
        let model = vec![Mat4::IDENTITY; graph.rig().bones.len()].into_boxed_slice();
        Self {
            palette: model.clone(),
            model,
        }
    }
    pub fn model(&self) -> &[Mat4] {
        &self.model
    }
    pub fn palette(&self) -> &[Mat4] {
        &self.palette
    }

    pub fn solve(
        &mut self,
        graph: &SequenceGraph,
        locals: &[BonePose],
    ) -> Result<(), &'static str> {
        self.write(graph, locals, |_| None)
    }

    fn write(
        &mut self,
        graph: &SequenceGraph,
        locals: &[BonePose],
        merged: impl Fn(usize) -> Option<Mat4>,
    ) -> Result<(), &'static str> {
        let bones = &graph.rig().bones;
        if locals.len() != bones.len() || self.model.len() != bones.len() {
            return Err("rig and pose lengths differ");
        }
        for (i, bone) in bones.iter().enumerate() {
            let model = merged(i).unwrap_or_else(|| {
                bone.parent.map_or(Mat4::IDENTITY, |p| self.model[p]) * locals[i].matrix()
            });
            let palette = model * graph.inverse_bind()[i];
            if !model.is_finite() || !palette.is_finite() {
                return Err("non-finite bone transform");
            }
            self.model[i] = model;
            self.palette[i] = palette;
        }
        Ok(())
    }

    /// Missing influences are unresolved. Never substitute the owner's origin.
    pub fn attachment_world(
        &self,
        graph: &SequenceGraph,
        id: AttachmentId,
        model_to_world: Mat4,
    ) -> Option<Mat4> {
        let attachment = graph.rig().attachments.get(id.index())?;
        if self.model.len() != graph.rig().bones.len() {
            return None;
        }
        let transform = model_to_world * attachment_model(attachment, &self.model)?;
        transform.is_finite().then_some(transform)
    }
}

fn attachment_model(attachment: &WeightedAttachment, bones: &[Mat4]) -> Option<Mat4> {
    let mut sum = 0.0;
    let mut position = Vec3::ZERO;
    let mut scale = Vec3::ZERO;
    let mut rotation = Quat::IDENTITY;
    for influence in &attachment.influences {
        let weight = influence.weight;
        if weight == 0.0 {
            continue;
        }
        if !weight.is_finite() || weight < 0.0 {
            return None;
        }
        let bone = if influence.root_transform {
            Mat4::IDENTITY
        } else {
            *bones.get(influence.bone?)?
        };
        let q = Quat::from_array(influence.rotation);
        if q.length_squared() == 0.0 || !q.is_finite() {
            return None;
        }
        let local =
            Mat4::from_rotation_translation(q.normalize(), Vec3::from_array(influence.position));
        let transform = bone * local;
        if attachment.influences.len() == 1 && !attachment.ignore_rotation {
            return Some(transform);
        }
        if transform.determinant() == 0.0 {
            return None;
        }
        let (s, r, p) = transform.to_scale_rotation_translation();
        sum += weight;
        let alpha = weight / sum;
        position = position.lerp(p, alpha);
        scale = scale.lerp(s, alpha);
        if !attachment.ignore_rotation {
            rotation = rotation.lerp(r, alpha);
        }
    }
    (sum > 0.0).then(|| Mat4::from_scale_rotation_translation(scale, rotation, position))
}

pub struct Wearable<'a> {
    graph: &'a SequenceGraph,
    base_len: usize,
    mapping: Vec<Option<usize>>,
}

impl<'a> Wearable<'a> {
    pub fn new(base: &SequenceGraph, wearable: &'a SequenceGraph) -> Self {
        Self {
            graph: wearable,
            base_len: base.rig().bones.len(),
            mapping: wearable.rig().bone_merge_map(base.rig()),
        }
    }
    pub fn solve(
        &self,
        base: &BoneMatrices,
        locals: &[BonePose],
        out: &mut BoneMatrices,
    ) -> Result<(), &'static str> {
        if base.model.len() != self.base_len {
            return Err("wearable base skeleton length differs");
        }
        out.write(self.graph, locals, |i| {
            self.mapping[i].map(|j| base.model[j])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use heatel::model::AttachmentInfluence;

    #[test]
    fn weighted_attachment_resolves_bone_and_model_spaces_and_rejects_unknown_bones() {
        let influence = AttachmentInfluence {
            bone_name: String::from("joint"),
            bone: Some(0),
            weight: 0.75,
            position: [2.0, 0.0, 0.0],
            rotation: Quat::IDENTITY.to_array(),
            root_transform: false,
        };
        let mut attachment = WeightedAttachment {
            name: String::from("socket"),
            ignore_rotation: false,
            influences: vec![
                influence.clone(),
                AttachmentInfluence {
                    weight: 0.25,
                    bone: None,
                    root_transform: true,
                    ..influence
                },
            ],
        };
        let bones = [Mat4::from_translation(Vec3::new(4.0, 0.0, 0.0))];
        let model = attachment_model(&attachment, &bones).unwrap();
        assert_eq!(model, Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0)));
        attachment.influences[1].root_transform = false;
        assert_eq!(attachment_model(&attachment, &bones), None);
    }
}
