use std::collections::BTreeMap;

use super::{
    Plan,
    fields::{Fields, position},
    vertex,
};
use crate::{Error, Result};
use gemdota_assets::{
    model::{Binding, Hitbox, Mesh, Primitive},
    texture::Class,
};
use heatel::{
    Budget, Resource,
    kv3::Value,
    vbib::{Buffer, mesh_buffers},
};

pub(super) struct MeshInfo<'a> {
    pub name: &'a str,
    pub lod_mask: u64,
    pub group_mask: u64,
    pub remap: &'a [Value],
    pub bones: usize,
    pub class: Class,
}

pub(super) fn read(
    resource: &Resource<'_>,
    desc: &Value,
    data: &Value,
    info: MeshInfo<'_>,
    plan: &mut Plan,
    budget: &mut Budget,
) -> Result<Mesh> {
    let skeleton = data.get("m_skeleton").unwrap_or(&Value::Null);
    let weights = skeleton.index("m_nBoneWeightCount").unwrap_or(0);
    let bindings = bindings(skeleton, info.remap, info.bones)?;
    let mut mesh = Mesh {
        name: info.name.to_owned(),
        lod_mask: info.lod_mask,
        group_mask: info.group_mask,
        bindings,
        primitives: vec![],
        buffers: vec![],
        hitboxes: hitboxes(data)?,
        face: None,
    };
    let (vertex_buffers, index_buffers) = mesh_buffers(resource, desc, budget)?;
    let index_buffers = index_buffers
        .into_iter()
        .map(|buffer| {
            budget.charge_slots::<u32>(buffer.count)?;
            Ok((buffer.stride, buffer.indices()?))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut slots = BTreeMap::new();
    let calls = data
        .rows("m_sceneObjects")
        .iter()
        .flat_map(|s| s.rows("m_drawCalls"));
    // A morph grid spans buffers in file order, even if draws visit them in a different order.
    if vertex_buffers
        .iter()
        .all(|b| b.field("POSITION", 0).is_some())
        && calls
            .clone()
            .all(|call| matches!(streams(call, &vertex_buffers).as_deref(), Ok([(_, 0)])))
    {
        for i in 0..vertex_buffers.len() {
            let key = vec![(i, 0)];
            let vertices =
                vertex::vertices(&vertex_buffers, &key, &mesh.bindings, weights, budget)?;
            slots.insert(key, i as u16);
            mesh.buffers.push(vertices);
        }
    }
    for call in calls {
        if mesh.primitives.len() >= 8192 {
            return Err(Error::Limit("mesh primitives"));
        }
        let streams = streams(call, &vertex_buffers)?;
        let slot = if let Some(slot) = slots.get(&streams) {
            *slot
        } else {
            let slot =
                u16::try_from(mesh.buffers.len()).map_err(|_| Error::Limit("vertex buffers"))?;
            let vertices =
                vertex::vertices(&vertex_buffers, &streams, &mesh.bindings, weights, budget)?;
            mesh.buffers.push(vertices);
            slots.insert(streams, slot);
            slot
        };
        mesh.primitives.push(primitive(
            call,
            slot,
            &index_buffers,
            info.class,
            plan,
            budget,
        )?);
    }
    Ok(mesh)
}

fn bindings(skeleton: &Value, remap: &[Value], bones: usize) -> Result<Vec<Binding>> {
    let names = skeleton.rows("m_bones");
    let legacy = skeleton.rows("m_invBindPose");
    remap
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let bone = entry.as_usize().filter(|&i| i < bones).map(|i| i as u16);
            let inverse = names
                .get(index)
                .and_then(|b| b.get("m_invBindPose"))
                .or_else(|| legacy.get(index))
                .filter(|v| !matches!(v.unflagged(), Value::Null))
                .map(|matrix| matrix.f32_array().ok_or(Error::Invalid("inverse bind")))
                .transpose()?;
            Ok(Binding { bone, inverse })
        })
        .collect()
}

fn stream(value: &Value) -> (usize, usize) {
    (
        value.index("m_hBuffer").unwrap_or(0),
        value.index("m_nBindOffsetBytes").unwrap_or(0),
    )
}

