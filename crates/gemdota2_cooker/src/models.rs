use super::{
    Install, Plan,
    fields::Fields,
    mesh::{self, MeshInfo},
};
use crate::{Error, Result};
use gemdota2_assets::{
    Asset, Link, SourceModel, Tier,
    model::{Attachment, Bone, Influence, MAX_GROUPS, Model, Skin},
    texture::Class,
};
use heatel::{
    Budget, Resource,
    kv3::{self, Value},
    model::ModelRig,
};

/// Decode a model without expanding its texture dependencies (catalog audits).
/// This uses the exact same importer as a complete graph cook.
pub fn model(install: &Install, path: &str, class: Class) -> Result<Model> {
    let mut plan = Plan::new(Tier::Bc, 0);
    let source = Some(plan.source_model(path)?);
    install.resource(path, |resource| {
        read(install, resource, source, class, &mut plan)
    })
}

pub(super) fn read(
    install: &Install,
    resource: &Resource<'_>,
    source: Option<Link<SourceModel>>,
    class: Class,
    plan: &mut Plan,
) -> Result<Model> {
    let mut budget = Budget::with_limit("model cook", 256 << 20);
    let data = resource
        .data_in(&mut budget)
        .ok_or(Error::Invalid("model DATA"))??;
    let ctrl = resource.kv3_in(b"CTRL", &mut budget).transpose()?;
    let rig = ModelRig::read(resource)?;
    if rig.bones.len() > 4096 || data.rows("m_meshGroups").len() > MAX_GROUPS {
        return Err(Error::Limit("model bones or groups"));
    }
    let bones = rig
        .bones
        .into_iter()
        .map(|b| Bone {
            name: b.name,
            parent: b.parent.map(|p| p as u16),
            position: b.position,
            rotation: b.rotation,
            scale: b.scale,
            flags: b.flags,
        })
        .collect::<Vec<_>>();
    let attachments = rig
        .attachments
        .into_iter()
        .map(|a| Attachment {
            name: a.name,
            ignore_rotation: a.ignore_rotation,
            influences: a
                .influences
                .into_iter()
                .map(|v| Influence {
                    name: v.bone_name,
                    bone: v.bone.map(|i| i as u16),
                    weight: v.weight,
                    position: v.position,
                    rotation: v.rotation,
                    root_transform: v.root_transform,
                })
                .collect(),
        })
        .collect();
    let groups = data
        .rows("m_meshGroups")
        .iter()
        .map(|name| {
            name.as_str()
                .map(str::to_owned)
                .ok_or(Error::Invalid("mesh group"))
        })
        .collect::<Result<_>>()?;
    let default_mask = data
        .get("m_nDefaultMeshGroupMask")
        .and_then(bits)
        .unwrap_or(u64::MAX);
    let skins = data
        .rows("m_materialGroups")
        .iter()
        .map(|group| {
            let materials = group
                .rows("m_materials")
                .iter()
                .map(|v| plan.material(v.as_str().ok_or(Error::Invalid("skin material"))?, class))
                .collect::<Result<_>>()?;
            Ok(Skin {
                name: group.text("m_name").unwrap_or_default().to_owned(),
                materials,
            })
        })
        .collect::<Result<_>>()?;
    let switch_distances = data
        .rows("m_lodGroupSwitchDistances")
        .iter()
        .map(|v| v.finite_f32().ok_or(Error::Invalid("LOD switch")))
        .collect::<Result<_>>()?;
    let mut meshes = Vec::new();
    let mesh_info = |index| info(&data, index, bones.len(), class);
    if let Some(ctrl) = ctrl {
        let list = ctrl.root.rows("embedded_meshes");
        if list.len() > 512 {
            return Err(Error::Limit("embedded meshes"));
        }
        for (ordinal, desc) in list.iter().enumerate() {
            let index = desc
                .index("m_nMeshIndex")
                .or_else(|| desc.index("mesh_index"))
                .unwrap_or(ordinal);
            let name = desc
                .text("m_Name")
                .or_else(|| desc.text("name"))
                .unwrap_or_default();
            let block = desc
                .index("m_nDataBlock")
                .or_else(|| desc.index("data_block"))
                .and_then(|i| resource.blocks().get(i))
                .ok_or(Error::Invalid("MDAT index"))?;
            let mdat = kv3::decode_in(resource.bytes(block)?, &mut budget)?.root;
            let mut mesh = mesh::read(
                resource,
                desc,
                &mdat,
                MeshInfo {
                    name,
                    ..mesh_info(index)?
                },
                plan,
                &mut budget,
            )?;
            mesh.face = super::deform::face(install, resource, desc, &mdat, &mesh, &mut budget)?;
            meshes.push(mesh);
        }
    }
    for (index, reference) in data.rows("m_refMeshes").iter().enumerate() {
        let Some(path) = reference.as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if meshes.len() >= 512 {
            return Err(Error::Limit("referenced meshes"));
        }
        let mesh = install.resource(path, |resource| {
            let desc = resource
                .data_in(&mut budget)
                .ok_or(Error::Invalid("mesh DATA"))??;
            let mut mesh = mesh::read(
                resource,
                &desc,
                &desc,
                MeshInfo {
                    name: path,
                    ..mesh_info(index)?
                },
                plan,
                &mut budget,
            )?;
            mesh.face = super::deform::face(install, resource, &desc, &desc, &mesh, &mut budget)?;
            Ok(mesh)
        })?;
        meshes.push(mesh);
    }
    let cloth = super::deform::cloth(resource, &bones, &mut budget)?;
    let model = Model {
        cloth,
        source,
        bones,
        attachments,
        groups,
        default_mask,
        skins,
        switch_distances,
        meshes,
    };
    model.inspect(Tier::Bc)?;
    Ok(model)
}

fn bits(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_i64().map(|i| i as u64))
}

fn mask(data: &Value, key: &'static str, index: usize, absent: u64) -> Result<u64> {
    let Some(value) = data.get(key) else {
        return Ok(absent);
    };
    if let Some(blob) = value.as_blob() {
        return Ok(blob.get(index).map_or(absent, |&b| u64::from(b)));
    }
    value
        .slice()
        .get(index)
        .map_or(Ok(absent), |v| bits(v).ok_or(Error::Invalid(key)))
}

fn info(data: &Value, index: usize, bones: usize, class: Class) -> Result<MeshInfo<'_>> {
    let starts = data.rows("m_remappingTableStarts");
    let table = data.rows("m_remappingTable");
    let remap = if let Some(start) = starts.get(index).and_then(Value::as_usize) {
        let end = starts
            .get(index + 1)
            .and_then(Value::as_usize)
            .unwrap_or(table.len());
        table
            .get(start..end)
            .ok_or(Error::Invalid("bone remap range"))?
    } else {
        &[]
    };
    Ok(MeshInfo {
        name: "",
        group_mask: mask(data, "m_refMeshGroupMasks", index, 0)?,
        lod_mask: mask(data, "m_refLODGroupMasks", index, 1)?,
        remap,
        bones,
        class,
    })
}
