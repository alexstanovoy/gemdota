use super::*;

impl Reader<'_> {
    pub(super) fn vertex_maps(&self) -> Result<Vec<VertexMap>> {
        let raw = self.list("m_VertexMapValues")?;
        let mut remaining = raw.len();
        self.list("m_VertexMaps")?
            .iter()
            .map(|row| {
                let offset = integer(field(row, "nMapOffset")?)?;
                let size = integer(field(row, "nVertexCount")?)?;
                let start = integer(field(row, "nVertexBase")?)?;
                if size > remaining || start > self.count || size > self.count - start {
                    return Err("cloth vertex map exceeds node count".into());
                }
                remaining -= size;
                let bytes = raw
                    .get(offset..)
                    .and_then(|slice| slice.get(..size))
                    .ok_or("short cloth vertex map")?;
                let values = bytes
                    .iter()
                    .map(|byte| {
                        u8::try_from(integer(byte)?)
                            .map_err(|_| "cloth vertex map value exceeds byte range".to_owned())
                    })
                    .collect::<Result<_>>()?;
                let hash = field(row, "nNameHash")?
                    .as_i64()
                    .ok_or("invalid vertex map token")? as u32;
                Ok(VertexMap {
                    start,
                    hash,
                    values,
                })
            })
            .collect()
    }

    pub(super) fn filter(&self, row: &Value, map_count: usize) -> Result<Filter> {
        let mask = row
            .get("nCollisionMask")
            .map(integer)
            .transpose()?
            .unwrap_or(65535);
        let index = row
            .get("nVertexMapIndex")
            .map(integer)
            .transpose()?
            .unwrap_or(65535);
        let map = (index != 65535).then_some(index);
        if map.is_some_and(|i| i >= map_count) {
            return Err("invalid collider vertex map".into());
        }
        Ok(Filter {
            mask: u16::try_from(mask).map_err(|_| "invalid collider mask")?,
            map,
        })
    }

    pub(super) fn boxes(&self, map_count: usize) -> Result<Vec<BoxCollider>> {
        let boxes = self.list("m_BoxRigids")?;
        if boxes.len() * self.count > 1 << 20 {
            return Err("cloth box budget exceeded".into());
        }
        boxes
            .iter()
            .map(|b| {
                let (center, rotation) = transform(field(b, "tmFrame2")?)?;
                let size = vector(array(b, "vSize")?)?;
                if size.min_element() < 0.0 {
                    return Err("negative cloth box size".into());
                }
                Ok(BoxCollider {
                    node: self.index(b, "nNode")?,
                    center,
                    rotation,
                    half_size: size * 0.5,
                    filter: self.filter(b, map_count)?,
                })
            })
            .collect()
    }
}
