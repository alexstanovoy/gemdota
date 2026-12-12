//! The two buffer directory layouts used by compiled meshes feed one decoder.
use super::fields::Fields;
use crate::{Error, Result};
use heatel::{
    Budget, Resource,
    kv3::Value,
    meshopt,
    vbib::{Buffer, Field},
};

struct Stream<'a> {
    count: usize,
    stride: usize,
    fields: Vec<Field>,
    data: &'a [u8],
    meshopt: bool,
    zstd: bool,
}

impl Stream<'_> {
    fn decode(self, vertex: bool, budget: &mut Budget) -> Result<Buffer> {
        let Stream {
            count,
            stride,
            fields,
            mut data,
            meshopt,
            zstd,
        } = self;
        let size = count
            .checked_mul(stride)
            .filter(|&n| n <= 64 << 20 && stride > 0)
            .ok_or(Error::Limit("mesh stream"))?;
        budget.charge(size)?;
        let mut expanded;
        if zstd {
            budget.charge(size)?;
            expanded = vec![0; size];
            let mut decoder = ruzstd::decoding::FrameDecoder::new();
            decoder.set_max_window_size(64 << 20);
            let used = decoder
                .decode_all(data, &mut expanded)
                .map_err(|_| Error::Invalid("zstd mesh stream"))?;
            data = &expanded[..used];
        }
        let data = if meshopt {
            if vertex {
                meshopt::decode_vertex_buffer(data, count, stride)?
            } else {
                meshopt::decode_index_buffer(data, count, stride)?
            }
        } else if data.len() == size {
            data.to_vec()
        } else {
            return Err(Error::Invalid("mesh stream length"));
        };
        Ok(Buffer {
            count,
            stride,
            fields,
            data,
        })
    }
}

pub(super) fn read(
    resource: &Resource<'_>,
    desc: &Value,
    budget: &mut Budget,
) -> Result<(Vec<Buffer>, Vec<Buffer>)> {
    let index = desc
        .index("m_nVBIBBlock")
        .or_else(|| desc.index("vbib_block"));
    let block = if let Some(index) = index {
        Some(
            resource.bytes(
                resource
                    .blocks()
                    .get(index)
                    .ok_or(Error::Invalid("mesh buffer block"))?,
            )?,
        )
    } else if desc.get("m_sceneObjects").is_some() {
        resource.block(b"VBIB").or_else(|| resource.block(b"MBUF"))
    } else {
        None
    };
    if let Some(bytes) = block {
        let table = Table(bytes);
        return Ok((
            table.streams(0, true, budget)?,
            table.streams(8, false, budget)?,
        ));
    }
    let mut streams = |key, vertex| {
        let rows = desc.rows(key);
        if rows.len() > 1024 {
            return Err(Error::Limit("mesh streams"));
        }
        rows.iter()
            .map(|d| ctrl(resource, d, vertex, budget))
            .collect::<Result<Vec<_>>>()
    };
    Ok((
        streams("m_vertexBuffers", true)?,
        streams("m_indexBuffers", false)?,
    ))
}

fn ctrl(
    resource: &Resource<'_>,
    desc: &Value,
    vertex: bool,
    budget: &mut Budget,
) -> Result<Buffer> {
    let count = desc.number("m_nElementCount")?;
    let stride = desc.number("m_nElementSizeInBytes")?;
    let inline = desc.get("m_pData").and_then(Value::as_blob);
    let data = if let Some(data) = inline {
        data
    } else {
        let block = resource
            .blocks()
            .get(desc.number("m_nBlockIndex")?)
            .ok_or(Error::Invalid("mesh stream block"))?;
        resource.bytes(block)?
    };
    let flag = |name| desc.get(name).and_then(Value::as_bool) == Some(true);
    let layout = desc.rows("m_inputLayoutFields");
    if layout.len() > 64 {
        return Err(Error::Limit("mesh attributes"));
    }
    let fields = layout.iter().map(field).collect::<Result<_>>()?;
    Stream {
        count,
        stride,
        fields,
        data,
        meshopt: flag("m_bMeshoptCompressed")
            || inline.is_some() && count.checked_mul(stride) != Some(data.len()),
        zstd: flag("m_bCompressedZSTD"),
    }
    .decode(vertex, budget)
}

