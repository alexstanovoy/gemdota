//! Cold conversion of validated pack records. A missing shader input excludes
//! the model. No registry paths, archive reads or texture decoding at draw time.
use crate::{
    Blend, Bone, Epoch, Error, Image, Material, MaterialId, Model, ModelId, NormalPacking, Page,
    PageId, Part, Scene, Surface, Vertex,
};
use gemdota2_assets::{
    self as asset, AssetState, Assets, Link, Pack, Texture,
    material::Value,
    model::Lod,
    texture::{Format, Packing},
};
use gemdota2_gpu_types::FrameHeader;
use heatel_dota::material::FigureLook;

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

struct Layer<'a> {
    link: Link<Texture>,
    texture: &'a Texture,
    bytes: Vec<u8>,
}

impl Layer<'_> {
    fn page(&self) -> Page<'_> {
        use wgpu::{AstcBlock, AstcChannel, TextureFormat as F};
        let t = self.texture;
        let format = match t.format() {
            Format::Bc1 => F::Bc1RgbaUnorm,
            Format::Bc3 => F::Bc3RgbaUnorm,
            Format::Bc4 => F::Bc4RUnorm,
            Format::Bc5 => F::Bc5RgUnorm,
            Format::Bc6h => F::Bc6hRgbUfloat,
            Format::Bc7 => F::Bc7RgbaUnorm,
            Format::Etc2Rgba => F::Etc2Rgba8Unorm,
            Format::Astc4 | Format::Astc6 => F::Astc {
                block: if t.format() == Format::Astc4 {
                    AstcBlock::B4x4
                } else {
                    AstcBlock::B6x6
                },
                channel: AstcChannel::Unorm,
            },
        };
        Page {
            size: t.storage(),
            display: t.display(),
            layers: u32::from(t.layers()),
            mips: t.levels().len() as u32,
            format: if t.srgb() {
                format.add_srgb_suffix()
            } else {
                format
            },
            data: &self.bytes,
        }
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
    pack: &'a Pack,
    assets: &'a Assets,
    remaining: usize,
    layers: Vec<Layer<'a>>,
    materials: Vec<Material>,
    pools: Vec<Pool<'a>>,
}

impl<'a> Upload<'a> {
    pub fn new(pack: &'a Pack, assets: &'a Assets, max_bytes: usize) -> Self {
        Self {
            pack,
            assets,
            remaining: max_bytes,
            layers: Vec::new(),
            materials: Vec::new(),
            pools: Vec::new(),
        }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or(Error::Limit("pack staging bytes"))?;
        Ok(())
    }

