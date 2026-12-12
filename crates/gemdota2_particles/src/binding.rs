//! Resolve the dispatcher's CP recipe against *already authorized* observations.
//! Sample each disconnected visible span separately. No entity search or
//! extrapolation is performed here.

use crate::{
    BonePose, ControlPoint, ControlPoints, CpIndex, CpMask, EntityId, MAX_BONES,
    MAX_CONTROL_POINTS, Quat, Vec3,
};
use std::{num::NonZeroU32, sync::Arc};

macro_rules! key {
    ($id:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $id(NonZeroU32);
        impl $id {
            pub fn new(value: u32) -> Option<Self> {
                NonZeroU32::new(value).map(Self)
            }
            pub const fn get(self) -> u32 {
                self.0.get()
            }
        }
    };
}
key!(SocketId);
key!(ContextId);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Start,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Entity {
        entity: EntityId,
        socket: Option<SocketId>,
    },
    Visible(Endpoint),
    Context(ContextId),
    /// An earlier CP in declaration order. Cycles are rejected at construction.
    Parent(CpIndex),
}

#[derive(Clone, Copy, Debug)]
pub enum Axis {
    X,
    Y,
    Z,
}

#[derive(Clone, Copy, Debug)]
pub struct Component {
    pub context: ContextId,
    pub axis: Axis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sampling {
    Once,
    Follow,
    Step,
}

#[derive(Clone, Copy, Debug)]
pub struct Binding {
    pub target: CpIndex,
    pub source: Anchor,
    pub sampling: Sampling,
    /// Local offset and local rotation in the source frame.
    pub offset: Vec3,
    pub rotation: Quat,
    /// Replace individual components after applying the source transform.
    pub components: [Option<Component>; 3],
}

impl Binding {
    pub fn at(target: CpIndex, source: Anchor) -> Self {
        Self {
            target,
            source,
            sampling: Sampling::Follow,
            offset: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            components: [None; 3],
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Pose {
    pub point: ControlPoint,
    pub model_origin: Option<(Vec3, Quat)>,
    pub skin: Option<Arc<[BonePose]>>,
    pub joints: Option<Arc<[BonePose]>>,
    pub cut: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Missing {
    pub target: CpIndex,
    pub source: Anchor,
}

#[derive(Clone)]
pub struct Bindings {
    rules: Vec<Binding>,
    points: Box<ControlPoints>,
    sampled: CpMask,
}

impl Bindings {
    pub fn new(rules: Vec<Binding>) -> Result<Self, &'static str> {
        if rules.len() > MAX_CONTROL_POINTS {
            return Err("too many CP bindings");
        }
        let mut assigned = CpMask::EMPTY;
        for rule in &rules {
            if assigned.contains_all(CpMask::of(rule.target)) {
                return Err("duplicate CP binding");
            }
            if let Anchor::Parent(parent) = rule.source
                && !assigned.contains_all(CpMask::of(parent))
            {
                return Err("CP parent must be bound first");
            }
            if !rule.offset.is_finite() || !rule.rotation.is_normalized() {
                return Err("invalid CP offset or orientation");
            }
            assigned = assigned.with(rule.target);
        }
        if !assigned.contains_all(CpMask::of(CpIndex::ORIGIN)) {
            return Err("effect origin is unbound");
        }
        Ok(Self {
            rules,
            points: Box::default(),
            sampled: CpMask::EMPTY,
        })
    }

    pub fn set_visibility(&mut self, visibility: Arc<dyn crate::Visibility>) {
        self.points.set_visibility(visibility);
    }

    pub fn set_terrain(&mut self, terrain: Arc<dyn crate::geometry::Terrain>) {
        self.points.set_terrain(terrain);
    }

    /// A failed sample exposes no partial result. A sample-once rule latches only
    /// when its entire first frame resolves. Return None from the host on revocation.
    pub fn sample(
        &mut self,
        mut lookup: impl FnMut(Anchor) -> Option<Pose>,
    ) -> Result<&ControlPoints, Missing> {
        self.points.clear_cuts();
        for binding in &self.rules {
            let &Binding {
                target,
                source,
                sampling,
                offset,
                rotation,
                components,
            } = binding;
            if sampling == Sampling::Once && self.sampled.contains_all(CpMask::of(target)) {
                continue;
            }
            let missing = |source| Missing { target, source };
            let mut pose = match source {
                Anchor::Parent(cp) => self.points.pose(cp),
                _ => lookup(source).ok_or(missing(source))?,
            };
            if let Anchor::Entity { entity, .. } = source {
                if pose.point.entity_tag.is_some_and(|tag| tag != entity) {
                    return Err(missing(source));
                }
                pose.point.entity_tag = Some(entity);
            }
            if !pose.point.orientation.is_normalized()
                || pose.skin.as_ref().is_some_and(|p| p.len() > MAX_BONES)
                || pose.joints.as_ref().is_some_and(|p| p.len() > MAX_BONES)
            {
                return Err(missing(source));
            }
            pose.point.pos = pose.point.transform_point(offset);
            pose.point.orientation *= rotation;
            for (index, component) in components.into_iter().enumerate() {
                if let Some(component) = component {
                    let context = Anchor::Context(component.context);
                    let value = lookup(context).ok_or(missing(context))?;
                    pose.point.pos[index] = value.point.pos[component.axis as usize];
                    pose.cut |= value.cut;
                }
            }
            if !pose.point.pos.is_finite() || !pose.point.entity_velocity.is_finite() {
                return Err(missing(source));
            }
            pose.cut |= sampling == Sampling::Step;
            self.points.place(target, pose);
        }
        self.sampled = self.points.written();
        Ok(&self.points)
    }
}
