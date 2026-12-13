//! Cold conversion of validated assets-lane VMATs. All render passes share
//! these records. Absent dependencies and unsupported shader families fail
//! explicitly so the loader can suppress and report the affected draw.
use crate::{Blend, Error, Image, Material, NormalPacking, Page, PageId, Surface};
use gemdota2_assets::{
    self as assets, AssetState, Link, Texture,
    material::Value,
    texture::{Format, Packing},
};
use wgpu::TextureFormat as F;

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug)]
pub struct Layer {
    pub color: Image,
    pub scale: f32,
    pub rotation_degrees: f32,
    pub tint: [f32; 3],
    pub secondary: [f32; 3],
    pub offset: [f32; 2],
    pub scroll: [f32; 2],
    pub normal: Option<(Image, NormalPacking)>,
    pub ycocg: bool,
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug)]
pub struct Water {
    pub normal_scale: f32,
    pub interval: f32,
    pub scroll: f32,
    pub bump: f32,
    pub noise_scale: f32,
    pub noise_strength: f32,
    pub reflectance: f32,
    pub reflection: [f32; 4],
    pub refraction: [f32; 4],
    pub fog: [f32; 4],
    pub shade_fog: bool,
    pub shadow_factor: f32,
    pub world_scale: f32,
    pub time_scale: f32,
    pub flow_exponent: f32,
    pub glint: [f32; 4],
    pub reflection_tint: [f32; 3],
}

pub fn format(texture: &Texture) -> F {
    let linear = match texture.format() {
        Format::Bc1 => F::Bc1RgbaUnorm,
        Format::Bc3 => F::Bc3RgbaUnorm,
        Format::Bc4 => F::Bc4RUnorm,
        Format::Bc5 => F::Bc5RgUnorm,
        Format::Bc6h => F::Bc6hRgbUfloat,
        Format::Bc7 => F::Bc7RgbaUnorm,
        Format::Etc2Rgb => F::Etc2Rgb8Unorm,
        Format::Etc2Rgba => F::Etc2Rgba8Unorm,
        Format::Astc4 | Format::Astc6 => F::Astc {
            block: if texture.format() == Format::Astc4 {
                wgpu::AstcBlock::B4x4
            } else {
                wgpu::AstcBlock::B6x6
            },
            channel: wgpu::AstcChannel::Unorm,
        },
    };
    if texture.srgb() {
        linear.add_srgb_suffix()
    } else {
        linear
    }
}

pub(crate) fn linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        libm::powf((value + 0.055) / 1.055, 2.4)
    }
}
fn normal((image, packing): (Image, Packing)) -> (Image, NormalPacking) {
    (
        image,
        match packing {
            Packing::Dxt5Normal => NormalPacking::AlphaGreen,
            Packing::HemiOct | Packing::HemiOctBlueToAlpha => NormalPacking::HemiOct,
            Packing::NormalRg => NormalPacking::Rg,
            _ => NormalPacking::Rgb,
        },
    )
}

struct Params<'a>(&'a assets::Material);

impl Params<'_> {
    fn scalar(&self, key: &str, default: f32) -> f32 {
        self.0
            .parameters
            .iter()
            .rev()
            .find_map(|p| match p.value {
                Value::Float(x) if p.name == key => Some(x),
                _ => None,
            })
            .unwrap_or(default)
    }
    fn rgb(&self, key: &str, default: [f32; 3]) -> [f32; 3] {
        self.0
            .parameters
            .iter()
            .rev()
            .find_map(|p| match p.value {
                Value::Vector([r, g, b, _]) if p.name == key => Some([r, g, b]),
                _ => None,
            })
            .unwrap_or(default)
    }
    fn color(&self, key: &str) -> [f32; 3] {
        self.rgb(key, [1.; 3]).map(linear)
    }

    fn enabled(&self, key: &str) -> bool {
        self.0.flag(key) == Some(true)
    }
}

enum Input<'a> {
    Texture(Link<Texture>, &'a Texture, Vec<u8>),
    Solid([u8; 4]),
}

/// One material table and deduplicated mip chains per loaded asset graph.
/// IDs are local to this table. Upload one page per compatible input.
pub struct Surfaces<'a> {
    pack: &'a assets::Pack,
    assets: &'a assets::Assets,
    pages: Vec<Input<'a>>,
    table: Vec<(Link<assets::Material>, [u32; 4], Material)>,
    pub(crate) remaining: usize,
    flow: Option<Link<Texture>>,
}

