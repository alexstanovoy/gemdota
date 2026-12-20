//! Source-space geometry. Positions use 16 fractional bits in inches. Rest and inverse
//! bind transforms stay in authored bone order, Z up, quaternion XYZW.
use crate::{
    Error, Link, Material, Result, SourceModel, Tier,
    aligned::{AlignedBuf, BulkBuilder, BulkSlice},
    schema::Id,
    wire::{Reader, Shape, Wire, shape_combine, shape_struct, wire},
};

pub const MAX_GROUPS: usize = 4096;

#[derive(Debug)]
pub struct Model {
    pub source: Option<Link<SourceModel>>,
    pub bones: Vec<Bone>,
    pub attachments: Vec<Attachment>,
    pub groups: Vec<String>,
    pub default_mask: u64,
    pub skins: Vec<Skin>,
    /// Verbatim model data. The switch values are not known camera distances.
    pub switch_distances: Vec<f32>,
    pub meshes: Vec<Mesh>,
    pub cloth: Option<crate::deform::Cloth>,
}
wire!(Model {
    source,
    bones,
    attachments,
    groups,
    default_mask,
    skins,
    switch_distances,
    meshes,
    cloth
});

#[derive(Debug)]
pub struct Bone {
    pub name: String,
    pub parent: Option<u16>,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: f32,
    pub flags: u64,
}
wire!(Bone {
    name,
    parent,
    position,
    rotation,
    scale,
    flags
});

#[derive(Debug)]
pub struct Attachment {
    pub name: String,
    pub ignore_rotation: bool,
    pub influences: Vec<Influence>,
}
wire!(Attachment {
    name,
    ignore_rotation,
    influences
});

#[derive(Debug)]
pub struct Influence {
    pub name: String,
    pub bone: Option<u16>,
    pub weight: f32,
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub root_transform: bool,
}
wire!(Influence {
    name,
    bone,
    weight,
    position,
    rotation,
    root_transform
});

#[derive(Debug)]
pub struct Skin {
    pub name: String,
    pub materials: Vec<Link<Material>>,
}
wire!(Skin { name, materials });

#[derive(Debug)]
pub struct Mesh {
    pub name: String,
    pub lod_mask: u64,
    /// Zero means unconditional.
    pub group_mask: u64,
    pub bindings: Vec<Binding>,
    pub buffers: Vec<VertexBuffer>,
    pub primitives: Vec<Primitive>,
    pub hitboxes: Vec<Hitbox>,
    pub face: Option<crate::deform::Face>,
}
wire!(Mesh {
    name,
    lod_mask,
    group_mask,
    bindings,
    buffers,
    primitives,
    hitboxes,
    face
});

#[derive(Debug)]
pub struct Hitbox {
    pub set: String,
    pub name: String,
    pub bone: String,
    pub corners: [[i32; 3]; 2],
    pub radius: i32,
    pub shape: u32,
    pub group: i32,
    pub translation_only: bool,
}
wire!(Hitbox {
    set,
    name,
    bone,
    corners,
    radius,
    shape,
    group,
    translation_only
});

impl Hitbox {
    /// MDAT may store either corner first on any axis. Keep endpoint order
    /// separately because it also describes non-box shapes.
    pub fn ordered_corners(&self) -> [[i32; 3]; 2] {
        let [a, b] = self.corners;
        [
            std::array::from_fn(|i| a[i].min(b[i])),
            std::array::from_fn(|i| a[i].max(b[i])),
        ]
    }
}

#[derive(Debug)]
pub struct Binding {
    pub bone: Option<u16>,
    /// Row-major Source 3×4.
    pub inverse: Option<[f32; 12]>,
}
wire!(Binding { bone, inverse });

/// Some authored model-local points exceed the gameplay coordinate range.
/// Choose one width per buffer and narrow only after the instance transform.
#[derive(Debug)]
pub enum Positions {
    Compact(BulkSlice<[i32; 3]>),
    Wide(BulkSlice<[i64; 3]>),
}

