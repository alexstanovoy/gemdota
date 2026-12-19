//! Decode the original Source-space streams for every selected mesh. The
//! model exporter converts to glTF coordinates and selects one LOD.
use super::fields::{fixed, wide};
use crate::{Error, Result};
use gemdota2_assets::model::{Attribute, Binding, Positions, VertexBuffer, Weights};
use heatel::{
    Budget,
    vbib::{Buffer, Field},
};

/// A resolved binding is the set of vertex streams plus their byte offsets.
pub(super) fn vertices(
    buffers: &[Buffer],
    streams: &[(usize, usize)],
    bindings: &[Binding],
    weight_count: usize,
    budget: &mut Budget,
) -> Result<VertexBuffer> {
    let mut vertices = VertexBuffer {
        positions: Positions::Compact(vec![]),
        normals: vec![],
        tangents: vec![],
        attributes: vec![],
        skin: vec![],
        secondary: vec![],
    };
    let mut joints = None;
    let mut weights = None;
    for &(index, offset) in streams {
        let buffer = buffers
            .get(index)
            .ok_or(Error::Invalid("vertex stream index"))?;
        if !offset.is_multiple_of(buffer.stride) || offset > buffer.data.len() {
            return Err(Error::Invalid("vertex stream offset"));
        }
        let skip = offset / buffer.stride;
        for field in &buffer.fields {
            budget.charge_slots::<[f32; 8]>(buffer.count)?;
            match field.semantic.as_str() {
                "POSITION" => {
                    let values = buffer.floats(field)?;
                    let values = &values[skip..];
                    if values
                        .iter()
                        .any(|p| p[..3].iter().any(|v| !(-32768.0..32768.0).contains(v)))
                    {
                        budget.charge_slots::<[i64; 3]>(values.len())?;
                        vertices.positions = Positions::Wide(
                            values
                                .iter()
                                .map(|&[x, y, z, _]| Ok([wide(x, 16)?, wide(y, 16)?, wide(z, 16)?]))
                                .collect::<Result<_>>()?,
                        );
                    } else {
                        vertices.positions = Positions::Compact(
                            values
                                .iter()
                                .map(|&[x, y, z, _]| super::fields::position([x, y, z]))
                                .collect::<Result<_>>()?,
                        );
                    }
                }
                "NORMAL" => {
                    let (normals, tangents) = buffer.normals_tangents(field)?;
                    vertices.normals = normals.into_iter().skip(skip).collect();
                    if let Some(tangents) = tangents {
                        vertices.tangents = tangents.into_iter().skip(skip).collect();
                    }
                }
                "TANGENT" => {
                    vertices.tangents = buffer.floats(field)?.into_iter().skip(skip).collect()
                }
                "BLENDINDICES" => joints = Some((buffer, field, skip)),
                "BLENDWEIGHT" | "BLENDWEIGHTS" => weights = Some((buffer, field, skip)),
                _ => vertices.attributes.push(Attribute {
                    semantic: field.semantic.clone(),
                    index: field.index,
                    values: buffer.floats(field)?.into_iter().skip(skip).collect(),
                }),
            }
        }
    }
    if weight_count != 0
        && let Some(indices) = joints
    {
        apply_skin(&mut vertices, bindings, indices, weights, weight_count)?;
    }
    Ok(vertices)
}

type Column<'a> = (&'a Buffer, &'a Field, usize);

fn read8(
    (buffer, field, skip): Column<'_>,
    width: usize,
) -> Result<impl Iterator<Item = [u16; 8]>> {
    let size = width * 8;
    if field
        .offset
        .checked_add(size)
        .is_none_or(|end| end > buffer.stride)
    {
        return Err(Error::Invalid("wide blend column"));
    }
    let offset = field.offset;
    Ok(buffer
        .data
        .chunks_exact(buffer.stride)
        .skip(skip)
        .map(move |row| {
            std::array::from_fn(|i| {
                let pos = offset + i * width;
                if width == 1 {
                    u16::from(row[pos])
                } else {
                    u16::from_le_bytes([row[pos], row[pos + 1]])
                }
            })
        }))
}

fn apply_skin(
    vertices: &mut VertexBuffer,
    bindings: &[Binding],
    indices: Column<'_>,
    weights: Option<Column<'_>>,
    count: usize,
) -> Result<()> {
    let (buffer, field, skip) = indices;
    let n = vertices.positions.len();
    let wide = matches!(field.format, 12 | 4); // Source packs eight joints into four UINT16/SINT32 components.
    if count > 8
        || count > 4 && !wide
        || n != buffer.count - skip
        || weights.is_some_and(|(b, _, s)| n != b.count - s)
    {
        return Err(Error::Invalid("skin stream shape"));
    }
    let joints = if wide {
        read8(indices, if field.format == 12 { 1 } else { 2 })?.collect::<Vec<_>>()
    } else {
        buffer
            .joints(field)?
            .into_iter()
            .skip(skip)
            .map(|[a, b, c, d]| [a, b, c, d, 0, 0, 0, 0])
            .collect()
    };
    let mut values = match weights {
        Some(column) if wide && column.1.format == 11 => read8(column, 1)?
            .map(|v| v.map(|x| x as u32))
            .collect::<Vec<_>>(),
        Some((buffer, field, skip)) if !wide => buffer
            .floats(field)?
            .into_iter()
            .skip(skip)
            .map(|v| {
                let mut weights = [0_u32; 8];
                for (slot, value) in weights.iter_mut().zip(v) {
                    if !(0.0..=1.0).contains(&value) {
                        return Err(Error::Invalid("vertex weight"));
                    }
                    *slot = fixed(value, 24)? as u32;
                }
                Ok(weights)
            })
            .collect::<Result<_>>()?,
        Some(_) => return Err(Error::Invalid("wide weights")),
        None => vec![std::array::from_fn(|i| u32::from(i < count)); n],
    };
    vertices.skin.reserve(n);
    if wide {
        vertices.secondary.reserve(n);
    }
    for (joints, row) in joints.into_iter().zip(&mut values) {
        let [first, second] = normalize(bindings, joints, row)?;
        vertices.skin.push(first);
        if wide {
            vertices.secondary.push(second);
        }
    }
    Ok(())
}

// Quantize cumulative weights. Telescoping differences sum exactly to one.
fn normalize(bindings: &[Binding], indices: [u16; 8], weights: &[u32; 8]) -> Result<[Weights; 2]> {
    let total: u64 = weights.iter().copied().map(u64::from).sum();
    if total == 0 {
        return Err(Error::Invalid("zero skin weights"));
    }
    let mut sets = [Weights::default(); 2];
    let mut sum = 0;
    let mut previous = 0;
    for (i, weight) in weights.iter().copied().enumerate() {
        if weight == 0 {
            continue;
        }
        let joint = bindings
            .get(indices[i] as usize)
            .and_then(|entry| entry.bone)
            .ok_or(Error::Invalid("unmapped joint"))?;
        sum += u64::from(weight);
        let scaled = (sum * 32768 + total / 2) / total;
        sets[i / 4].joints[i % 4] = joint;
        sets[i / 4].weights[i % 4] = (scaled - previous) as u16;
        previous = scaled;
    }
    Ok(sets)
}
