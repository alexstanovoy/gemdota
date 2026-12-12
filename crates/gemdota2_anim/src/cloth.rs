//! PHYS is presentation history. The solver advances only on explicit anchors,
//! outside gameplay decisions and picking.
mod read;
use crate::{BoneId, SequenceGraph};
use glam::{Quat, Vec3};

struct Node {
    bone: Option<BoneId>,
    rest: Vec3,
    orientation: Quat,
    dynamic: bool,
    radius: f32,
    gravity: f32,
    damping: f32,
    force: f32,
    attraction: f32,
}

struct Offset {
    parent: usize,
    child: usize,
    offset: Vec3,
    weight: f32,
}

struct Follow {
    parent: usize,
    child: usize,
    weight: f32,
}

struct Rod {
    a: usize,
    b: usize,
    min: f32,
    max: f32,
    weight: f32,
    relax: f32,
}

struct Collider {
    node: usize,
    a: Vec3,
    b: Vec3,
    r0: f32,
    r1: f32,
}

struct Basis {
    node: usize,
    x: [usize; 2],
    y: [usize; 2],
    adjust: Quat,
}

struct Reverse {
    bone: usize,
    target: usize,
    offset: Vec3,
}

struct Fit {
    node: usize,
    weights: std::ops::Range<usize>,
    center: Vec3,
    position: Vec3,
    rotation: Quat,
}

struct Stray {
    node: usize,
    goal: usize,
    max: f32,
    relax: f32,
}

pub struct Cloth {
    nodes: Vec<Node>,
    pinned: usize,
    driven: Option<usize>,
    offsets: Vec<Offset>,
    follows: Vec<Follow>,
    rods: Vec<Rod>,
    colliders: Vec<Collider>,
    bases: Vec<Basis>,
    reverse: Vec<Reverse>,
    fits: Vec<Fit>,
    weights: Vec<(usize, f32)>,
    limits: Vec<Stray>,
    floor_nodes: Vec<usize>,
    floor_radius: f32,
    iterations: usize,
}

impl SequenceGraph {
    pub fn cloth(&self) -> Option<&Cloth> {
        self.cloth.as_ref()
    }
}

impl Cloth {
    pub fn static_nodes(&self) -> usize {
        self.pinned
    }
    /// Legacy PHYS has no explicit boundary. Preserve this distinction for consumers.
    pub fn first_position_driven(&self) -> Option<usize> {
        self.driven
    }
    // Without a declared suffix the entire non-static range participates. The
    // inverse mass and goal locks still determine which nodes actually move.
    fn free_range(&self) -> std::ops::Range<usize> {
        self.pinned..self.driven.unwrap_or(self.nodes.len())
    }
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
    pub fn driven_bones(&self) -> impl Iterator<Item = BoneId> + '_ {
        self.nodes[self.pinned..].iter().filter_map(|n| n.bone)
    }
    pub fn rod_count(&self) -> usize {
        self.rods.len()
    }
    pub fn basis_count(&self) -> usize {
        self.bases.len()
    }
    pub fn fit_count(&self) -> usize {
        self.fits.len()
    }
}

mod solve;
pub use solve::ClothSim;