impl Positions {
    pub fn len(&self) -> usize {
        match self {
            Self::Compact(v) => v.len(),
            Self::Wide(v) => v.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Compact(v) => v.byte_len(),
            Self::Wide(v) => v.byte_len(),
        }
    }
    pub fn get(&self, index: usize) -> Option<[i64; 3]> {
        match self {
            Self::Compact(v) => v.get(index).map(|v| v.map(i64::from)),
            Self::Wide(v) => v.get(index).copied(),
        }
    }

    fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
        match self {
            Self::Compact(v) => {
                false.write(meta);
                v.write_bundle(meta, bulk)
            }
            Self::Wide(v) => {
                true.write(meta);
                v.write_bundle(meta, bulk)
            }
        }
    }

    fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
        Ok(if bool::read(meta)? {
            Self::Wide(BulkSlice::read_bundle(meta, bulk)?)
        } else {
            Self::Compact(BulkSlice::read_bundle(meta, bulk)?)
        })
    }
}

impl Wire for Positions {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Compact(v) => {
                false.write(out);
                v.write(out);
            }
            Self::Wide(v) => {
                true.write(out);
                v.write(out);
            }
        }
    }
    fn read(input: &mut Reader<'_>) -> crate::wire::Result<Self> {
        Ok(if bool::read(input)? {
            Self::Wide(Wire::read(input)?)
        } else {
            Self::Compact(Wire::read(input)?)
        })
    }
}

#[derive(Debug)]
pub struct VertexBuffer {
    pub positions: Positions,
    pub normals: BulkSlice<[f32; 3]>,
    pub tangents: BulkSlice<[f32; 4]>,
    pub attributes: Vec<Attribute>,
    pub skin: BulkSlice<Weights>,
    pub secondary: BulkSlice<Weights>,
}
wire!(VertexBuffer {
    positions,
    normals,
    tangents,
    attributes,
    skin,
    secondary
});

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, bytemuck::Zeroable, bytemuck::Pod)]
pub struct Weights {
    /// Model bone indices after applying the mesh remap.
    pub joints: [u16; 4],
    /// Sum across both sets is exactly 32768 for a skinned vertex.
    pub weights: [u16; 4],
}
const _: () = assert!(size_of::<Weights>() == 16);
wire!(Weights { joints, weights });

#[derive(Debug)]
pub struct Attribute {
    pub semantic: String,
    pub index: u32,
    pub values: BulkSlice<[f32; 4]>,
}
wire!(Attribute {
    semantic,
    index,
    values
});

