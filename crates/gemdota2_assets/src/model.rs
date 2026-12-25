//! Source-space geometry. Positions use 16 fractional bits in inches. Rest and inverse
//! bind transforms stay in authored bone order, Z up, quaternion XYZW.
use crate::{
    Error, Link, Material, Result, SourceModel, Tier,
    aligned::{BulkSlice, bundle_wire},
    schema::Id,
    wire::wire,
};

pub const MAX_GROUPS: usize = 4096;

#[derive(Clone, Debug)]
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
bundle_wire!(Model {
    source,
    bones,
    attachments,
    groups,
    default_mask,
    skins,
    switch_distances,
    @bulk meshes,
    cloth
});

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
pub struct Skin {
    pub name: String,
    pub materials: Vec<Link<Material>>,
}
wire!(Skin { name, materials });

#[derive(Clone, Debug)]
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
bundle_wire!(Mesh {
    name,
    lod_mask,
    group_mask,
    bindings,
    @bulk buffers,
    @bulk primitives,
    hitboxes,
    face
});

impl Mesh {
    /// Every vertex the face of this mesh can move, in order. They are numbered across its
    /// joined vertex buffers.
    #[must_use]
    pub fn face_vertices(&self) -> Vec<u32> {
        let targets = self.face.iter().flat_map(|face| &face.targets);
        let mut moved: Vec<u32> = targets
            .flat_map(|target| &target.deltas)
            .map(|delta| delta.vertex)
            .collect();
        moved.sort_unstable();
        moved.dedup();
        moved
    }

    /// The number the first vertex of a primitive's buffer has across the joined buffers.
    #[must_use]
    pub fn first_vertex(&self, primitive: &Primitive) -> u32 {
        let before = self.buffers.iter().take(usize::from(primitive.vertices));
        before.map(|buffer| buffer.positions.len() as u32).sum()
    }
}

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
pub struct Binding {
    pub bone: Option<u16>,
    /// Row-major Source 3×4.
    pub inverse: Option<[f32; 12]>,
}
wire!(Binding { bone, inverse });

/// Some authored model-local points exceed the gameplay coordinate range.
/// Choose one width per buffer and narrow only after the instance transform.
#[derive(Clone, Debug)]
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
    pub fn clear(&mut self) -> usize {
        match self {
            Self::Compact(v) => v.clear(),
            Self::Wide(v) => v.clear(),
        }
    }
    pub(crate) fn bulk_mut(&mut self) -> &mut crate::aligned::BulkBytes {
        match self {
            Self::Compact(v) => v.bulk_mut(),
            Self::Wide(v) => v.bulk_mut(),
        }
    }
    pub fn get(&self, index: usize) -> Option<[i64; 3]> {
        match self {
            Self::Compact(v) => v.get(index).map(|v| v.map(i64::from)),
            Self::Wide(v) => v.get(index).copied(),
        }
    }
}

crate::aligned::bundle_wire_enum!(Positions {
    0 => Compact(v),
    1 => Wide(v),
});

