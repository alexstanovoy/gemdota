//! Cold conversion of validated pack records. A missing shader input excludes
//! the model. No registry paths, archive reads or texture decoding at draw time.
use crate::{
    Bone, Epoch, Error, Image, MaterialId, Model, ModelId, Overlay, Page, Part, Scene, Vertex,
    material::Surfaces,
};
use gemdota2_assets::{self as asset, Assets, Pack, model::Lod};
use gemdota2_gpu_types::FrameHeader;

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
    indices: &'a [u32],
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
                    indices: &primitive.indices,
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
                        indices: part.indices,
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
