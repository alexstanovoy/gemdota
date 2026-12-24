//! Data for the animation and voice consumers. Simulation and speech timing
//! belong to those consumers. Neither is advanced by drawing or loading.
use crate::{
    Error, Result,
    wire::{wire, wire_enum},
};

/// The full PHYS program (constraints, integrators, effects and collisions)
/// stays in the linked SourceModel. The index exposes its skeleton membership.
#[derive(Clone, Debug)]
pub struct Cloth {
    pub static_nodes: u16,
    /// Older PHYS revisions have no position-driven partition field.
    pub first_position_driven: Option<u16>,
    pub bones: Vec<Option<u16>>,
    /// How a soft body is moved by its own weight. Empty for a body that is not soft.
    pub settled: Vec<Settled>,
}
wire!(Cloth {
    static_nodes,
    first_position_driven,
    bones,
    settled
});

/// How a bone is moved and turned from where a clip has it, in the space of its parent.
#[derive(Clone, Copy, Debug)]
pub struct Settled {
    pub bone: u16,
    /// With 16 fractional bits.
    pub position: [i32; 3],
    /// With 30 fractional bits.
    pub rotation: [i32; 4],
}
wire!(Settled {
    bone,
    position,
    rotation
});
impl Cloth {
    pub(crate) fn validate(&self, bones: usize) -> Result<()> {
        let n = self.bones.len();
        if n == 0
            || n > 4096
            || self.static_nodes as usize > n
            || self
                .first_position_driven
                .is_some_and(|i| i < self.static_nodes || i as usize > n)
            || self.bones.iter().flatten().any(|&b| b as usize >= bones)
        {
            return Err(Error::Invalid("cloth controller map"));
        }
        let is_placed = |settled: &Settled| {
            let parts = settled.rotation.map(i128::from);
            let length: i128 = parts.iter().map(|part| part * part).sum();
            // Of length one, but for less than a millionth.
            usize::from(settled.bone) < bones && (length - (1 << 60)).abs() < 1 << 40
        };
        if self.settled.len() > bones || !self.settled.iter().all(is_placed) {
            return Err(Error::Invalid("settled shape"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Face {
    pub names: Vec<String>,
    pub controllers: Vec<Controller>,
    pub rules: Vec<Rule>,
    pub targets: Vec<Target>,
}
wire!(Face {
    names,
    controllers,
    rules,
    targets
});

#[derive(Clone, Debug)]
pub struct Controller {
    pub name: String,
    pub min: f32,
    pub max: f32,
}
wire!(Controller { name, min, max });

#[derive(Clone, Debug)]
pub struct Target {
    pub flex: u16,
    pub deltas: Vec<Delta>,
}
wire!(Target { flex, deltas });

#[derive(Clone, Debug)]
pub struct Delta {
    /// Index in the mesh's concatenated original vertex buffers.
    pub vertex: u32,
    pub position: [i32; 3],
    pub normal: [f32; 3],
}
wire!(Delta {
    vertex,
    position,
    normal
});

#[derive(Clone, Debug)]
pub struct Rule {
    pub flex: u16,
    pub ops: Vec<Op>,
}
wire!(Rule { flex, ops });

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Constant(f32),
    Controller(u16),
    Flex(u16),
    Add,
    Sub,
    Mul,
    Div,
    Neg,
    Max,
    Min,
    /// Authored five-input N-way ramp. Operand indexes the controller.
    NWay(u16),
}

wire_enum!(Op {
    0 => Constant(v),
    1 => Controller(i),
    2 => Flex(i),
    3 => Add,
    4 => Sub,
    5 => Mul,
    6 => Div,
    7 => Neg,
    8 => Max,
    9 => Min,
    10 => NWay(id),
});

impl Face {
    pub(crate) fn validate(&self, vertices: usize) -> Result<()> {
        if self.names.len() > 512
            || self.controllers.len() > 256
            || self.rules.len() > 512
            || self.targets.len() > 512
            || self
                .controllers
                .iter()
                .any(|c| !c.min.is_finite() || !c.max.is_finite() || c.min > c.max)
        {
            return Err(Error::Invalid("flex controllers"));
        }
        for rule in &self.rules {
            if rule.flex as usize >= self.names.len() || rule.ops.len() > 256 {
                return Err(Error::Invalid("flex rule"));
            }
            let mut depth = 0;
            for &op in &rule.ops {
                match op {
                    Op::Constant(c) if c.is_finite() => depth += 1,
                    Op::Flex(i) if (i as usize) < self.names.len() => depth += 1,
                    Op::Controller(i) if (i as usize) < self.controllers.len() => depth += 1,
                    Op::Neg if depth >= 1 => (),
                    Op::NWay(i) if depth >= 5 && (i as usize) < self.controllers.len() => {
                        depth -= 4
                    }
                    Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Max | Op::Min if depth >= 2 => {
                        depth -= 1
                    }
                    _ => return Err(Error::Invalid("flex operand")),
                }
            }
            if depth != 1 {
                return Err(Error::Invalid("flex stack"));
            }
        }
        for target in &self.targets {
            if target.flex as usize >= self.names.len()
                || !target.deltas.windows(2).all(|d| d[0].vertex < d[1].vertex)
                || target.deltas.iter().any(|d| {
                    d.vertex as usize >= vertices || !d.normal.iter().all(|n| n.is_finite())
                })
            {
                return Err(Error::Invalid("morph target"));
            }
        }
        Ok(())
    }
}