#[derive(Clone, Debug)]
pub struct VertexBuffer {
    pub positions: Positions,
    pub normals: BulkSlice<[f32; 3]>,
    pub tangents: BulkSlice<[f32; 4]>,
    pub attributes: Vec<Attribute>,
    pub skin: BulkSlice<Weights>,
    pub secondary: BulkSlice<Weights>,
}
bundle_wire!(VertexBuffer {
    @bulk positions,
    @bulk normals,
    @bulk tangents,
    @bulk attributes,
    @bulk skin,
    @bulk secondary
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

#[derive(Clone, Debug)]
pub struct Attribute {
    pub semantic: String,
    pub index: u32,
    pub values: BulkSlice<[f32; 4]>,
}
bundle_wire!(Attribute {
    semantic,
    index,
    @bulk values
});

#[derive(Clone, Debug)]
pub struct Primitive {
    pub vertices: u16,
    pub material: Link<Material>,
    pub indices: BulkSlice<u32>,
    pub tint: [f32; 4],
}
bundle_wire!(Primitive {
    vertices,
    material,
    @bulk indices,
    tint
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lod(u8);

impl Lod {
    pub fn bit(self) -> u8 {
        self.0
    }
}

/// What the name of a mesh group (`spear_@1_#&huskar_weapon`) says of it.
struct Selector<'a> {
    body: &'a str,
    choice: u64,
    /// The radix of a packed body index includes empty choices beyond the last representable
    /// visibility bit. Those choices set no mask bit.
    bit: u64,
}

impl Model {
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
    /// The meshes a level shows, each with the vertices its face can move and the number the first
    /// of them has among those of the whole level. Whoever moves a face and whoever draws it
    /// number its vertices alike by this.
    pub fn visible_faces(
        &self,
        level: Lod,
        mask: u64,
    ) -> impl Iterator<Item = (&Mesh, Vec<u32>, u32)> {
        let mut next = 0;
        self.visible(level, mask).map(move |mesh| {
            let moved = mesh.face_vertices();
            let first = next;
            next += moved.len() as u32;
            (mesh, moved, first)
        })
    }

    /// Whether any of it shows with the mesh groups of `mask`. A choice may be empty.
    #[must_use]
    pub fn shows(&self, mask: u64) -> bool {
        let finest = self.levels().next();
        finest.is_some_and(|level| self.visible(level, mask).next().is_some())
    }
    pub fn triangles(&self, level: Lod, mask: u64) -> usize {
        self.visible(level, mask)
            .flat_map(|mesh| &mesh.primitives)
            .map(|p| p.indices.len() / 3)
            .sum()
    }

    pub(crate) fn has_unreleased_blob(&self) -> bool {
        self.meshes.iter().any(|mesh| {
            mesh.buffers.iter().any(|vb| {
                !vb.positions.is_empty()
                    || !vb.normals.is_empty()
                    || !vb.tangents.is_empty()
                    || !vb.skin.is_empty()
                    || !vb.secondary.is_empty()
                    || vb.attributes.iter().any(|a| !a.values.is_empty())
            }) || mesh.primitives.iter().any(|p| !p.indices.is_empty())
        })
    }

    pub(crate) fn collect_bulk<'a>(&'a mut self, out: &mut Vec<&'a mut crate::aligned::BulkBytes>) {
        for mesh in &mut self.meshes {
            for vb in &mut mesh.buffers {
                for slice in [
                    vb.positions.bulk_mut(),
                    vb.normals.bulk_mut(),
                    vb.tangents.bulk_mut(),
                    vb.skin.bulk_mut(),
                    vb.secondary.bulk_mut(),
                ] {
                    if !slice.is_empty() {
                        out.push(slice);
                    }
                }
                for attr in &mut vb.attributes {
                    let s = attr.values.bulk_mut();
                    if !s.is_empty() {
                        out.push(s);
                    }
                }
            }
            for prim in &mut mesh.primitives {
                let s = prim.indices.bulk_mut();
                if !s.is_empty() {
                    out.push(s);
                }
            }
        }
    }

    /// Whether the vertices and indices were released. A model without any never had them.
    pub(crate) fn is_blob_released(&self) -> bool {
        self.meshes.iter().any(|mesh| !mesh.buffers.is_empty()) && !self.has_unreleased_blob()
    }

    /// Release CPU vertex and index bulk spans across all meshes while preserving bones,
    /// attachments, skins, hitboxes, cloth, and morph metadata.
    pub fn release_blobs(&mut self) -> usize {
        let mut freed = 0usize;
        for mesh in &mut self.meshes {
            for vb in &mut mesh.buffers {
                freed = freed
                    .saturating_add(vb.positions.clear())
                    .saturating_add(vb.normals.clear())
                    .saturating_add(vb.tangents.clear())
                    .saturating_add(vb.skin.clear())
                    .saturating_add(vb.secondary.clear());
                for attr in &mut vb.attributes {
                    freed = freed.saturating_add(attr.values.clear());
                }
            }
            for prim in &mut mesh.primitives {
                freed = freed.saturating_add(prim.indices.clear());
            }
        }
        freed
    }

    /// The skin that a particle picks by its number. It stays with the first where there is no such
    /// skin: the bombs of build 7029 that Techies throw pick the third of a model without any.
    #[must_use]
    pub fn picked_skin(&self, number: u32) -> u16 {
        let picked = u16::try_from(number).ok();
        let picked = picked.filter(|&skin| usize::from(skin) < self.skins.len());
        picked.unwrap_or(0)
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

    /// `mask` with a body group, counted in the order they are authored, at another of its
    /// choices. Unchanged when the model has no such group or choice.
    #[must_use]
    pub fn with_choice(&self, mask: u64, group: u32, choice: u32) -> u64 {
        let firsts = self
            .selectors()
            .flatten()
            .enumerate()
            .filter(|(index, own)| {
                let mut all = self.selectors().flatten();
                all.position(|other| other.body == own.body) == Some(*index)
            });
        let body = firsts.map(|(_, own)| own.body).nth(group as usize);
        body.map_or(mask, |body| self.turned(mask, body, u64::from(choice)))
    }

    /// `mask` with the body group that has this mesh group for a choice at that choice.
    /// Unchanged when none has.
    #[must_use]
    pub fn with_mesh_group(&self, mask: u64, index: u32) -> u64 {
        let wanted = 1_u64.checked_shl(index);
        let own = self
            .selectors()
            .flatten()
            .find(|own| Some(own.bit) == wanted);
        own.map_or(mask, |own| self.turned(mask, own.body, own.choice))
    }

    /// `mask` with the body group of this name at `choice`. Unchanged when it has no such choice.
    #[must_use]
    pub fn turned(&self, mask: u64, body: &str, choice: u64) -> u64 {
        let (mut every, mut chosen) = (0, None);
        for own in self.selectors().flatten().filter(|own| own.body == body) {
            every |= own.bit;
            if own.choice == choice {
                chosen = Some(chosen.unwrap_or(0) | own.bit);
            }
        }
        chosen.map_or(mask, |chosen| (mask & !every) | chosen)
    }

    /// The mesh groups that are choices of a body group, in authored order.
    fn selectors(&self) -> impl Iterator<Item = Result<Selector<'_>>> {
        self.groups.iter().zip(0..).filter_map(|(name, index)| {
            let (body, tag) = name.split_once("_@")?;
            let choice = tag.split_once("_#&").and_then(|(own, _)| own.parse().ok());
            Some(match choice {
                Some(choice) => Ok(Selector {
                    body,
                    choice,
                    bit: 1_u64.checked_shl(index).unwrap_or(0),
                }),
                None => Err(Error::Invalid("group selector")),
            })
        })
    }

    /// Resolve a legacy packed body index in the authored selector order.
    pub fn body_mask(&self, body: Option<u64>) -> Result<u64> {
        let Some(mut value) = body else {
            return Ok(self.default_mask);
        };
        let mut groups: Vec<(&str, std::collections::BTreeMap<u64, u64>)> = Vec::new();
        for selector in self.selectors() {
            let Selector { body, choice, bit } = selector?;
            let slot = groups
                .iter()
                .position(|(k, _)| *k == body)
                .unwrap_or_else(|| {
                    groups.push((body, std::collections::BTreeMap::new()));
                    groups.len() - 1
                });
            *groups[slot].1.entry(choice).or_default() |= bit;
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
            let total_vertices = self
                .buffers
                .iter()
                .try_fold(0usize, |acc, b| acc.checked_add(b.positions.len()))
                .ok_or(Error::Limit("model vertices"))?;
            face.validate(total_vertices)?;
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
        if self.attributes.len() > 64
            || [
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

#[cfg(test)]
mod tests {
    use super::*;

    fn with_skins(count: usize) -> Model {
        let skin = Skin {
            name: String::new(),
            materials: Vec::new(),
        };
        Model {
            source: None,
            bones: Vec::new(),
            attachments: Vec::new(),
            groups: Vec::new(),
            default_mask: 1,
            skins: vec![skin; count],
            switch_distances: Vec::new(),
            meshes: Vec::new(),
            cloth: None,
        }
    }

    #[test]
    fn a_particle_that_picks_a_skin_its_model_lacks_gets_the_first() {
        let picked =
            |skins| [0, 1, 2, u32::MAX].map(|number| with_skins(skins).picked_skin(number));
        assert_eq!(picked(0), [0; 4]);
        assert_eq!(picked(3), [0, 1, 2, 0]);
    }
}