fn streams(call: &Value, buffers: &[Buffer]) -> Result<Vec<(usize, usize)>> {
    let fields = call.rows("m_vertexBuffers");
    if fields.len() > buffers.len() || fields.len() > 64 {
        return Err(Error::Limit("bound streams"));
    }
    if fields.is_empty() {
        return Ok(vec![call.get("m_vertexBuffers").map_or((0, 0), stream)]);
    }
    Ok(fields.iter().map(stream).collect())
}

fn primitive(
    call: &Value,
    vertices: u16,
    lists: &[(usize, Vec<u32>)],
    class: Class,
    plan: &mut Plan,
    budget: &mut Budget,
) -> Result<Primitive> {
    if call
        .text("m_nPrimitiveType")
        .is_some_and(|v| v != "RENDER_PRIM_TRIANGLES")
    {
        return Err(Error::Invalid("non-triangle draw"));
    }
    let (handle, offset) = call
        .get("m_indexBuffer")
        .map_or((0, 0), |v| stream(v.slice().first().unwrap_or(v)));
    let (stride, buffer) = lists
        .get(handle)
        .ok_or(Error::Invalid("index buffer handle"))?;
    if !offset.is_multiple_of(*stride) {
        return Err(Error::Invalid("index binding offset"));
    }
    let start = call
        .number("m_nStartIndex")?
        .checked_add(offset / stride)
        .ok_or(Error::Invalid("index start"))?;
    let count = call.number("m_nIndexCount")?;
    let range = start
        .checked_add(count)
        .and_then(|end| buffer.get(start..end))
        .ok_or(Error::Invalid("index range"))?;
    let base =
        u32::try_from(call.number("m_nBaseVertex")?).map_err(|_| Error::Invalid("base vertex"))?;
    budget.charge_slots::<u32>(range.len())?;
    let indices: Vec<u32> = range
        .iter()
        .map(|index| {
            base.checked_add(*index)
                .ok_or(Error::Invalid("vertex index"))
        })
        .collect::<Result<_>>()?;
    let name = call
        .text("m_material")
        .or_else(|| call.text("m_pMaterial"))
        .ok_or(Error::Invalid("missing material"))?;
    let [r, g, b] = if call.get("m_vTintColor").is_some() {
        call.vector("m_vTintColor")?
    } else {
        [1.0; 3]
    };
    let tint = [r, g, b, call.scalar("m_flAlpha").unwrap_or(1.0)];
    Ok(Primitive {
        vertices,
        material: plan.material(name, class)?,
        indices: indices.into(),
        tint,
    })
}

fn hitboxes(data: &Value) -> Result<Vec<Hitbox>> {
    let mut boxes = Vec::new();
    for set in data.rows("m_hitboxsets") {
        let set = set.get("value").unwrap_or(set);
        for hit in set.rows("m_HitBoxes") {
            if boxes.len() >= 4096 {
                return Err(Error::Limit("hitboxes"));
            }
            boxes.push(Hitbox {
                set: set.text("m_name").unwrap_or_default().to_owned(),
                name: hit
                    .text("m_name")
                    .or_else(|| hit.text("m_sName"))
                    .unwrap_or_default()
                    .to_owned(),
                bone: hit.text("m_sBoneName").unwrap_or_default().to_owned(),
                corners: [
                    position(hit.vector("m_vMinBounds")?)?,
                    position(hit.vector("m_vMaxBounds")?)?,
                ],
                radius: super::fields::fixed(
                    hit.scalar("m_flShapeRadius").unwrap_or_default(),
                    16,
                )?,
                shape: u32::try_from(hit.index("m_nShapeType").unwrap_or_default())
                    .map_err(|_| Error::Invalid("hitbox shape"))?,
                group: i32::try_from(
                    hit.get("m_nGroupId")
                        .and_then(Value::as_i64)
                        .unwrap_or_default(),
                )
                .map_err(|_| Error::Invalid("hitbox group"))?,
                translation_only: hit
                    .get("m_bTranslationOnly")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
    }
    Ok(boxes)
}
