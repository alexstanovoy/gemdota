//! PHYS is presentation history. The solver advances only on explicit anchors,
//! outside gameplay decisions and picking.
mod bend;
mod body;
mod effect;
use bend::{Axial, Bend};
use body::{Press, Prism, Side, Span};
mod read;
use crate::{BoneId, SequenceGraph};
pub use effect::{ClothAction, ClothCue, ClothEffect, Turbulence, Vortex};
use glam::{Quat, Vec3};

struct Node {
    collision_mask: u16,
    set: Option<u32>,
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

struct Twist {
    orient: usize,
    end: usize,
    swing: f32,
    twist: f32,
}

struct Surface {
    counts: [usize; 2],
    edges: Vec<Rod>,
}

struct VertexMap {
    hash: u32,
    start: usize,
    values: Box<[u8]>,
}

impl VertexMap {
    fn weight(&self, node: usize) -> u8 {
        node.checked_sub(self.start)
            .and_then(|i| self.values.get(i))
            .copied()
            .unwrap_or_default()
    }
}

struct Filter {
    mask: u16,
    map: Option<usize>,
}

impl Filter {
    fn eligible(&self, cloth: &Cloth, index: usize) -> bool {
        let node = &cloth.nodes[index];
        node.dynamic
            && node.collision_mask & self.mask != 0
            && self.map.is_none_or(|i| cloth.maps[i].weight(index) != 0)
    }
}

struct BoxCollider {
    node: usize,
    center: Vec3,
    rotation: Quat,
    half_size: Vec3,
    filter: Filter,
}

struct Collider {
    filter: Filter,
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
    surface: Surface,
    bends: Vec<Bend>,
    axial: Vec<Axial>,
    twists: Vec<Twist>,
    spans: Vec<Span>,
    prisms: Vec<Prism>,
    sides: Vec<Side>,
    presses: Vec<Press>,
    ropes: Vec<BoneId>,
    maps: Vec<VertexMap>,
    effects: Vec<ClothEffect>,
    boxes: Vec<BoxCollider>,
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
    /// Triangle and quad counts, respectively.
    pub fn surface_counts(&self) -> [usize; 2] {
        self.surface.counts
    }
    pub fn twist_count(&self) -> usize {
        self.twists.len()
    }
    pub fn vertex_map_count(&self) -> usize {
        self.maps.len()
    }
    pub fn vertex_map(&self, hash: u32) -> Option<usize> {
        self.maps.iter().position(|m| m.hash == hash)
    }
    pub fn vertex_map_weight(&self, map: usize, node: usize) -> Option<u8> {
        self.maps.get(map).map(|m| m.weight(node))
    }
    pub fn mapped_colliders(&self) -> usize {
        self.colliders
            .iter()
            .filter(|c| c.filter.map.is_some())
            .count()
            + self.boxes.iter().filter(|c| c.filter.map.is_some()).count()
    }
    pub fn box_count(&self) -> usize {
        self.boxes.len()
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
