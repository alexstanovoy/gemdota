//! Cold conversion of validated pack records. A missing shader input excludes
//! the model. No registry paths, archive reads or texture decoding at draw time.
use crate::{
    Bone, Epoch, Error, Image, MaterialId, Model, ModelId, Overlay, Page, Part, Scene, Vertex,
    material::Surfaces,
};
use gemdota2_assets::{self as asset, AssetState, Assets, Link, Pack, model::Lod};
use gemdota2_gpu_types::FrameHeader;
use std::{borrow::Cow, collections::BTreeMap};

impl Bone {
    /// Model × inverse-bind, column-major input to row-major Q16.16 storage.
    pub fn from_columns(matrix: [[f32; 4]; 4]) -> Result<Self, Error> {
        let mut rows = [[0; 4]; 3];
        for (i, column) in matrix.into_iter().enumerate() {
            for (row, v) in rows.iter_mut().zip(column) {
                let value = (v * 65536.).round();
                if !(-2147483648.0..2147483648.0).contains(&value) {
                    return Err(Error::Invalid("skin matrix range"));
                }
                row[i] = value as i32;
            }
        }
        Ok(Self(rows))
    }
}

struct Indexed<'a> {
    vertices: Vec<Vertex>,
    indices: Cow<'a, [u32]>,
    material: MaterialId,
}
struct Pool<'a> {
    capacity: u32,
    bones: u32,
    parts: Vec<Indexed<'a>>,
}

/// A host-owned staging plan. Release after device admission.
pub struct Upload<'a> {
    surfaces: Surfaces<'a>,
    pools: Vec<Pool<'a>>,
}

impl<'a> Upload<'a> {
    pub fn new(pack: &'a Pack, assets: &'a Assets, max_bytes: usize) -> Self {
        let mut surfaces = Surfaces::new(pack, assets);
        surfaces.remaining = max_bytes;
        Self {
            surfaces,
            pools: Vec::new(),
        }
    }

    /// Supply the world's flow map texture so water shaders compile cleanly.
    #[must_use]
    pub fn with_water_flow(mut self, flow: asset::Link<asset::Texture>) -> Self {
        self.surfaces = self.surfaces.with_water_flow(flow);
        self
    }

    /// Renderer draw-call ceiling (shadow + opaque + water + transparent + particles + overlay).
    #[must_use]
    pub const fn max_draws() -> usize {
        crate::geometry::MAX_DRAWS
    }