#[derive(Debug)]
pub struct Primitive {
    pub vertices: u16,
    pub material: Link<Material>,
    pub indices: BulkSlice<u32>,
    pub tint: [f32; 4],
}
wire!(Primitive {
    vertices,
    material,
    indices,
    tint
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lod(u8);

impl Lod {
    pub fn bit(self) -> u8 {
        self.0
    }
}

impl Model {
    pub(crate) fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
        self.source.write(meta);
        self.bones.write(meta);
        self.attachments.write(meta);
        self.groups.write(meta);
        self.default_mask.write(meta);
        self.skins.write(meta);
        self.switch_distances.write(meta);
        u32::try_from(self.meshes.len())
            .map_err(|_| Error::Limit("model meshes"))?
            .write(meta);
        for mesh in &self.meshes {
            mesh.write_bundle(meta, bulk)?;
        }
        self.cloth.write(meta);
        Ok(())
    }

    pub(crate) fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
        let source = Wire::read(meta)?;
        let bones = Wire::read(meta)?;
        let attachments = Wire::read(meta)?;
        let groups = Wire::read(meta)?;
        let default_mask = Wire::read(meta)?;
        let skins = Wire::read(meta)?;
        let switch_distances = Wire::read(meta)?;
        let mesh_count = u32::read(meta)? as usize;
        if mesh_count > 512 {
            return Err(Error::Invalid("model table size or LOD switches"));
        }
        meta.reserve::<Mesh>(mesh_count)?;
        let mut meshes = Vec::with_capacity(mesh_count);
        for _ in 0..mesh_count {
            meshes.push(Mesh::read_bundle(meta, bulk)?);
        }
        let cloth = Wire::read(meta)?;
        Ok(Self {
            source,
            bones,
            attachments,
            groups,
            default_mask,
            skins,
            switch_distances,
            meshes,
            cloth,
        })
    }

    pub fn levels(&self) -> impl Iterator<Item = Lod> {
        let mask = self.meshes.iter().fold(0, |mask, m| mask | m.lod_mask);
        (0..64).filter(move |i| mask & (1u64 << i) != 0).map(Lod)
    }
    pub fn visible(&self, level: Lod, mask: u64) -> impl Iterator<Item = &Mesh> {
        self.meshes.iter().filter(move |mesh| {
            mesh.lod_mask & (1u64 << level.0) != 0
                && (mesh.group_mask == 0 || mesh.group_mask & mask != 0)
        })
    }
    pub fn triangles(&self, level: Lod, mask: u64) -> usize {
        self.visible(level, mask)
            .flat_map(|mesh| &mesh.primitives)
            .map(|p| p.indices.len() / 3)
            .sum()
    }

    pub fn material(&self, primitive: &Primitive, skin: usize) -> Option<Link<Material>> {
        if skin == 0 {
            return Some(primitive.material);
        }
        let group = self.skins.get(skin)?;
        let slot = self
            .skins
            .first()?
            .materials
            .iter()
            .position(|&id| id == primitive.material);
        Some(
            slot.and_then(|slot| group.materials.get(slot).copied())
                .unwrap_or(primitive.material),
        )
    }

    /// Resolve a legacy packed body index in the authored selector order.
    pub fn body_mask(&self, body: Option<u64>) -> Result<u64> {
        let Some(mut value) = body else {
            return Ok(self.default_mask);
        };
        let mut groups: Vec<(&str, std::collections::BTreeMap<u64, u64>)> = Vec::new();
        for (bit, name) in self.groups.iter().enumerate() {
            let Some((key, tag)) = name.split_once("_@") else {
                continue;
            };
            let choice = tag
                .split_once("_#&")
                .and_then(|(s, _)| s.parse::<u64>().ok())
                .ok_or(Error::Invalid("group selector"))?;
            let slot = groups
                .iter()
                .position(|(k, _)| *k == key)
                .unwrap_or_else(|| {
                    groups.push((key, std::collections::BTreeMap::new()));
                    groups.len() - 1
                });
            // The selector radix includes empty choices beyond the last
            // representable visibility bit. Those choices set no mask bit.
            let flag = 1_u64.checked_shl(bit as u32).unwrap_or(0);
            *groups[slot].1.entry(choice).or_default() |= flag;
        }
        let mut mask = self.default_mask;
        for (_, choices) in groups {
            let n = choices.len() as u64;
            if choices.keys().copied().ne(0..n) {
                return Err(Error::Invalid("non-contiguous group choices"));
            }
            for bits in choices.values() {
                mask &= !bits;
            }
            mask |= choices[&(value % n)];
            value /= n;
        }
        if value != 0 {
            return Err(Error::Invalid("unavailable body choice"));
        }
        Ok(mask)
    }

    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        if self.groups.len() > MAX_GROUPS
            || self.switch_distances.len() > 64
            || self.meshes.len() > 512
            || self.bones.len() > 4096
            || self.attachments.len() > 256
            || self.skins.len() > 256
            || !finite(&self.switch_distances)
        {
            return Err(Error::Invalid("model table size or LOD switches"));
        }
        let bones = self.bones.len();
        if let Some(cloth) = &self.cloth {
            cloth.validate(bones)?;
        }
        for (i, bone) in self.bones.iter().enumerate() {
            if bone.parent.is_some_and(|p| usize::from(p) >= i)
                || !finite(&bone.position)
                || !finite(&bone.rotation)
                || !bone.scale.is_finite()
                || bone.scale <= 0.0
            {
                return Err(Error::Invalid("skeleton"));
            }
        }
        for socket in &self.attachments {
            if socket.influences.len() > 3
                || socket.influences.iter().any(|v| {
                    v.bone.is_some_and(|b| usize::from(b) >= bones)
                        || !finite(&v.position)
                        || !finite(&v.rotation)
                        || !v.weight.is_finite()
                        || v.weight < 0.0
                })
            {
                return Err(Error::Invalid("attachment"));
            }
        }
        let mut refs: Vec<Id> = self.source.into_iter().map(Link::id).collect();
        for group in &self.skins {
            if group.materials.len() > 8192 {
                return Err(Error::Limit("skin materials"));
            }
            refs.extend(group.materials.iter().map(|m| m.id()));
        }
        for mesh in &self.meshes {
            mesh.validate(bones)?;
            refs.extend(mesh.primitives.iter().map(|p| p.material.id()));
        }
        Ok(refs)
    }
}