impl<'a> Surfaces<'a> {
    #[must_use]
    pub fn new(pack: &'a assets::Pack, assets: &'a assets::Assets) -> Self {
        Self {
            pack,
            assets,
            remaining: usize::try_from(pack.raw_bytes()).unwrap_or(usize::MAX),
            pages: Vec::new(),
            table: Vec::new(),
            flow: None,
        }
    }

    /// Bind the level's world-space flow map before compiling its water VMAT.
    #[must_use]
    pub fn with_water_flow(mut self, flow: Link<Texture>) -> Self {
        self.flow = Some(flow);
        self
    }

    pub(crate) fn pack(&self) -> &'a assets::Pack {
        self.pack
    }

    pub(crate) fn assets(&self) -> &'a assets::Assets {
        self.assets
    }

    pub(crate) fn material_at(&self, id: crate::MaterialId) -> &Material {
        &self.table[id.get() as usize].2
    }

    pub(crate) fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or(Error::Limit("pack staging bytes"))?;
        Ok(())
    }

    pub(crate) fn checkpoint(&self) -> (usize, usize, usize) {
        (self.pages.len(), self.table.len(), self.remaining)
    }
    pub(crate) fn restore(&mut self, checkpoint: (usize, usize, usize)) {
        self.pages.truncate(checkpoint.0);
        self.table.truncate(checkpoint.1);
        self.remaining = checkpoint.2;
    }

    pub fn pages(&self) -> impl Iterator<Item = Page<'_>> {
        self.pages.iter().map(|input| match input {
            Input::Solid(data) => Page {
                size: [1; 2],
                display: [1; 2],
                layers: 1,
                mips: 1,
                format: F::Rgba8UnormSrgb,
                data,
            },
            Input::Texture(_, t, data) => Page {
                size: t.storage(),
                display: t.display(),
                layers: u32::from(t.layers()),
                mips: t.levels().len() as u32,
                format: format(t),
                data,
            },
        })
    }

    pub fn materials(&self) -> impl Iterator<Item = Material> + '_ {
        self.table.iter().map(|(_, _, material)| *material)
    }

    pub fn image(&mut self, link: Link<Texture>) -> Result<(Image, Packing), Error> {
        let index = if let Some(i) = self
            .pages
            .iter()
            .position(|p| matches!(p,Input::Texture(key,_,_) if *key==link))
        {
            i
        } else {
            let key = self
                .pack
                .key(link)
                .ok_or(Error::Invalid("unknown texture link"))?;
            let AssetState::Ready(t) = self.assets.get(key) else {
                return Err(Error::Invalid("texture unavailable"));
            };
            if t.cube() || t.volume() {
                return Err(Error::Invalid("expected a 2D texture"));
            }
            self.charge(t.gpu_bytes())?;
            self.pages
                .push(Input::Texture(link, t, t.levels().concat()));
            self.pages.len() - 1
        };
        Ok((
            Image {
                page: PageId::new(index as u32),
                layer: 0,
            },
            match self.pages[index] {
                Input::Texture(_, t, _) => t.packing(),
                Input::Solid(_) => unreachable!(),
            },
        ))
    }

    pub fn bind(&mut self, link: Link<assets::Material>) -> Result<crate::MaterialId, Error> {
        self.tinted(link, [1.; 4])
    }

    pub(crate) fn tinted(
        &mut self,
        link: Link<assets::Material>,
        tint: [f32; 4],
    ) -> Result<crate::MaterialId, Error> {
        let bits = tint.map(f32::to_bits);
        let id = |i: usize| crate::MaterialId::new(i as u32);
        if let Some(i) = self.table.iter().position(|m| m.0 == link && m.1 == bits) {
            return Ok(id(i));
        }
        let key = self
            .pack
            .key(link)
            .ok_or(Error::Invalid("unknown material link"))?;
        let AssetState::Ready(material) = self.assets.surface(self.pack, key) else {
            return Err(Error::Invalid("material unavailable"));
        };
        let before = self.checkpoint();
        let mut surface = self
            .compile(material)
            .inspect_err(|_| self.restore(before))?;
        for (value, factor) in surface.tint.iter_mut().zip(tint) {
            *value *= factor;
        }
        self.table.push((link, bits, surface));
        Ok(id(self.table.len() - 1))
    }

    fn compile(&mut self, source: &assets::Material) -> Result<Material, Error> {
        let p = Params(source);
        let family = match source.shader.trim_end_matches(".vfx") {
            "hero" | "hero_fluid" => Surface::Hero,
            "global_lit_simple" => Surface::GlobalLit,
            "multiblend" | "dota_terrain" => Surface::MultiBlend,
            "water_dota" => Surface::Water,
            _ => return Err(Error::Invalid("unsupported VMAT family")),
        };
        let base = match family {
            Surface::MultiBlend => "g_tColor0",
            Surface::Water => "g_tFlow",
            _ => "g_tColor",
        };
        // A texture-free solid compiles into its own constant texel. Only
        // F_SOLID_COLOR can supply this input. Missing textures still fail.
        let solid = if family == Surface::GlobalLit && p.enabled("F_SOLID_COLOR") {
            let value = crate::cull::with_w(
                p.rgb("g_vColorTint", [1.; 3])
                    .map(|v| (v * 255.).round() as u8),
                255,
            );
            let index = if let Some(i) = self
                .pages
                .iter()
                .position(|p| matches!(p,Input::Solid(c) if *c==value))
            {
                i
            } else {
                self.charge(4)?;
                self.pages.push(Input::Solid(value));
                self.pages.len() - 1
            };
            Some(Image {
                page: PageId::new(index as u32),
                layer: 0,
            })
        } else {
            None
        };
        let flow = self.flow;
        let mut texture = |key: &str| {
            let link = if key == "g_tFlow" {
                flow.or_else(|| source.texture(key))
            } else {
                source.texture(key)
            };
            link.map(|link| self.image(link)).transpose()
        };
        let (color, packing) = if let Some(image) = solid {
            (image, Packing::Plain)
        } else {
            texture(base)?.ok_or(Error::Invalid("missing VMAT base input"))?
        };
        let mut m = Material::unlit(color);
        m.surface = family;
        m.ycocg = packing == Packing::YCoCg;
        m.casts_shadow = !p.enabled("F_DO_NOT_CAST_SHADOWS");
        m.double_sided = p.enabled("F_RENDER_BACKFACES");
        let tint = if solid.is_some() {
            [1.; 3]
        } else {
            p.color("g_vColorTint")
        };
        m.tint = crate::cull::with_w(tint, 1.);
        m.secondary_tint = p.color("g_vColorTint2");
        if p.enabled("F_ALPHA_TEST") {
            m.cutoff = p.scalar("g_flAlphaTestReference", 0.5);
        }
        if p.enabled("F_ADDITIVE_BLEND") || p.enabled("F_ADDITIVE_BLENDING") {
            m.blend = Blend::Additive;
        } else if p.enabled("F_TRANSLUCENT") && m.cutoff == 0. {
            m.blend = Blend::Alpha;
        }
        if m.blend != Blend::Opaque {
            m.casts_shadow = false;
        }
        m.normal = texture("g_tNormal")?.map(normal);
        match family {
            Surface::Hero => {
                m.masks = [
                    texture("g_tMasks1")?.map(|v| v.0),
                    texture("g_tMasks2")?.map(|v| v.0),
                ];
                m.fresnel = texture("g_tFresnelWarp")?.map(|v| v.0);
                m.diffuse_warp = texture("g_tDiffuseWarp")?.map(|v| v.0);
                m.ambient_scale = p.scalar("g_flAmbientScale", 1.);
                m.floors = [
                    "g_flDiffuseWarpBlendToFull",
                    "g_flMetalnessBlendToFull",
                    "g_flSelfIllumBlendToFull",
                    "g_flSpecularBlendToFull",
                    "g_flSpecularExponentBlendToFull",
                ]
                .map(|key| p.scalar(key, 0.));
                m.exponent = p.scalar("g_flSpecularExponent", 32.);
                let scale =
                    |rgb: &str, strength: &str| p.color(rgb).map(|x| x * p.scalar(strength, 1.));
                m.specular = p.color("g_vSpecularColor");
                m.specular_scale = p.scalar("g_flSpecularScale", 1.0);
                m.rim_floor = p.scalar("g_flRimLightBlendToFull", 0.0);
                m.warp_rows = p.enabled("g_bDiffuseWarpMaskSelectsWarpTopOrBottom");
                m.warp_after_shadow = p.enabled("g_bDiffuseWarpApplyShadowsAfterWarp");
                m.rim = scale("g_vRimLightColor", "g_flRimLightScale");
                m.emission = scale("g_vSelfIllumTint", "g_flSelfIllumScale");
            }
            Surface::GlobalLit => {
                if p.enabled("F_TINT_MASK") {
                    m.masks[0] = texture("g_tTintMask")?.map(|v| v.0);
                }
                if p.enabled("F_SPECULAR") {
                    m.masks[1] = texture("g_tSpecular")?.map(|v| v.0);
                    m.specular = [p.scalar("g_flSpecularIntensity", 1.); 3];
                    m.exponent = p.scalar("g_flSpecularExponent", 32.);
                }
            }
            Surface::MultiBlend => {
                let layer = |i: usize, color, packing| Layer {
                    color,
                    ycocg: packing == Packing::YCoCg,
                    scale: p.scalar(&format!("g_flTexCoordScale{i}"), 1.),
                    rotation_degrees: p.scalar(&format!("g_flTexCoordRotate{i}"), 0.),
                    tint: p.color(&format!("g_vColorTint{i}")),
                    secondary: p.color(&format!("g_vColorTintB{i}")),
                    normal: None,
                    offset: p.rgb(&format!("g_vTexCoordOffset{i}"), [0.; 3])[..2]
                        .try_into()
                        .unwrap(),
                    scroll: p.rgb(&format!("g_vTexCoordScroll{i}"), [0.; 3])[..2]
                        .try_into()
                        .unwrap(),
                };
                let mut layers = [layer(0, color, packing); 4];
                for (i, l) in layers.iter_mut().enumerate().skip(1) {
                    let (map, packing) = texture(&format!("g_tColor{i}"))?
                        .ok_or(Error::Invalid("missing terrain layer"))?;
                    *l = layer(i, map, packing);
                }
                if p.enabled("F_NORMAL_MAP") {
                    for (i, l) in layers.iter_mut().enumerate() {
                        l.normal = texture(&format!("g_tNormal{i}"))?.map(normal);
                    }
                }
                if p.enabled("F_TINT_MASK") {
                    m.masks[0] = texture("g_tTintMasks")?.map(|v| v.0);
                }
                m.terrain = Some(layers);
            }
            Surface::Water => {
                m.masks[0] = texture("g_tNoise")?.map(|v| v.0);
                m.casts_shadow = false;
                m.water = Some(Water {
                    shade_fog: p.enabled("F_USE_FOG_COLOR"),
                    shadow_factor: p.scalar("g_flWaterFogShadowFactor", 1.),
                    time_scale: p.scalar("g_flFlowTimeScale", 1.),
                    flow_exponent: p.scalar("g_flNormalFlowLerpExp", 1.),
                    world_scale: p.scalar("g_flWorldPositionScale", 1.),
                    reflection_tint: p.color("g_vReflectionTint"),
                    glint: crate::cull::with_w(
                        p.rgb("g_vReflectionDir", [0., -1., 0.]),
                        p.scalar("g_flReflectionPower", 1.),
                    ),
                    normal_scale: p.scalar("g_flNormalUvScale", 500.),
                    interval: p.scalar("g_flNormalFlowTimeIntervalInSeconds", 0.6),
                    scroll: p.scalar("g_flNormalFlowUvScrollDistance", 0.18),
                    bump: p.scalar("g_flBumpStrength", 1.),
                    noise_scale: p.scalar("g_flNoiseUvScale", 0.0005),
                    noise_strength: p.scalar("g_flNoiseStrength", 2.),
                    reflectance: p.scalar("g_flReflectance", 0.33),
                    reflection: crate::cull::with_w(
                        p.color("g_vReflectionColor"),
                        p.scalar("g_flReflectionAmount", 0.2),
                    ),
                    refraction: crate::cull::with_w(
                        p.color("g_vRefractionTint"),
                        p.scalar("g_flRefractionAmount", 0.06),
                    ),
                    fog: crate::cull::with_w(
                        p.rgb("g_vWaterFogColor", [0.; 3]).map(linear),
                        p.scalar("g_flWaterDepth", 35.),
                    ),
                });
            }
            Surface::Unlit => unreachable!(),
        }
        if p.enabled("F_FULLBRIGHT") && matches!(family, Surface::GlobalLit | Surface::Hero) {
            m.surface = Surface::Unlit;
        }
        Ok(m)
    }
}