    /// Exact draw-bucket count across currently staged model pools (including shadow buckets).
    #[must_use]
    pub fn bucket_count(&self) -> usize {
        self.pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| 1 + usize::from(self.surfaces.material_at(part.material).casts_shadow))
            .sum()
    }

    /// Bake resident placements of a cooked `World` (terrain, water, static props)
    /// into a single static world `ModelId` grouped by material, staying within
    /// `max_buckets` and the device's `max_buffer_bytes` vertex/index buffer limit.
    /// Any missing model or unsupported material is skipped cleanly.
    pub fn world(
        &mut self,
        world: &'a asset::World,
        max_buckets: usize,
        max_buffer_bytes: u64,
    ) -> Result<Option<ModelId>, Error> {
        if max_buckets == 0 || world.placements.is_empty() {
            return Ok(None);
        }
        let mut used_vertices: usize = self
            .pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| part.vertices.len())
            .sum();
        let mut used_indices: usize = self
            .pools
            .iter()
            .flat_map(|pool| &pool.parts)
            .map(|part| part.indices.len())
            .sum();
        let max_vertices = (max_buffer_bytes / size_of::<crate::gpu::GpuVertex>() as u64) as usize;
        let max_indices = (max_buffer_bytes / size_of::<u32>() as u64) as usize;

        let mut grouped: BTreeMap<Link<asset::Material>, (u8, Vec<Vertex>, Vec<u32>)> =
            BTreeMap::new();
        for placement in &world.placements {
            let Some(model_key) = self.surfaces.pack().key(placement.model) else {
                continue;
            };
            let AssetState::Ready(model) = self.surfaces.assets().get(model_key) else {
                continue;
            };
            let Some(lod) = model.levels().next() else {
                continue;
            };
            let skin = resolve_world_skin(model, placement.skin.as_deref());
            let Some((normal_mat, flip)) = normal_matrix(placement.transform) else {
                continue;
            };
            for (mi, mesh) in model.meshes.iter().enumerate() {
                if mesh.lod_mask & (1_u64 << lod.bit()) == 0
                    || (mesh.group_mask != 0 && mesh.group_mask & model.default_mask == 0)
                {
                    continue;
                }
                for (di, primitive) in mesh.primitives.iter().enumerate() {
                    if placement.draw.is_some_and(|d| mi != 0 || di != d as usize) {
                        continue;
                    }
                    let override_slot = placement
                        .overrides
                        .iter()
                        .find(|o| o.mesh == mi as u32 && o.draw.is_none_or(|d| d == di as u32));
                    let Some(mat_link) = override_slot
                        .map(|o| o.material)
                        .or_else(|| model.material(primitive, skin))
                    else {
                        continue;
                    };
                    let Some(priority) = world_material_priority(&self.surfaces, mat_link) else {
                        continue;
                    };
                    let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                        continue;
                    };
                    let mut tint = placement.tint;
                    for (c, factor) in tint.iter_mut().zip(primitive.tint) {
                        *c *= factor;
                    }
                    if let Some(rgb) = override_slot.and_then(|o| o.tint) {
                        tint[..3].copy_from_slice(&rgb);
                    }
                    let entry = grouped
                        .entry(mat_link)
                        .or_insert_with(|| (priority, Vec::new(), Vec::new()));
                    let xform = PlacementTransform {
                        matrix: placement.transform,
                        normal: normal_mat,
                        flip,
                        tint,
                    };
                    append_world_primitive(
                        &mut entry.1,
                        &mut entry.2,
                        buffer,
                        &primitive.indices,
                        xform,
                    );
                }
            }
        }

        struct WorldGroup {
            priority: u8,
            link: Link<asset::Material>,
            vertices: Vec<Vertex>,
            indices: Vec<u32>,
        }
        // Prioritize terrain (MultiBlend) and river (Water), then props by triangle count.
        let mut ranked: Vec<WorldGroup> = grouped
            .into_iter()
            .filter(|(_, (_, _, idx))| !idx.is_empty())
            .map(|(link, (priority, vertices, indices))| WorldGroup {
                priority,
                link,
                vertices,
                indices,
            })
            .collect();
        ranked.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| b.indices.len().cmp(&a.indices.len()))
                .then(a.link.cmp(&b.link))
        });

        let mut parts = Vec::new();
        let mut used_buckets = 0usize;
        for group in ranked {
            if used_buckets >= max_buckets {
                break;
            }
            if used_vertices.saturating_add(group.vertices.len()) > max_vertices
                || used_indices.saturating_add(group.indices.len()) > max_indices
            {
                continue;
            }
            let Ok(material) = self.surfaces.bind(group.link) else {
                continue;
            };
            let cost = 1 + usize::from(self.surfaces.material_at(material).casts_shadow);
            if used_buckets + cost > max_buckets {
                continue;
            }
            let bytes = group
                .vertices
                .len()
                .saturating_mul(size_of::<crate::gpu::GpuVertex>())
                .saturating_add(group.indices.len().saturating_mul(size_of::<u32>()));
            if self.surfaces.charge(bytes).is_err() {
                continue;
            }
            used_buckets += cost;
            used_vertices += group.vertices.len();
            used_indices += group.indices.len();
            parts.push(Indexed {
                vertices: group.vertices,
                indices: Cow::Owned(group.indices),
                material,
            });
        }
        if parts.is_empty() {
            return Ok(None);
        }
        let id = ModelId::new(self.pools.len() as u32);
        self.pools.push(Pool {
            capacity: 1,
            bones: 0,
            parts,
        });
        Ok(Some(id))
    }

    pub fn model(
        &mut self,
        model: &'a asset::Model,
        lod: Lod,
        mask: u64,
        skin: usize,
        capacity: u32,
    ) -> Result<ModelId, Error> {
        let before = self.surfaces.checkpoint();
        match self.pool(model, lod, mask, skin, capacity) {
            Ok(pool) => {
                let id = ModelId::new(self.pools.len() as u32);
                self.pools.push(pool);
                Ok(id)
            }
            Err(error) => {
                self.surfaces.restore(before);
                Err(error)
            }
        }
    }

    fn pool(
        &mut self,
        model: &'a asset::Model,
        lod: Lod,
        mask: u64,
        skin: usize,
        capacity: u32,
    ) -> Result<Pool<'a>, Error> {
        let mut parts = Vec::new();
        for mesh in model.visible(lod, mask) {
            for primitive in &mesh.primitives {
                let link = model
                    .material(primitive, skin)
                    .ok_or(Error::Invalid("model skin"))?;
                let material = self.surfaces.tinted(link, primitive.tint)?;
                let data = mesh
                    .buffers
                    .get(usize::from(primitive.vertices))
                    .ok_or(Error::Invalid("vertex buffer"))?;
                self.surfaces.charge(
                    data.positions
                        .len()
                        .checked_mul(size_of::<Vertex>())
                        .ok_or(Error::Limit("vertex bytes"))?,
                )?;
                let vertices = vertices(data)?;
                parts.push(Indexed {
                    vertices,
                    indices: Cow::Borrowed(&primitive.indices),
                    material,
                });
            }
        }
        if parts.is_empty() {
            return Err(Error::Invalid("no visible model parts"));
        }
        Ok(Pool {
            capacity,
            bones: model.bones.len() as u32,
            parts,
        })
    }

    /// Resolve a pack texture (such as a stock HUD icon or minimap) onto a
    /// resident GPU page without repacking or changing surface material order.
    pub fn image(
        &mut self,
        link: asset::Link<asset::Texture>,
    ) -> Result<(Image, asset::texture::Packing), Error> {
        self.surfaces.image(link)
    }

    /// The supplied LOD has already been selected by the caller.
    pub fn scene<T>(
        &self,
        cut: FrameHeader,
        fog_size: [u32; 2],
        build: impl FnOnce(&Scene<'_>) -> T,
    ) -> T {
        self.scene_with_overlay(cut, fog_size, &[], None, build)
    }

    /// Build a scene including extra overlay pages (e.g. rasterized gradients
    /// or mutable R8 glyph atlas) and an optional retained Panorama overlay.
    pub fn scene_with_overlay<T>(
        &self,
        cut: FrameHeader,
        fog_size: [u32; 2],
        extra_pages: &[Page<'_>],
        overlay: Option<Overlay>,
        build: impl FnOnce(&Scene<'_>) -> T,
    ) -> T {
        let mut pages = self.surfaces.pages().collect::<Vec<_>>();
        pages.extend_from_slice(extra_pages);
        let materials = self.surfaces.materials().collect::<Vec<_>>();
        let parts = self
            .pools
            .iter()
            .map(|pool| {
                pool.parts
                    .iter()
                    .map(|part| Part {
                        vertices: &part.vertices,
                        indices: part.indices.as_ref(),
                        material: part.material,
                        near: 0,
                        far: None,
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let models = self
            .pools
            .iter()
            .zip(&parts)
            .map(|(pool, parts)| Model {
                capacity: pool.capacity,
                bones: pool.bones,
                parts,
            })
            .collect::<Vec<_>>();
        build(&Scene {
            epoch: Epoch::new(cut.epoch),
            first_sequence: cut.sequence,
            pages: &pages,
            materials: &materials,
            models: &models,
            fog_size,
            overlay,
        })
    }

    pub fn page_count(&self) -> u32 {
        self.surfaces.pages().count() as u32
    }
}

fn vertices(data: &asset::model::VertexBuffer) -> Result<Vec<Vertex>, Error> {
    let uv = &data
        .attributes
        .iter()
        .find(|a| a.semantic == "TEXCOORD" && a.index == 0)
        .ok_or(Error::Invalid("missing texture coordinates"))?
        .values;
    let n = data.positions.len();
    if [uv.len(), data.normals.len(), data.tangents.len()]
        .into_iter()
        .any(|m| m != n)
    {
        return Err(Error::Invalid("incomplete surface vertex"));
    }
    let channel = |semantic: &str, index| {
        data.attributes
            .iter()
            .find(|a| a.semantic == semantic && a.index == index)
    };
    let blend = channel("TEXCOORD", 1);
    let softness = channel("TEXCOORD", 2);
    let paint = channel("TEXCOORD", 3).or_else(|| channel("COLOR", 0));
    if [blend, softness, paint]
        .into_iter()
        .flatten()
        .any(|a| a.values.len() != n)
    {
        return Err(Error::Invalid("incomplete vertex paint channel"));
    }
    let mut output = Vec::with_capacity(n);
    for i in 0..n {
        let mut joints = [0; 8];
        let mut weights = [0; 8];
        for (set, skin) in [&data.skin, &data.secondary].into_iter().enumerate() {
            if let Some(row) = skin.get(i) {
                let start = set * 4;
                joints[start..start + 4].copy_from_slice(&row.joints);
                weights[start..start + 4].copy_from_slice(&row.weights);
            }
        }
        output.push(Vertex {
            position: data
                .position_q16(i)
                .ok_or(Error::Limit("model vertex requires world scaling"))?,
            normal: data.normals[i],
            tangent: data.tangents[i],
            uv: [uv[i][0], uv[i][1]],
            joints,
            weights,
            blend: blend.map_or([0.; 4], |a| a.values[i]),
            softness: softness.map_or([0.5; 4], |a| a.values[i]),
            paint: paint.map_or([1.; 4], |a| a.values[i]),
        });
    }
    Ok(output)
}

fn resolve_world_skin(model: &asset::Model, skin: Option<&str>) -> usize {
    let Some(name) = skin else {
        return 0;
    };
    model
        .skins
        .iter()
        .position(|s| s.name == name)
        .or_else(|| {
            name.parse::<usize>()
                .ok()
                .filter(|&i| i < model.skins.len())
        })
        .unwrap_or(0)
}

fn normal_matrix(m: [[f32; 4]; 3]) -> Option<([[f32; 3]; 3], bool)> {
    let [a, b, c, _] = m[0];
    let [d, e, f, _] = m[1];
    let [g, h, i, _] = m[2];
    let c00 = e * i - f * h;
    let c01 = -(d * i - f * g);
    let c02 = d * h - e * g;
    let det = a * c00 + b * c01 + c * c02;
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let sign = if det < 0.0 { -1.0 } else { 1.0 };
    let cof = [
        [c00 * sign, c01 * sign, c02 * sign],
        [
            -(b * i - c * h) * sign,
            (a * i - c * g) * sign,
            -(a * h - b * g) * sign,
        ],
        [
            (b * f - c * e) * sign,
            -(a * f - c * d) * sign,
            (a * e - b * d) * sign,
        ],
    ];
    Some((cof, det < 0.0))
}

fn mul_mat3(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn normalize_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len2 = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len2 > 1e-12 && len2.is_finite() {
        let inv = len2.sqrt().recip();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

#[derive(Clone, Copy)]
struct PlacementTransform {
    matrix: [[f32; 4]; 3],
    normal: [[f32; 3]; 3],
    flip: bool,
    tint: [f32; 4],
}

fn transform_q16(m: [[f32; 4]; 3], pos: [i64; 3]) -> Option<[i32; 3]> {
    let x = pos[0] as f64 / 65536.0;
    let y = pos[1] as f64 / 65536.0;
    let z = pos[2] as f64 / 65536.0;
    let mut out = [0_i32; 3];
    for (dst, row) in out.iter_mut().zip(m) {
        let w = (f64::from(row[0]) * x
            + f64::from(row[1]) * y
            + f64::from(row[2]) * z
            + f64::from(row[3]))
            * 65536.0;
        let r = w.round();
        if !r.is_finite() || !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&r) {
            return None;
        }
        *dst = r as i32;
    }
    Some(out)
}

fn append_world_primitive(
    verts: &mut Vec<Vertex>,
    indices: &mut Vec<u32>,
    data: &asset::model::VertexBuffer,
    src_indices: &[u32],
    xform: PlacementTransform,
) {
    let Some(uv) = data
        .attributes
        .iter()
        .find(|a| a.semantic == "TEXCOORD" && a.index == 0)
        .map(|a| &a.values)
    else {
        return;
    };
    let n = data.positions.len();
    if uv.len() != n || data.normals.len() != n || data.tangents.len() != n {
        return;
    }
    let channel = |semantic: &str, index| {
        data.attributes
            .iter()
            .find(|a| a.semantic == semantic && a.index == index && a.values.len() == n)
            .map(|a| &a.values)
    };
    let blend = channel("TEXCOORD", 1);
    let softness = channel("TEXCOORD", 2);
    let paint = channel("TEXCOORD", 3).or_else(|| channel("COLOR", 0));

    let mut remap = vec![u32::MAX; n];
    for &[a, b, c] in src_indices.as_chunks::<3>().0 {
        let tri = if xform.flip { [a, c, b] } else { [a, b, c] };
        let mut world_pos = [[0_i32; 3]; 3];
        let mut valid = true;
        for (slot, &idx) in tri.iter().enumerate() {
            let Some(raw) = data.positions.get(idx as usize) else {
                valid = false;
                break;
            };
            let Some(p) = transform_q16(xform.matrix, raw) else {
                valid = false;
                break;
            };
            world_pos[slot] = p;
        }
        if !valid {
            continue;
        }
        for (idx, pos) in tri.into_iter().zip(world_pos) {
            let i = idx as usize;
            if remap[i] == u32::MAX {
                let nrm = normalize_or(mul_mat3(xform.normal, data.normals[i]), [0.0, 0.0, 1.0]);
                let t = data.tangents[i];
                let tan = normalize_or(mul_mat3(xform.normal, [t[0], t[1], t[2]]), [1.0, 0.0, 0.0]);
                let mut color = xform.tint;
                if let Some(p) = paint {
                    for (k, c) in color[..3].iter_mut().enumerate() {
                        *c *= crate::material::linear(p[i][k]);
                    }
                    color[3] *= p[i][3];
                }
                let next_idx = verts.len() as u32;
                remap[i] = next_idx;
                verts.push(Vertex {
                    position: pos,
                    normal: nrm,
                    tangent: [
                        tan[0],
                        tan[1],
                        tan[2],
                        if xform.flip { -t[3] } else { t[3] },
                    ],
                    uv: [uv[i][0], uv[i][1]],
                    joints: [0; 8],
                    weights: [0; 8],
                    blend: blend.map_or([0.0; 4], |a| a[i]),
                    softness: softness.map_or([0.5; 4], |a| a[i]),
                    paint: color,
                });
            }
            indices.push(remap[i]);
        }
    }
}

fn world_material_priority(surfaces: &Surfaces<'_>, link: Link<asset::Material>) -> Option<u8> {
    let key = surfaces.pack().key(link)?;
    let AssetState::Ready(material) = surfaces.assets().surface(surfaces.pack(), key) else {
        return None;
    };
    match material.shader.trim_end_matches(".vfx") {
        "multiblend" | "dota_terrain" => Some(0),
        "water_dota" => Some(1),
        "global_lit_simple" | "hero" | "hero_fluid" => Some(2),
        _ => None,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use gemdota2_assets::{cook, texture::Class};

    #[test]
    fn off_map_card_vertices_are_rejected_before_narrowing() {
        let install = cook::Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
        for (path, maximum) in [
            ("models/ui/exclamation/questionmark.vmdl", 10402016256_i64),
            (
                "models/ui/exclamation/questionmark_fall2022_deny.vmdl",
                10402016256,
            ),
            (
                "models/heroes/dawnbreaker/debut/models/cards/bm_sky1.vmdl",
                30811383808,
            ),
        ] {
            let model = cook::model(&install, path, Class::World).unwrap();
            let data = &model.meshes[0].buffers[0];
            let z = (0..data.positions.len())
                .map(|i| data.positions.get(i).unwrap()[2])
                .max()
                .unwrap();
            assert_eq!(z, maximum);
            assert_eq!(
                vertices(data).unwrap_err(),
                Error::Limit("model vertex requires world scaling"),
                "{path}"
            );
        }
    }
}