fn finite(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite())
}

impl Mesh {
    fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
        self.name.write(meta);
        self.lod_mask.write(meta);
        self.group_mask.write(meta);
        self.bindings.write(meta);
        u32::try_from(self.buffers.len())
            .map_err(|_| Error::Limit("model vertex buffers"))?
            .write(meta);
        for buffer in &self.buffers {
            buffer.write_bundle(meta, bulk)?;
        }
        u32::try_from(self.primitives.len())
            .map_err(|_| Error::Limit("model primitives"))?
            .write(meta);
        for prim in &self.primitives {
            prim.vertices.write(meta);
            prim.material.write(meta);
            prim.indices.write_bundle(meta, bulk)?;
            prim.tint.write(meta);
        }
        self.hitboxes.write(meta);
        self.face.write(meta);
        Ok(())
    }

    fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
        let name = Wire::read(meta)?;
        let lod_mask = Wire::read(meta)?;
        let group_mask = Wire::read(meta)?;
        let bindings = Wire::read(meta)?;
        let buf_count = u32::read(meta)? as usize;
        if buf_count > 1024 {
            return Err(Error::Invalid("mesh binding"));
        }
        meta.reserve::<VertexBuffer>(buf_count)?;
        let mut buffers = Vec::with_capacity(buf_count);
        for _ in 0..buf_count {
            buffers.push(VertexBuffer::read_bundle(meta, bulk)?);
        }
        let prim_count = u32::read(meta)? as usize;
        if prim_count > 8192 {
            return Err(Error::Invalid("mesh binding"));
        }
        meta.reserve::<Primitive>(prim_count)?;
        let mut primitives = Vec::with_capacity(prim_count);
        for _ in 0..prim_count {
            primitives.push(Primitive {
                vertices: Wire::read(meta)?,
                material: Wire::read(meta)?,
                indices: BulkSlice::read_bundle(meta, bulk)?,
                tint: Wire::read(meta)?,
            });
        }
        let hitboxes = Wire::read(meta)?;
        let face = Wire::read(meta)?;
        Ok(Self {
            name,
            lod_mask,
            group_mask,
            bindings,
            buffers,
            primitives,
            hitboxes,
            face,
        })
    }

    fn validate(&self, bones: usize) -> Result<()> {
        if self.buffers.len() > 1024
            || self.primitives.len() > 8192
            || self.bindings.iter().any(|v| {
                v.bone.is_some_and(|b| usize::from(b) >= bones)
                    || v.inverse.is_some_and(|m| !finite(&m))
            })
        {
            return Err(Error::Invalid("mesh binding"));
        }
        for buffer in &self.buffers {
            buffer.validate(bones)?;
        }
        for primitive in &self.primitives {
            let buffer = self
                .buffers
                .get(primitive.vertices as usize)
                .ok_or(Error::Invalid("vertex buffer index"))?;
            if !primitive.indices.len().is_multiple_of(3)
                || !finite(&primitive.tint)
                || primitive
                    .indices
                    .iter()
                    .any(|&i| i as usize >= buffer.positions.len())
            {
                return Err(Error::Invalid("mesh primitive"));
            }
        }
        if let Some(face) = &self.face {
            face.validate(self.buffers.iter().map(|b| b.positions.len()).sum())?;
        }
        for hitbox in &self.hitboxes {
            if hitbox.radius < 0 {
                return Err(Error::Invalid("hitbox radius"));
            }
        }
        Ok(())
    }
}

