use super::{
    Install,
    fields::{Fields, wide},
    install::compiled,
};
use crate::{Error, Result};
use gemdota2_anim::SequenceGraph;
use gemdota2_assets::{
    deform::{Cloth, Controller, Delta, Face, Op, Rule, Settled, Target},
    model::{Bone, Mesh},
};
use heatel::{
    Budget, Resource,
    face::{MorphSet, Op as Input},
    kv3::{self, Value},
    texture::Texture,
};

pub(super) fn cloth(
    resource: &Resource<'_>,
    bones: &[Bone],
    budget: &mut Budget,
) -> Result<Option<Cloth>> {
    let Some(document) = resource.kv3_in(b"PHYS", budget).transpose()? else {
        return Ok(None);
    };
    let Some(fe) = document
        .root
        .get("m_pFeModel")
        .filter(|v| !matches!(v.unflagged(), Value::Null))
    else {
        return Ok(None);
    };
    let count = fe.number("m_nNodeCount")?;
    if count == 0 {
        return Ok(None);
    }
    let names = fe.rows("m_CtrlName");
    if count > 4096 || names.len() != count || fe.rows("m_InitPose").len() != count {
        return Err(Error::Invalid("cloth controller count"));
    }
    let bones = names
        .iter()
        .map(|name| {
            let name = name.as_str().ok_or(Error::Invalid("cloth control name"))?;
            Ok(bones
                .iter()
                .position(|b| b.name.eq_ignore_ascii_case(name))
                .map(|i| i as u16))
        })
        .collect::<Result<_>>()?;
    let index =
        |key| u16::try_from(fe.number(key)?).map_err(|_| Error::Invalid("cloth node index"));
    // Only the skin of a soft body has a volume to keep.
    let settled = if fe.rows("m_Prisms").is_empty() {
        Vec::new()
    } else {
        settled(resource)?
    };
    Ok(Some(Cloth {
        settled,
        static_nodes: index("m_nStaticNodes")?,
        first_position_driven: fe
            .get("m_nFirstPositionDrivenNode")
            .map(|_| index("m_nFirstPositionDrivenNode"))
            .transpose()?,
        bones,
    }))
}

fn settled(resource: &Resource<'_>) -> Result<Vec<Settled>> {
    let graph = SequenceGraph::read_lazy(resource)?;
    let far = |_| Error::Invalid("settled bone");
    let moves = graph.settled()?.into_iter().map(|(bone, moved)| {
        let [x, y, z] = moved.translation.map(i32::try_from);
        Ok(Settled {
            bone: u16::try_from(bone).map_err(far)?,
            position: [x.map_err(far)?, y.map_err(far)?, z.map_err(far)?],
            rotation: moved.rotation.bits(),
        })
    });
    moves.collect()
}

pub(super) fn face(
    install: &Install,
    resource: &Resource<'_>,
    desc: &Value,
    mdat: &Value,
    mesh: &Mesh,
    budget: &mut Budget,
) -> Result<Option<Face>> {
    let data = if let Some(index) = desc
        .index("m_nMorphBlock")
        .or_else(|| desc.index("morph_block"))
    {
        let block = resource
            .blocks()
            .get(index)
            .ok_or(Error::Invalid("morph block index"))?;
        kv3::decode_in(resource.bytes(block)?, budget)?.root
    } else if let Some(path) = mdat.text("m_morphSet").filter(|s| !s.is_empty()) {
        install.resource(path, |r| {
            Ok(r.data_in(budget).ok_or(Error::Invalid("morph DATA"))??)
        })?
    } else {
        return Ok(None);
    };
    let path = desc
        .text("morph_texture")
        .filter(|v| !v.is_empty())
        .or_else(|| data.text("m_pTextureAtlas"))
        .filter(|v| !v.is_empty())
        .ok_or(Error::Invalid("morph atlas path"))?;
    let set = MorphSet::read_in(&data, path, budget)?;
    let bytes = install.read(&compiled(&set.atlas))?;
    budget.charge(bytes.len())?;
    let atlas = Texture::parse_in(&bytes, budget)?;
    let size = (atlas.width() as usize, atlas.height() as usize);
    budget.charge(size.0.saturating_mul(size.1).saturating_mul(4))?;
    let count = mesh.buffers.iter().map(|b| b.positions.len()).sum();
    let targets = set
        .targets_in(&atlas.to_rgba8()?, size, count, budget)?
        .into_iter()
        .map(sparse)
        .collect::<Result<_>>()?;
    let controllers = set
        .flex
        .controllers
        .into_iter()
        .map(|c| Controller {
            name: c.name,
            min: c.min,
            max: c.max,
        })
        .collect();
    let rules = rules(data.rows("m_FlexRules"), set.flex.rules)?;
    Ok(Some(Face {
        names: set.flex.descs,
        controllers,
        rules,
        targets,
    }))
}

