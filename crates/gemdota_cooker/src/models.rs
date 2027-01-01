use std::collections::BTreeSet;

use super::{
    Install, Plan,
    fields::Fields,
    mesh::{self, MeshInfo},
};
use crate::{Error, Result};
use gemdota_assets::{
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
        read(install, resource, source, class, None, &mut plan)
    })
}

pub(super) fn read(
    install: &Install,
    resource: &Resource<'_>,
    source: Option<Link<SourceModel>>,
    class: Class,
    worn: Option<&BTreeSet<usize>>,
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
        .enumerate()
        .map(|(skin, group)| {
            let is_worn = worn.is_none_or(|worn| worn.contains(&skin));
            let materials = group
                .rows("m_materials")
                .iter()
                .filter(|_| is_worn || skin == 0)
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

/// Strip duplicate GPU mesh/editor blocks (`MBUF`, `MVTX`, `MIDX`, `VBIB`, `RED2`, `REDI`, `TBUF`)
/// from a `.vmdl_c` retained as [`SourceModel`], while keeping the block table indices intact
/// and preserving all animation, rig, attachment, physics, and morph blocks (`DATA`, `CTRL`,
/// `RERL`, `MDAT`, `ANIM`, `AGRP`, `ASEQ`, `PHYS`, `MRPH`).
///
/// Falls back to the unmodified input bytes if the resource uses legacy `NTRO` layout, has
/// trailing stream bytes, has nothing to strip, or fails round-trip rig/animation verification.
pub(super) fn strip_source_model(bytes: &[u8]) -> Vec<u8> {
    let Ok(resource) = Resource::parse(bytes) else {
        return bytes.to_vec();
    };
    if !resource.trailing().is_empty() {
        return bytes.to_vec();
    }
    let blocks = resource.blocks();
    let has_ntro = blocks.iter().any(|b| &b.kind == b"NTRO");
    if has_ntro {
        return bytes.to_vec();
    }
    let is_strippable = |kind: &[u8; 4]| {
        matches!(
            kind,
            b"MBUF" | b"MVTX" | b"MIDX" | b"VBIB" | b"RED2" | b"REDI" | b"TBUF"
        )
    };
    let strip_bytes: usize = blocks
        .iter()
        .filter(|b| is_strippable(&b.kind))
        .map(|b| b.size as usize)
        .sum();
    if strip_bytes == 0 {
        return bytes.to_vec();
    }

    // An empty block keeps the others at their index.
    let kept: Option<Vec<_>> = blocks
        .iter()
        .map(|block| {
            let bytes = if is_strippable(&block.kind) {
                &[]
            } else {
                resource.bytes(block).ok()?
            };
            Some((block.kind, bytes))
        })
        .collect();
    let Some(out) = kept.and_then(|kept| resource_file(resource.version(), &kept)) else {
        return bytes.to_vec();
    };

    // Every block that a reader of rigs or animations looks at is there byte for byte.
    let kept = Resource::parse(&out).is_ok_and(|reparsed| {
        blocks.len() == reparsed.blocks().len()
            && blocks.iter().zip(reparsed.blocks()).all(|(old, new)| {
                old.kind == new.kind
                    && (is_strippable(&old.kind)
                        || matches!(
                            (resource.bytes(old), reparsed.bytes(new)),
                            (Ok(old), Ok(new)) if old == new
                        ))
            })
    });
    if !kept {
        return bytes.to_vec();
    }
    out
}

/// The file of a resource that has these blocks. `None` if that is too long for its header.
pub(super) fn resource_file(version: u16, blocks: &[([u8; 4], &[u8])]) -> Option<Vec<u8>> {
    let header_len = 16usize;
    let table_len = blocks.len().saturating_mul(12);
    let block_bytes: usize = blocks
        .iter()
        .map(|(_, bytes)| bytes.len().next_multiple_of(16))
        .sum();
    let mut out = Vec::with_capacity(header_len + table_len + block_bytes + 16);
    out.extend_from_slice(&0u32.to_le_bytes()); // file_size (patched at end)
    out.extend_from_slice(&12u16.to_le_bytes()); // header_version
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes()); // block table offset relative to pos 8
    out.extend_from_slice(&u32::try_from(blocks.len()).ok()?.to_le_bytes());
    out.resize(header_len + table_len, 0);

    for (index, (kind, bytes)) in blocks.iter().enumerate() {
        if !bytes.is_empty() {
            out.resize(out.len().next_multiple_of(16), 0);
        }
        let entry = header_len + index * 12;
        let offset = u32::try_from(out.len() - (entry + 4)).ok()?;
        let size = u32::try_from(bytes.len()).ok()?;
        out[entry..entry + 4].copy_from_slice(kind);
        out[entry + 4..entry + 8].copy_from_slice(&offset.to_le_bytes());
        out[entry + 8..entry + 12].copy_from_slice(&size.to_le_bytes());
        out.extend_from_slice(bytes);
    }
    let file_size = u32::try_from(out.len()).ok()?;
    out[0..4].copy_from_slice(&file_size.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_source_model_zeros_mesh_buffers_and_preserves_block_indices() {
        let mut raw = Vec::new();
        let blocks: [([u8; 4], &[u8]); 4] = [
            (*b"RERL", b"rerl-data"),
            (*b"MBUF", &[0xAA; 4096]),
            (*b"DATA", b"data-payload"),
            (*b"MVTX", &[0xBB; 2048]),
        ];
        let header_len = 16usize;
        let table_len = blocks.len() * 12;
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(&12u16.to_le_bytes());
        raw.extend_from_slice(&6u16.to_le_bytes());
        raw.extend_from_slice(&8u32.to_le_bytes());
        raw.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        raw.resize(header_len + table_len, 0);
        for (i, (kind, payload)) in blocks.iter().enumerate() {
            let pos = header_len + i * 12;
            raw[pos..pos + 4].copy_from_slice(kind);
            let start = raw.len();
            raw.extend_from_slice(payload);
            raw[pos + 4..pos + 8].copy_from_slice(&((start - (pos + 4)) as u32).to_le_bytes());
            raw[pos + 8..pos + 12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        }
        let len = raw.len() as u32;
        raw[0..4].copy_from_slice(&len.to_le_bytes());

        let stripped = strip_source_model(&raw);
        assert!(stripped.len() < raw.len() / 20);
        let parsed = Resource::parse(&stripped).expect("stripped resource parses");
        assert_eq!(parsed.blocks().len(), 4);
        assert_eq!(parsed.blocks()[0].kind, *b"RERL");
        assert_eq!(parsed.bytes(&parsed.blocks()[0]).unwrap(), b"rerl-data");
        assert_eq!(parsed.blocks()[1].kind, *b"MBUF");
        assert_eq!(parsed.blocks()[1].size, 0);
        assert_eq!(parsed.blocks()[2].kind, *b"DATA");
        assert_eq!(parsed.bytes(&parsed.blocks()[2]).unwrap(), b"data-payload");
        assert_eq!(parsed.blocks()[3].kind, *b"MVTX");
        assert_eq!(parsed.blocks()[3].size, 0);
    }
}