impl VertexBuffer {
    fn write_bundle(&self, meta: &mut Vec<u8>, bulk: &mut BulkBuilder) -> Result<()> {
        self.positions.write_bundle(meta, bulk)?;
        self.normals.write_bundle(meta, bulk)?;
        self.tangents.write_bundle(meta, bulk)?;
        u32::try_from(self.attributes.len())
            .map_err(|_| Error::Limit("vertex attributes"))?
            .write(meta);
        for attr in &self.attributes {
            attr.semantic.write(meta);
            attr.index.write(meta);
            attr.values.write_bundle(meta, bulk)?;
        }
        self.skin.write_bundle(meta, bulk)?;
        self.secondary.write_bundle(meta, bulk)?;
        Ok(())
    }

    fn read_bundle(meta: &mut Reader<'_>, bulk: &AlignedBuf) -> Result<Self> {
        let positions = Positions::read_bundle(meta, bulk)?;
        let normals = BulkSlice::read_bundle(meta, bulk)?;
        let tangents = BulkSlice::read_bundle(meta, bulk)?;
        let attr_count = u32::read(meta)? as usize;
        if attr_count > 64 {
            return Err(Error::Invalid("vertex attributes"));
        }
        meta.reserve::<Attribute>(attr_count)?;
        let mut attributes = Vec::with_capacity(attr_count);
        for _ in 0..attr_count {
            attributes.push(Attribute {
                semantic: Wire::read(meta)?,
                index: Wire::read(meta)?,
                values: BulkSlice::read_bundle(meta, bulk)?,
            });
        }
        let skin = BulkSlice::read_bundle(meta, bulk)?;
        let secondary = BulkSlice::read_bundle(meta, bulk)?;
        Ok(Self {
            positions,
            normals,
            tangents,
            attributes,
            skin,
            secondary,
        })
    }

    pub fn position_q16(&self, index: usize) -> Option<[i32; 3]> {
        let [x, y, z] = self.positions.get(index)?;
        Some([
            i32::try_from(x).ok()?,
            i32::try_from(y).ok()?,
            i32::try_from(z).ok()?,
        ])
    }

    fn validate(&self, bones: usize) -> Result<()> {
        let n = self.positions.len();
        if [
            self.normals.len(),
            self.tangents.len(),
            self.skin.len(),
            self.secondary.len(),
        ]
        .iter()
        .any(|&len| len != 0 && len != n)
            || !finite(self.normals.as_flattened())
            || !finite(self.tangents.as_flattened())
            || !self.secondary.is_empty() && self.skin.is_empty()
            || self
                .attributes
                .iter()
                .any(|a| a.values.len() != n || !finite(a.values.as_flattened()))
        {
            return Err(Error::Invalid("vertex attributes"));
        }
        for (i, primary) in self.skin.iter().enumerate() {
            let mut sum = 0u32;
            for row in std::iter::once(primary).chain(self.secondary.get(i)) {
                if row.joints.iter().any(|&b| usize::from(b) >= bones) {
                    return Err(Error::Invalid("skin joint"));
                }
                sum += row.weights.iter().copied().map(u32::from).sum::<u32>();
            }
            if sum != 32768 {
                return Err(Error::Invalid("skin weight sum"));
            }
        }
        Ok(())
    }
}

pub(crate) const MODEL_FAMILY_SHAPE: [u8; 32] = shape_combine(
    "gemdota2.model.v13",
    &[
        Model::SHAPE,
        Bone::SHAPE,
        Attachment::SHAPE,
        Influence::SHAPE,
        Skin::SHAPE,
        Mesh::SHAPE,
        Hitbox::SHAPE,
        Binding::SHAPE,
        VertexBuffer::SHAPE,
        Weights::SHAPE,
        Attribute::SHAPE,
        Primitive::SHAPE,
        shape_struct(
            "ModelBundle",
            &[
                "positions_span",
                "normals_span",
                "tangents_span",
                "attrs_span",
                "skin_span",
                "secondary_span",
                "indices_span",
            ],
        ),
    ],
);