fn sparse(target: heatel::face::Target) -> Result<Target> {
    let mut deltas = Vec::new();
    for (vertex, (position, normal)) in target.positions.into_iter().zip(target.normals).enumerate()
    {
        if position == [0.; 3] && normal == [0.; 3] {
            continue;
        }
        let [y, z, x] = position;
        let [ny, nz, nx] = normal;
        deltas.push(Delta {
            vertex: vertex as u32,
            position: [inches(x)?, inches(y)?, inches(z)?],
            normal: [nx, ny, nz],
        });
    }
    Ok(Target {
        flex: target.desc as u16,
        deltas,
    })
}

/// heatel's morph target API returns metres in glTF space. One inch is
/// exactly 127/5000 metres. Convert back to the same units as the vertices.
fn inches(metres: f32) -> Result<i32> {
    let n = i128::from(wide(metres, 40)?) * 5000;
    let d = 127_i128 << 24;
    i32::try_from((n + n.signum() * (d / 2)) / d).map_err(|_| Error::Invalid("morph delta range"))
}

fn op(input: Input) -> Op {
    match input {
        Input::Const(c) => Op::Constant(c),
        Input::Fetch1(i) => Op::Controller(i as u16),
        Input::Fetch2(i) => Op::Flex(i as u16),
        Input::Add => Op::Add,
        Input::Sub => Op::Sub,
        Input::Mul => Op::Mul,
        Input::Div => Op::Div,
        Input::Neg => Op::Neg,
        Input::Max => Op::Max,
        Input::Min => Op::Min,
    }
}

// heatel omits unsupported rules. Merge the retained programs back into
// their authored slots and decode the five-literal N-way form there.
fn rules(raw: &[Value], decoded: Vec<(usize, Vec<Input>)>) -> Result<Vec<Rule>> {
    let mut known = decoded.into_iter().peekable();
    let mut result = Vec::with_capacity(raw.len());
    for program in raw {
        let flex = program.number("m_nFlex")?;
        let ops = if let Some((_, ops)) = known.next_if(|(index, _)| *index == flex) {
            ops.into_iter().map(op).collect()
        } else {
            let [a, b, c, d, selector, apply] = program.rows("m_FlexOps") else {
                return Err(Error::Invalid("unsupported flex program"));
            };
            if apply.text("m_OpCode") != Some("FLEX_OP_NWAY") {
                return Err(Error::Invalid("unsupported flex operation"));
            }
            let mut ops = Vec::with_capacity(6);
            for value in [a, b, c, d, selector] {
                if value.text("m_OpCode") != Some("FLEX_OP_CONST") {
                    return Err(Error::Invalid("N-way operand"));
                }
                let bits = value
                    .get("m_Data")
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    .ok_or(Error::Invalid("N-way constant"))?;
                ops.push(Op::Constant(f32::from_bits(bits as u32)));
            }
            let controller = u16::try_from(apply.number("m_Data")?)
                .map_err(|_| Error::Invalid("N-way controller"))?;
            ops.push(Op::NWay(controller));
            ops
        };
        result.push(Rule {
            flex: u16::try_from(flex).map_err(|_| Error::Invalid("flex index"))?,
            ops,
        });
    }
    if known.next().is_some() {
        return Err(Error::Invalid("flex rule order"));
    }
    Ok(result)
}
