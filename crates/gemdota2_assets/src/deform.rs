//! Data for the animation and voice consumers. Simulation and speech timing
//! belong to those consumers. Neither is advanced by drawing or loading.
use crate::{
    Error, Result,
    wire::{Reader, Shape, Wire, shape_enum, wire},
};

/// The full PHYS program (constraints, integrators, effects and collisions)
/// stays in the linked SourceModel. The index exposes its skeleton membership.
#[derive(Clone, Debug)]
pub struct Cloth {
    pub static_nodes: u16,
    /// Older PHYS revisions have no position-driven partition field.
    pub first_position_driven: Option<u16>,
    pub bones: Vec<Option<u16>>,
}
wire!(Cloth {
    static_nodes,
    first_position_driven,
    bones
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

impl Shape for Op {
    const SHAPE: [u8; 32] = shape_enum(
        "deform::Op",
        &[
            ("Constant", 0, f32::SHAPE),
            ("Controller", 1, u16::SHAPE),
            ("Flex", 2, u16::SHAPE),
            ("Add", 3, <()>::SHAPE),
            ("Sub", 4, <()>::SHAPE),
            ("Mul", 5, <()>::SHAPE),
            ("Div", 6, <()>::SHAPE),
            ("Neg", 7, <()>::SHAPE),
            ("Max", 8, <()>::SHAPE),
            ("Min", 9, <()>::SHAPE),
            ("NWay", 10, u16::SHAPE),
        ],
    );
}

impl Wire for Op {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Constant(v) => {
                out.push(0);
                v.write(out);
            }
            Self::Controller(i) => {
                out.push(1);
                i.write(out);
            }
            Self::Flex(i) => {
                out.push(2);
                i.write(out);
            }
            Self::Add => out.push(3),
            Self::Sub => out.push(4),
            Self::Mul => out.push(5),
            Self::Div => out.push(6),
            Self::Neg => out.push(7),
            Self::Max => out.push(8),
            Self::Min => out.push(9),
            Self::NWay(id) => {
                out.push(10);
                id.write(out);
            }
        }
    }
    fn read(input: &mut Reader<'_>) -> crate::wire::Result<Self> {
        Ok(match u8::read(input)? {
            0 => Self::Constant(Wire::read(input)?),
            1 => Self::Controller(Wire::read(input)?),
            2 => Self::Flex(Wire::read(input)?),
            3 => Self::Add,
            4 => Self::Sub,
            5 => Self::Mul,
            6 => Self::Div,
            7 => Self::Neg,
            8 => Self::Max,
            9 => Self::Min,
            10 => Self::NWay(Wire::read(input)?),
            _ => return Err(crate::wire::WireError::Invalid("flex operation")),
        })
    }
}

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
