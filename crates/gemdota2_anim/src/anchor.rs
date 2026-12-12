//! Explicit binding to one disclosed body or wearable lifetime. Preserve the
//! model-space joint and attachment transform, including local offsets and scale.
use crate::{AttachmentId, BoneId, BoneMatrices, InstanceId, SequenceGraph};
use glam::Mat4;

#[derive(Clone, Copy)]
pub struct PartPose<'a> {
    pub instance: InstanceId,
    pub graph: &'a SequenceGraph,
    pub bones: &'a BoneMatrices,
    pub model_to_world: Mat4,
}

#[derive(Clone, Copy)]
enum Site {
    Attachment(AttachmentId),
    Joint(BoneId),
}

/// Bind once on part admission. Name lookup stays scoped to the disclosed part,
/// even where several equipped pieces use the same name.
#[derive(Clone, Copy)]
pub struct Anchor<'a> {
    instance: InstanceId,
    graph: &'a SequenceGraph,
    site: Site,
}

impl<'a> Anchor<'a> {
    pub fn attachment(instance: InstanceId, graph: &'a SequenceGraph, name: &str) -> Option<Self> {
        Some(Self {
            instance,
            graph,
            site: Site::Attachment(graph.attachment(name)?),
        })
    }

    pub fn joint(instance: InstanceId, graph: &'a SequenceGraph, name: &str) -> Option<Self> {
        Some(Self {
            instance,
            graph,
            site: Site::Joint(graph.bone(name)?),
        })
    }

    /// Pass the sampled pose after merging the part, or None for a hidden source.
    /// A generation change invalidates the previous anchor even on the same model.
    pub fn world(self, visible: Option<PartPose<'_>>) -> Option<Mat4> {
        let part = visible?;
        if self.instance != part.instance
            || !std::ptr::eq(self.graph, part.graph)
            || self.graph.bind_pose().len() != part.bones.model().len()
        {
            return None;
        }
        match self.site {
            Site::Attachment(id) => {
                part.bones
                    .attachment_world(self.graph, id, part.model_to_world)
            }
            Site::Joint(id) => {
                let world = part.model_to_world * part.bones.model().get(id.index())?;
                world.is_finite().then_some(world)
            }
        }
    }
}