    pub fn model(
        &mut self,
        model: &'a asset::Model,
        lod: Lod,
        mask: u64,
        skin: usize,
        capacity: u32,
    ) -> Result<ModelId, Error> {
        let before = (self.layers.len(), self.materials.len(), self.remaining);
        match self.pool(model, lod, mask, skin, capacity) {
            Ok(pool) => {
                let id = ModelId::new(self.pools.len() as u32);
                self.pools.push(pool);
                Ok(id)
            }
            Err(error) => {
                self.layers.truncate(before.0);
                self.materials.truncate(before.1);
                self.remaining = before.2;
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
                if self.materials.len() >= crate::geometry::MAX_DRAWS {
                    return Err(Error::Limit("model material batches"));
                }
                let link = model
                    .material(primitive, skin)
                    .ok_or(Error::Invalid("model skin"))?;
                let key = self.pack.key(link).ok_or(Error::Invalid("material link"))?;
                let AssetState::Ready(source) = self.assets.surface(self.pack, key) else {
                    return Err(Error::Invalid("unavailable surface"));
                };
                let material = self.surface(source, primitive.tint)?;
                let data = mesh
                    .buffers
                    .get(usize::from(primitive.vertices))
                    .ok_or(Error::Invalid("vertex buffer"))?;
                self.charge(
                    data.positions
                        .len()
                        .checked_mul(size_of::<Vertex>())
                        .ok_or(Error::Limit("vertex bytes"))?,
                )?;
                let vertices = vertices(data)?;
                parts.push(Indexed {
                    vertices,
                    indices: &primitive.indices,
                    material: MaterialId::new(self.materials.len() as u32),
                });
                self.materials.push(material);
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

    fn texture(&mut self, link: Link<Texture>) -> Result<(Image, Packing), Error> {
        let index = if let Some(i) = self.layers.iter().position(|layer| layer.link == link) {
            i
        } else {
            let key = self.pack.key(link).ok_or(Error::Invalid("texture link"))?;
            let AssetState::Ready(texture) = self.assets.get(key) else {
                return Err(Error::Invalid("unavailable texture"));
            };
            if texture.cube() || texture.volume() {
                return Err(Error::Invalid(
                    "non-planar texture bound to a surface image",
                ));
            }
            self.charge(texture.gpu_bytes())?;
            self.layers.push(Layer {
                link,
                texture,
                bytes: texture.levels().concat(),
            });
            self.layers.len() - 1
        };
        Ok((
            Image {
                page: PageId::new(index as u32),
                layer: 0,
            },
            self.layers[index].texture.packing(),
        ))
    }

    fn surface(&mut self, source: &asset::Material, tint: [f32; 4]) -> Result<Material, Error> {
        let input = shader_parameters(source)?;
        let look = FigureLook::from_material(&input)
            .map_err(|_| Error::Invalid("character material parameters"))?
            .ok_or(Error::Invalid("unsupported surface shader"))?;
        let mut image = |key: &str| {
            source
                .texture(key)
                .map(|link| self.texture(link))
                .transpose()
        };
        let (color, packing) = image("g_tColor")?.ok_or(Error::Invalid("missing color image"))?;
        let mut out = Material::unlit(color);
        out.surface = Surface::Hero;
        out.ycocg = packing == Packing::YCoCg;
        out.normal = image("g_tNormal")?.map(|(image, packing)| {
            (
                image,
                match packing {
                    Packing::Dxt5Normal => NormalPacking::AlphaGreen,
                    Packing::NormalRg => NormalPacking::Rg,
                    Packing::HemiOct | Packing::HemiOctBlueToAlpha => NormalPacking::HemiOct,
                    _ => NormalPacking::Rgb,
                },
            )
        });
        out.masks = [
            image("g_tMasks1")?.map(|p| p.0),
            image("g_tMasks2")?.map(|p| p.0),
        ];
        out.fresnel = image("g_tFresnelWarp")?.map(|p| p.0);
        if input.int("F_DIFFUSE_WARP") != 0 {
            out.diffuse_warp = image("g_tDiffuseWarp")?.map(|p| p.0);
        }
        out.tint = tint;
        out.casts_shadow = true;
        out.double_sided = input.int("F_RENDER_BACKFACES") != 0;
        if input.int("F_ALPHA_TEST") != 0 {
            out.cutoff = input
                .float("g_flAlphaTestReference")
                .ok_or(Error::Invalid("missing alpha threshold"))?;
        }
        if input.int("F_TRANSLUCENT") != 0 {
            out.blend = Blend::Alpha;
        }
        let [warp, _, metal, glow, specular, exponent] = look.blend_full;
        out.floors = [warp, metal, glow, specular, exponent];
        out.ambient_scale = look.ambient_scale;
        out.exponent = look.spec_exp;
        out.specular = look.spec_color.map(|v| v * look.spec_scale);
        out.rim = look.rim_color.map(|v| v * look.rim_scale);
        out.emission = look.glow_tint.map(|v| v * look.glow_scale);
        Ok(out)
    }

    /// The supplied LOD has already been selected by the caller.
    pub fn scene<T>(
        &self,
        cut: FrameHeader,
        fog_size: [u32; 2],
        build: impl FnOnce(&Scene<'_>) -> T,
    ) -> T {
        let pages = self.layers.iter().map(Layer::page).collect::<Vec<_>>();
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
            materials: &self.materials,
            models: &models,
            fog_size,
            overlay: None,
        })
    }
}

/// Preserve the reader's default and precedence policy. Textures have already
/// been replaced by typed links and are resolved in the selected pack.
fn shader_parameters(source: &asset::Material) -> Result<heatel::material::Material, Error> {
    let mut input = heatel::material::Material {
        shader: source.shader.clone(),
        path: String::new(),
        name: String::new(),
        ints: vec![],
        floats: vec![],
        vectors: vec![],
        textures: vec![],
        extras: Default::default(),
    };
    for param in source.parameters.iter().rev() {
        match param.value {
            Value::Int(v) => input.ints.push((param.name.clone(), v)),
            Value::Float(v) => input.floats.push((param.name.clone(), v)),
            Value::Vector(v) => input.vectors.push((param.name.clone(), v)),
            Value::Dynamic(_) | Value::DynamicTexture(_) => {
                return Err(Error::Invalid("unsupported dynamic material"));
            }
            _ => {}
        }
    }
    Ok(input)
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
            position: data.positions[i],
            normal: data.normals[i],
            tangent: data.tangents[i],
            uv: [uv[i][0], uv[i][1]],
            joints,
            weights,
            blend: [0.; 4],
        });
    }
    Ok(output)
}