fn field(input: &Value) -> Result<Field> {
    let name = input
        .get("m_pSemanticName")
        .ok_or(Error::Invalid("attribute semantic"))?;
    let text = match name.as_str() {
        Some(text) => text,
        None => {
            let bytes = name.as_blob().ok_or(Error::Invalid("attribute name"))?;
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            std::str::from_utf8(&bytes[..end]).map_err(|_| Error::Invalid("semantic UTF-8"))?
        }
    };
    if text.len() > 128 {
        return Err(Error::Limit("attribute name"));
    }
    Ok(Field {
        semantic: text.to_ascii_uppercase(),
        index: u32::try_from(input.index("m_nSemanticIndex").unwrap_or(0))
            .map_err(|_| Error::Invalid("semantic index"))?,
        format: u32::try_from(input.number("m_Format")?)
            .map_err(|_| Error::Invalid("DXGI format"))?,
        offset: input.index("m_nOffset").unwrap_or(0),
    })
}

/// VBIB and MBUF use field-relative offsets in both the 24-byte buffer records
/// and the top-level directory. Verify every table span before walking it.
struct Table<'a>(&'a [u8]);

impl Table<'_> {
    fn word(&self, offset: usize) -> Result<u32> {
        let bytes = self
            .0
            .get(offset..)
            .and_then(|b| b.first_chunk())
            .ok_or(Error::Invalid("VBIB word"))?;
        Ok(u32::from_le_bytes(*bytes))
    }

    fn span(&self, offset: usize, stride: usize, limit: usize) -> Result<(usize, usize)> {
        let at = offset
            .checked_add(self.word(offset)? as usize)
            .ok_or(Error::Invalid("VBIB offset"))?;
        let count = self.word(offset + 4)? as usize;
        if count > limit
            || count
                .checked_mul(stride)
                .and_then(|n| at.checked_add(n))
                .is_none_or(|end| end > self.0.len())
        {
            return Err(Error::Invalid("VBIB span"));
        }
        Ok((at, count))
    }

    fn streams(&self, offset: usize, vertex: bool, budget: &mut Budget) -> Result<Vec<Buffer>> {
        let (base, count) = self.span(offset, 24, 1024)?;
        (0..count)
            .map(|i| {
                let at = base + i * 24;
                let count = self.word(at)? as usize;
                let flags = self.word(at + 4)?;
                let stride = (flags & 0x03ff_ffff) as usize;
                let (layout, fields) = self.span(at + 8, 56, 64)?;
                let fields = (0..fields)
                    .map(|i| self.field(layout + i * 56))
                    .collect::<Result<_>>()?;
                let (start, len) = self.span(at + 16, 1, 64 << 20)?;
                let compressed = count.saturating_mul(stride) > len;
                Stream {
                    count,
                    stride,
                    fields,
                    data: &self.0[start..start + len],
                    meshopt: compressed && flags & 0x0400_0000 == 0,
                    zstd: compressed && flags & 0x0800_0000 != 0,
                }
                .decode(vertex, budget)
            })
            .collect()
    }

    fn field(&self, at: usize) -> Result<Field> {
        let bytes = &self.0[at..at + 32];
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(32);
        let text =
            std::str::from_utf8(&bytes[..end]).map_err(|_| Error::Invalid("VBIB semantic"))?;
        Ok(Field {
            semantic: text.to_ascii_uppercase(),
            index: self.word(at + 32)?,
            format: self.word(at + 36)?,
            offset: self.word(at + 40)? as usize,
        })
    }
}
