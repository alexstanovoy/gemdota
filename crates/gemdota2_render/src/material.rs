//! Cold conversion of validated assets-lane VMATs. All render passes share
//! these records. Absent dependencies and unsupported shader families fail
//! explicitly so the loader can suppress and report the affected draw.
use crate::{
    Blend, Error, Image, Material, NormalPacking, Page, PageFormat, PageId, ResidencyKey, Surface,
};
use gemdota2_assets::{
    self as assets, AssetState, Link, Texture, material::Value, texture::Packing,
};
pub use gemdota2_draw::{Layer, Water};
use std::collections::BTreeMap;

pub fn format(texture: &Texture) -> PageFormat {
    PageFormat::from_asset(texture.format(), texture.srgb())
}

pub(crate) fn linear(value: f32) -> f32 {
    gemdota2_draw::overlay::srgb_to_linear(value)
}

/// Dota 2 build 7029 rational filmic tonemapper (`r_dota_tonemap = 1`).
#[must_use]
pub fn dota_filmic(value: f32) -> f32 {
    if value.is_nan() || value <= 0.0 {
        return 0.0;
    }
    let x = 0.6 * value.min(65504.0);
    let mapped = (x * (15.8 * x + 2.12)) / (x * (1.2 * x + 5.92) + 1.9);
    mapped.clamp(0.0, 1.0)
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

/// What turns the coordinates of a mesh into the place of its texture: the stock shaders scale and
/// turn the texture about its middle, then shift it.
fn texcoord_rows(scale: [f32; 3], rotation_degrees: f32, offset: [f32; 3]) -> [[f32; 3]; 2] {
    let (sin, cos) = libm::sincosf(rotation_degrees.to_radians());
    let row = |axis: usize, [u, v]: [f32; 2]| {
        let [u, v] = [u * scale[axis], v * scale[axis]];
        [u, v, 0.5 + offset[axis] - 0.5 * (u + v)]
    };
    [row(0, [cos, -sin]), row(1, [sin, cos])]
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
    Texture(ResidencyKey, &'a Texture),
    Resident(ResidencyKey, &'a Texture, PageId),
    Solid([u8; 4]),
}

enum CubeInput<'a> {
    Texture(Link<Texture>, ResidencyKey, &'a Texture),
    Resident(Link<Texture>, crate::CubePageId),
}

impl CubeInput<'_> {
    fn link(&self) -> Link<Texture> {
        match *self {
            Self::Texture(link, _, _) | Self::Resident(link, _) => link,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ResidentLookup<'r> {
    pub(crate) pages: &'r BTreeMap<ResidencyKey, PageId>,
    pub(crate) cubes: &'r BTreeMap<ResidencyKey, crate::CubePageId>,
}

pub(crate) fn pack_tagged_residency_key(
    tag: &[u8],
    graph: [u8; 32],
    link: Link<Texture>,
) -> ResidencyKey {
    let mut buf = [0u8; 48];
    buf[..32].copy_from_slice(&graph);
    buf[32..].copy_from_slice(&link.digest());
    ResidencyKey::from_tagged(tag, &buf)
}

#[must_use]
pub fn pack_texture_residency_key(graph: [u8; 32], link: Link<Texture>) -> ResidencyKey {
    pack_tagged_residency_key(b"render.pack_tex.", graph, link)
}

pub(crate) fn pack_cube_residency_key(graph: [u8; 32], link: Link<Texture>) -> ResidencyKey {
    pack_tagged_residency_key(b"render.pack_cube.", graph, link)
}

pub(crate) fn env_texture_residency_key(graph: [u8; 32], link: Link<Texture>) -> ResidencyKey {
    pack_tagged_residency_key(b"render.env_tex.", graph, link)
}

pub(crate) fn sky_cube_residency_key(graph: [u8; 32], link: Link<Texture>) -> ResidencyKey {
    pack_tagged_residency_key(b"render.sky_cube.", graph, link)
}

/// Metadata for a cooked 2D pack texture without concatenating mip payload bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TexturePageMeta {
    pub size: [u32; 2],
    pub display: [u32; 2],
    pub layers: u32,
    pub mips: u32,
    pub format: crate::PageFormat,
}

/// The shader of ice, and of the clear slime of some effects.
const ICE: &str = "ice_surface_dota";
/// The shader of a kind of grass, whose cards blend with the ground they stand on.
const GRASS: &str = "grasstile_preview";

/// Read cooked 2D texture page metadata without copying or concatenating mip bytes.
pub fn texture_page_meta(
    pack: &assets::Pack,
    assets: &assets::Assets,
    link: Link<Texture>,
) -> Result<TexturePageMeta, Error> {
    let key = pack
        .key(link)
        .ok_or(Error::Invalid("unknown texture link"))?;
    let AssetState::Ready(t) = assets.get(key) else {
        return Err(Error::Invalid("texture unavailable"));
    };
    if t.cube() || t.volume() {
        return Err(Error::Invalid("expected a 2D texture"));
    }
    Ok(TexturePageMeta {
        size: t.storage(),
        display: t.gpu_display(),
        layers: u32::from(t.layers()),
        mips: t.mip_count() as u32,
        format: format(t),
    })
}

/// Borrow one cooked 2D texture asset directly as a zero-copy GPU upload [`Page`].
pub fn texture_page<'a>(
    pack: &assets::Pack,
    assets: &'a assets::Assets,
    link: Link<Texture>,
) -> Result<Page<'a>, Error> {
    let texture = ready_texture(pack, assets, link)?;
    if texture.volume() {
        return Err(Error::Invalid("expected a 2D texture"));
    }
    page_of(texture)
}

/// The same for a picture of a status effect, and whether its colours are packed. Each slice of a
/// volume is a layer.
pub fn status_page<'a>(
    pack: &assets::Pack,
    assets: &'a assets::Assets,
    link: Link<Texture>,
) -> Result<(Page<'a>, bool), Error> {
    let texture = ready_texture(pack, assets, link)?;
    Ok((page_of(texture)?, texture.packing() == Packing::YCoCg))
}

fn ready_texture<'a>(
    pack: &assets::Pack,
    assets: &'a assets::Assets,
    link: Link<Texture>,
) -> Result<&'a Texture, Error> {
    let key = pack
        .key(link)
        .ok_or(Error::Invalid("unknown texture link"))?;
    match assets.get(key) {
        AssetState::Ready(texture) => Ok(texture),
        _ => Err(Error::Invalid("texture unavailable")),
    }
}

fn page_of(t: &Texture) -> Result<Page<'_>, Error> {
    if t.cube() {
        return Err(Error::Invalid("expected a 2D texture"));
    }
    if t.is_blob_released() {
        return Err(Error::Invalid("texture blob released"));
    }
    Ok(Page {
        size: t.storage(),
        display: t.gpu_display(),
        layers: u32::from(t.layers()),
        mips: t.mip_count() as u32,
        format: format(t),
        data: t.data(),
    })
}

/// Borrow one cooked 6-face cubemap texture asset directly as a zero-copy GPU upload [`Page`].
pub fn cube_texture_page<'a>(
    pack: &assets::Pack,
    assets: &'a assets::Assets,
    link: Link<Texture>,
) -> Result<Page<'a>, Error> {
    let key = pack
        .key(link)
        .ok_or(Error::Invalid("unknown texture link"))?;
    let AssetState::Ready(t) = assets.get(key) else {
        return Err(Error::Invalid("texture unavailable"));
    };
    if !t.cube() || t.volume() || t.layers() != 6 {
        return Err(Error::Invalid("expected a 6-face cubemap texture"));
    }
    if t.is_blob_released() {
        return Err(Error::Invalid("texture blob released"));
    }
    Ok(Page {
        size: t.storage(),
        display: t.gpu_display(),
        layers: u32::from(t.layers()),
        mips: t.mip_count() as u32,
        format: format(t),
        data: t.data(),
    })
}

/// What a surface is made of, and the ways it differs from what its asset says.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct SurfaceKey {
    link: Link<assets::Material>,
    /// The bits of the tint, linear.
    tint: [u32; 4],
    is_faint: bool,
}

/// One material table and deduplicated mip chains per loaded asset graph.
/// IDs are local to this table. Upload one page per compatible input.
pub struct Surfaces<'a> {
    pack: &'a assets::Pack,
    assets: &'a assets::Assets,
    pages: Vec<Input<'a>>,
    page_index: BTreeMap<Link<Texture>, usize>,
    cubes: Vec<CubeInput<'a>>,
    table: Vec<(SurfaceKey, Material)>,
    table_index: BTreeMap<SurfaceKey, usize>,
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
            page_index: BTreeMap::new(),
            cubes: Vec::new(),
            table: Vec::new(),
            table_index: BTreeMap::new(),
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
        &self.table[id.get() as usize].1
    }

    pub(crate) fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or(Error::Limit("pack staging bytes"))?;
        Ok(())
    }

    pub(crate) fn checkpoint(&self) -> (usize, usize, usize, usize) {
        (
            self.pages.len(),
            self.cubes.len(),
            self.table.len(),
            self.remaining,
        )
    }
    pub(crate) fn restore(&mut self, checkpoint: (usize, usize, usize, usize)) {
        if self.pages.len() != checkpoint.0 {
            self.pages.truncate(checkpoint.0);
            self.page_index.retain(|_, &mut idx| idx < checkpoint.0);
        }
        self.cubes.truncate(checkpoint.1);
        if self.table.len() != checkpoint.2 {
            self.table.truncate(checkpoint.2);
            self.table_index.retain(|_, &mut idx| idx < checkpoint.2);
        }
        self.remaining = checkpoint.3;
    }

    pub fn cube(&mut self, link: Link<Texture>) -> Result<crate::CubePageId, Error> {
        self.cube_with_resident(link, None)
    }

    fn cube_with_resident(
        &mut self,
        link: Link<Texture>,
        resident_cubes: Option<&BTreeMap<ResidencyKey, crate::CubePageId>>,
    ) -> Result<crate::CubePageId, Error> {
        if let Some(i) = self.cubes.iter().position(|c| c.link() == link) {
            return Ok(crate::CubePageId::new(i as u32));
        }
        let key = self
            .pack
            .key(link)
            .ok_or(Error::Invalid("unknown texture link"))?;
        let AssetState::Ready(t) = self.assets.get(key) else {
            return Err(Error::Invalid("texture unavailable"));
        };
        if !t.cube() || t.volume() || t.layers() != 6 {
            return Err(Error::Invalid("expected a 6-face cubemap texture"));
        }
        let rkey = pack_cube_residency_key(self.pack.graph(), link);
        if let Some(&cube_id) = resident_cubes.and_then(|m| m.get(&rkey)) {
            self.cubes.push(CubeInput::Resident(link, cube_id));
        } else {
            if t.is_blob_released() {
                return Err(Error::Invalid("texture blob released"));
            }
            self.charge(t.gpu_bytes())?;
            self.cubes.push(CubeInput::Texture(link, rkey, t));
        }
        Ok(crate::CubePageId::new((self.cubes.len() - 1) as u32))
    }

    pub(crate) fn cube_count(&self) -> usize {
        self.cubes.len()
    }

    pub(crate) fn staged_cube_bytes(&self, from_idx: usize) -> u64 {
        self.cubes
            .iter()
            .skip(from_idx)
            .map(|input| match input {
                CubeInput::Texture(_, _, t) => t.gpu_bytes() as u64,
                CubeInput::Resident(_, _) => 0,
            })
            .sum()
    }

    /// Total GPU byte cost of all un-resident staged cubemap pages in `self`.
    pub(crate) fn pending_cube_bytes(&self, renderer: &crate::Renderer) -> Result<u64, Error> {
        let mut needed_bytes = 0_u64;
        for input in &self.cubes {
            match input {
                CubeInput::Resident(_, _) => {}
                CubeInput::Texture(_, key, t) => {
                    if t.is_blob_released() {
                        return Err(Error::Invalid("texture blob released"));
                    }
                    if !renderer.has_cube_page(*key) {
                        needed_bytes = needed_bytes.saturating_add(t.data().len() as u64);
                    }
                }
            }
        }
        Ok(needed_bytes)
    }

    /// Admit all newly staged cubemap pages into `renderer` atomically while reusing
    /// already-resident IDs without touching CPU bytes.
    pub(crate) fn admit_cubes(
        &self,
        renderer: &mut crate::Renderer,
    ) -> Result<Vec<crate::CubePageId>, Error> {
        let needed_bytes = self.pending_cube_bytes(renderer)?;
        if needed_bytes > renderer.available_budget().remaining_payload_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let mut cube_map = Vec::with_capacity(self.cubes.len());
        for input in &self.cubes {
            match input {
                CubeInput::Resident(_, cube_id) => cube_map.push(*cube_id),
                CubeInput::Texture(_, key, t) => {
                    let page = Page {
                        size: t.storage(),
                        display: t.gpu_display(),
                        layers: u32::from(t.layers()),
                        mips: t.mip_count() as u32,
                        format: format(t),
                        data: t.data(),
                    };
                    cube_map.push(renderer.admit_cube_page(*key, Some(*key), &page)?);
                }
            }
        }
        Ok(cube_map)
    }

    pub fn pages(&self) -> impl Iterator<Item = Page<'_>> {
        self.pages.iter().map(|input| match input {
            Input::Solid(data) => Page {
                size: [1; 2],
                display: [1; 2],
                layers: 1,
                mips: 1,
                format: PageFormat::Rgba8UnormSrgb,
                data,
            },
            Input::Texture(_, t) => Page {
                size: t.storage(),
                display: t.gpu_display(),
                layers: u32::from(t.layers()),
                mips: t.mip_count() as u32,
                format: format(t),
                data: t.data(),
            },
            Input::Resident(_, t, _) => Page {
                size: t.storage(),
                display: t.gpu_display(),
                layers: u32::from(t.layers()),
                mips: t.mip_count() as u32,
                format: format(t),
                data: &[],
            },
        })
    }

    pub(crate) fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Bytes of newly staged (non-resident) texture payloads appended starting at `from_idx`.
    pub(crate) fn staged_page_bytes(&self, from_idx: usize) -> u64 {
        self.pages
            .iter()
            .skip(from_idx)
            .map(|input| match input {
                Input::Texture(_, t) => t.gpu_bytes() as u64,
                Input::Solid(_) => 4,
                Input::Resident(_, _, _) => 0,
            })
            .sum()
    }

    /// Total GPU byte cost of all un-resident staged pages in `self`.
    pub(crate) fn pending_page_bytes(&self, renderer: &crate::Renderer) -> Result<u64, Error> {
        let mut needed_bytes = 0_u64;
        for input in &self.pages {
            match input {
                Input::Resident(_, _, _) => {}
                Input::Solid(rgba) => {
                    let key = ResidencyKey::from_tagged(b"render.solid.", rgba);
                    if !renderer.has_page(key) {
                        needed_bytes = needed_bytes.saturating_add(4);
                    }
                }
                Input::Texture(key, t) => {
                    if t.is_blob_released() {
                        return Err(Error::Invalid("texture blob released"));
                    }
                    if !renderer.has_page(*key) {
                        needed_bytes = needed_bytes.saturating_add(t.data().len() as u64);
                    }
                }
            }
        }
        Ok(needed_bytes)
    }

    /// Admit all newly staged pages into `renderer` atomically while reusing already-resident IDs.
    pub(crate) fn admit_pages(&self, renderer: &mut crate::Renderer) -> Result<Vec<PageId>, Error> {
        let needed_bytes = self.pending_page_bytes(renderer)?;
        if needed_bytes > renderer.available_budget().remaining_payload_bytes {
            return Err(Error::Limit("GPU payload"));
        }
        let mut page_map = Vec::with_capacity(self.pages.len());
        for input in &self.pages {
            match input {
                Input::Resident(_, _, page_id) => page_map.push(*page_id),
                Input::Solid(rgba) => {
                    let key = ResidencyKey::from_tagged(b"render.solid.", rgba);
                    let page = Page {
                        size: [1; 2],
                        display: [1; 2],
                        layers: 1,
                        mips: 1,
                        format: PageFormat::Rgba8UnormSrgb,
                        data: rgba,
                    };
                    page_map.push(renderer.admit_page(key, Some(key), &page)?);
                }
                Input::Texture(key, t) => {
                    let page = Page {
                        size: t.storage(),
                        display: t.gpu_display(),
                        layers: u32::from(t.layers()),
                        mips: t.mip_count() as u32,
                        format: format(t),
                        data: t.data(),
                    };
                    page_map.push(renderer.admit_page(*key, Some(*key), &page)?);
                }
            }
        }
        Ok(page_map)
    }

    /// Content-addressed GPU residency keys matching `Self::pages()` order 1:1.
    #[must_use]
    pub fn page_keys(&self) -> Vec<Option<crate::ResidencyKey>> {
        self.pages
            .iter()
            .map(|input| match input {
                Input::Solid(rgba) => {
                    Some(crate::ResidencyKey::from_tagged(b"render.solid.", rgba))
                }
                Input::Texture(key, _) | Input::Resident(key, _, _) => Some(*key),
            })
            .collect()
    }

    /// What each of [`Self::materials`] is known by on the GPU.
    #[must_use]
    pub fn material_identities(&self) -> Vec<crate::Identity> {
        let graph = self.pack.graph();
        self.table
            .iter()
            .map(|(key, mat)| {
                let mut buf = [0u8; 49];
                buf[..16].copy_from_slice(&key.link.digest());
                for (slot, bits) in key.tint.iter().enumerate() {
                    let off = 16 + slot * 4;
                    buf[off..off + 4].copy_from_slice(&bits.to_le_bytes());
                }
                if mat.surface == Surface::Water
                    && let Some(flow) = self.flow
                {
                    buf[32] = 1;
                    buf[33..49].copy_from_slice(&flow.digest());
                }
                buf[32] |= u8::from(key.is_faint) << 1;
                crate::Identity::in_pack(b"render.material.", graph, &buf)
            })
            .collect()
    }

    pub fn materials(&self) -> impl Iterator<Item = Material> + '_ {
        self.table.iter().map(|(_, material)| *material)
    }

    pub fn image(&mut self, link: Link<Texture>) -> Result<(Image, Packing), Error> {
        self.image_with_resident(link, None)
    }

    fn image_with_resident(
        &mut self,
        link: Link<Texture>,
        resident_pages: Option<&BTreeMap<ResidencyKey, PageId>>,
    ) -> Result<(Image, Packing), Error> {
        let index = if let Some(&i) = self.page_index.get(&link) {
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
            let rkey = pack_texture_residency_key(self.pack.graph(), link);
            let idx = self.pages.len();
            if let Some(&page_id) = resident_pages.and_then(|m| m.get(&rkey)) {
                self.pages.push(Input::Resident(rkey, t, page_id));
            } else {
                self.charge(t.gpu_bytes())?;
                self.pages.push(Input::Texture(rkey, t));
            }
            self.page_index.insert(link, idx);
            idx
        };
        Ok((
            Image {
                page: PageId::new(index as u32),
                layer: 0,
            },
            match self.pages[index] {
                Input::Texture(_, t) | Input::Resident(_, t, _) => t.packing(),
                Input::Solid(_) => unreachable!(),
            },
        ))
    }

    pub fn bind(&mut self, link: Link<assets::Material>) -> Result<crate::MaterialId, Error> {
        self.tinted_with_resident(link, [1.; 4], false, None)
    }

    pub(crate) fn tinted_with_resident(
        &mut self,
        link: Link<assets::Material>,
        tint: [f32; 4],
        is_faint: bool,
        resident: Option<ResidentLookup<'_>>,
    ) -> Result<crate::MaterialId, Error> {
        let own = SurfaceKey {
            link,
            tint: tint.map(f32::to_bits),
            is_faint,
        };
        let id = |i: usize| crate::MaterialId::new(i as u32);
        if let Some(&i) = self.table_index.get(&own) {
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
            .compile(material, resident)
            .inspect_err(|_| self.restore(before))?;
        for (value, factor) in surface.tint.iter_mut().zip(tint) {
            *value *= factor;
        }
        if is_faint && surface.blend == Blend::Opaque {
            surface.blend = Blend::Alpha;
            surface.casts_shadow = false;
        }
        let idx = self.table.len();
        self.table.push((own, surface));
        self.table_index.insert(own, idx);
        Ok(id(idx))
    }

    fn compile(
        &mut self,
        source: &assets::Material,
        resident: Option<ResidentLookup<'_>>,
    ) -> Result<Material, Error> {
        let p = Params(source);
        let family = match source.shader.trim_end_matches(".vfx") {
            "hero" | "hero_fluid" => Surface::Hero,
            "global_lit_simple" | GRASS => Surface::GlobalLit,
            "multiblend" | "dota_terrain" => Surface::MultiBlend,
            "water_dota" => Surface::Water,
            "crystal" | ICE => Surface::Crystal,
            _ => return Err(Error::Invalid("unsupported VMAT family")),
        };
        // The game also blurs what is behind ice. Here it is only seen through it.
        let ice = source.shader.trim_end_matches(".vfx") == ICE;
        let grass = source.shader.trim_end_matches(".vfx") == GRASS;
        let base = match family {
            Surface::MultiBlend => "g_tColor0",
            _ if ice => "g_tColorTranslucency",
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
        let resident_pages = resident.map(|r| r.pages);
        let resident_cubes = resident.map(|r| r.cubes);
        let mut texture = |key: &str| {
            let link = if key == "g_tFlow" {
                flow.or_else(|| source.texture(key))
            } else {
                source.texture(key)
            };
            link.map(|link| self.image_with_resident(link, resident_pages))
                .transpose()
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
        m.double_sided = grass || p.enabled("F_RENDER_BACKFACES");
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
        } else if ice || grass || p.enabled("F_TRANSLUCENT") && m.cutoff == 0. {
            m.blend = Blend::Alpha;
        }
        if grass {
            // Its shader asks for half a level less than fits.
            m.mip_scale = std::f32::consts::FRAC_1_SQRT_2;
            m.shines_by_green = true;
        }
        if m.blend != Blend::Opaque {
            m.casts_shadow = false;
        }
        let relief = if ice {
            "g_tNormalSpecularMask"
        } else {
            "g_tNormal"
        };
        m.normal = texture(relief)?.map(normal);
        m.bump_strength = p.scalar("g_flBumpStrength", 1.0).max(0.0);
        let int_param = |name: &str| {
            source
                .parameters
                .iter()
                .rev()
                .find_map(|param| match param.value {
                    Value::Int(n) if param.name == name => Some(n),
                    _ => None,
                })
                .unwrap_or(0)
        };
        let mut pending_cube_ext: Option<Link<Texture>> = None;
        let mut pending_cube_int: Option<Link<Texture>> = None;
        match family {
            Surface::Hero => {
                m.masks = [
                    texture("g_tMasks1")?.map(|v| v.0),
                    texture("g_tMasks2")?.map(|v| v.0),
                ];
                m.fresnel = texture("g_tFresnelWarp")?.map(|v| v.0);
                m.diffuse_warp = texture("g_tDiffuseWarp")?.map(|v| v.0);
                m.ambient_scale = p.scalar("g_flAmbientScale", 1.);
                m.illumination = p.scalar("g_flIlluminationScale", 1.);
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
                m.texcoord = texcoord_rows(
                    p.rgb("g_vTexCoordScale", [1.; 3]),
                    p.scalar("g_flTexCoordRotation", 0.),
                    p.rgb("g_vTexCoordOffset", [0.; 3]),
                );
                let detail_mode = int_param("F_DETAIL");
                if detail_mode != 0 {
                    m.detail = texture("g_tDetail")?.map(|v| v.0);
                    let d_scale = p.rgb("g_vDetailTexCoordScale", [1.0, 1.0, 0.0]);
                    let d_off = p.rgb("g_vDetailTexCoordOffset", [0.0, 0.0, 0.0]);
                    let d_rot = p.scalar("g_flDetailTexCoordRotation", 0.0).to_radians();
                    m.detail_params = [
                        p.scalar("g_flDetailBlendFactor", 0.0).max(0.0),
                        p.scalar("g_flDetailBlendToFull", 0.0).clamp(0.0, 1.0),
                        d_scale[0],
                        d_scale[1],
                    ];
                    m.detail_offset_rot_mode = [d_off[0], d_off[1], d_rot, detail_mode as f32];
                    m.detail_tint = p.color("g_vDetail1ColorTint");
                }
                if p.enabled("F_SPECULAR_CUBE_MAP") {
                    pending_cube_ext = source.texture("g_tCubeMap");
                    m.env_params = [
                        p.scalar("g_flCubeMapScalar", p.scalar("g_flEnvMapScalar", 1.0))
                            .max(0.0),
                        p.scalar("g_flEnvMapBlendToFull", 0.0).clamp(0.0, 1.0),
                        f32::from(p.enabled("F_MASK_CUBE_MAP_BY_METALNESS")),
                        0.0,
                    ];
                }
            }
            Surface::GlobalLit => {
                m.tint[3] *= p.scalar("g_flOpacityScale", 1.0).max(0.0);
                m.modulate_specular_by_alpha = p.enabled("F_MODULATE_SPECULAR_BY_ALPHA");
                m.overlay_bias = p.enabled("F_OVERLAY");
                if p.enabled("F_TINT_MASK") {
                    m.masks[0] = texture("g_tTintMask")?.map(|v| v.0);
                }
                if p.enabled("F_SPECULAR") {
                    m.masks[1] = texture("g_tSpecular")?.map(|v| v.0);
                    m.specular = [p.scalar("g_flSpecularIntensity", 1.); 3];
                    m.specular_bloom = p.scalar("g_flSpecularBloom", 0.0).max(0.0);
                    m.exponent = p.scalar("g_flSpecularExponent", 0.0);
                }
                let scroll_mode = int_param("F_SCROLL_UV");
                if scroll_mode != 0 {
                    m.scroll_mask = texture("g_tScrollSpeed")?.map(|v| v.0);
                    let dir = p.rgb("g_vScrollUvDirection", [0.; 3]);
                    let speed = p.scalar("g_flScrollUvSpeed", 0.0);
                    m.scroll_uv[0] = dir[0] * speed;
                    m.scroll_uv[1] = dir[1] * speed;
                    m.scroll_uv[2] = scroll_mode as f32;
                }
                if p.enabled("F_ALPHA_ANGLE_POWER") {
                    m.scroll_uv[3] = p.scalar("g_flAlphaAnglePower", 1.0).max(0.0);
                }
            }
            Surface::MultiBlend => {
                m.worldspace_uvs = p.enabled("F_WORLDSPACE_UVS");
                let layer = |i: usize, color, packing| Layer {
                    color,
                    ycocg: packing == Packing::YCoCg,
                    scale: p.scalar(&format!("g_flTexCoordScale{i}"), 1.),
                    rotation_degrees: p.scalar(&format!("g_flTexCoordRotate{i}"), 0.),
                    tint: p.color(&format!("g_vColorTint{i}")),
                    secondary: p.color(&format!("g_vColorTintB{i}")),
                    normal: None,
                    specular: None,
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
                if p.enabled("F_SPECULAR") {
                    m.specular = [p.scalar("g_flSpecularIntensity", 1.0); 3];
                    m.specular_bloom = p.scalar("g_flSpecularBloom", 0.0).max(0.0);
                    m.exponent = p.scalar("g_flSpecularExponent", 0.0);
                    for (i, l) in layers.iter_mut().enumerate() {
                        l.specular = texture(&format!("g_tSpecular{i}"))?.map(|v| v.0);
                    }
                }
                if p.enabled("F_TINT_MASK") {
                    m.masks[0] = texture("g_tTintMasks")?.map(|v| v.0);
                }
                m.terrain = Some(layers);
            }
            Surface::Crystal => {
                m.tint[3] *= p.scalar("g_flOpacityScale", 1.0).max(0.0);
                if ice {
                    m.is_ice = true;
                    m.ambient_scale = p.scalar("g_flInteriorAmbientLightScale", 0.0).max(0.0);
                    m.detail_tint = p.rgb("g_vInteriorLightTint", [1.0; 3]);
                    m.rim = p.color("g_vEnvironmentMapTint");
                    let shine = p.scalar("g_flSpecularScale", 1.0).max(0.0);
                    m.specular = p.color("g_vSpecularColor").map(|c| c * shine);
                    m.exponent = p.scalar("g_flSpecularExponent", 16.0).max(1.0);
                    let mix_p = p.rgb("g_vInteriorMixParams", [0.0, 1.0, 0.65]);
                    let direct_scale = p.scalar("g_flInteriorDirectLightScale", 0.5).max(0.0);
                    m.detail_params = [direct_scale, mix_p[0], mix_p[1], mix_p[2]];
                    let tex_scale = p.scalar("g_flTexCoordScale", 0.005).max(1e-5);
                    m.detail_offset_rot_mode = [
                        tex_scale * 200.0,
                        p.scalar("g_flFresnelBumpStrength", 1.0).max(0.0),
                        0.0,
                        0.0,
                    ];
                    pending_cube_ext = source
                        .texture("g_tEnvironmentMap")
                        .or_else(|| source.texture("g_tCubeMap"));
                    let around = p.scalar("g_flEnvironmentMapBoost", 1.0).max(0.0);
                    m.env_params = [around, 0.0, 2.5, 0.08];
                } else {
                    let shine = p.scalar("g_flSpecularScale", 1.0);
                    m.specular = [p.scalar("g_flSpecularIntensity", shine); 3];
                    m.exponent = p.scalar("g_flSpecularExponent", 0.0);
                    pending_cube_ext = source
                        .texture("g_tCubeMapExterior")
                        .or_else(|| source.texture("g_tCubeMap"))
                        .or_else(|| source.texture("g_tEnvironmentMap"));
                    pending_cube_int = source.texture("g_tCubeMapInterior");
                    let around = p.scalar("g_flEnvironmentMapBoost", 1.0);
                    m.env_params = [
                        p.scalar("g_flCubeMapScalarExterior", around).max(0.0),
                        p.scalar("g_flCubeMapScalarInterior", 1.0).max(0.0),
                        p.scalar("g_flFresnelExponent", 2.0).max(0.1),
                        p.scalar("g_flFresnelReflectance", 0.0).clamp(0.0, 1.0),
                    ];
                }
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
                    fresnel: p.enabled("F_FRESNEL"),
                    force_fog_override: p.enabled("F_FORCE_FOG_OVERRIDE"),
                    fog_override_min: p.scalar("g_flForceFogOverrideMin", 0.),
                    fog_override_max: p.scalar("g_flForceFogOverrideMax", 0.),
                });
            }
            Surface::Unlit => unreachable!(),
        }
        drop(texture);
        if let Some(link) = pending_cube_ext {
            m.cube_map_exterior = Some(self.cube_with_resident(link, resident_cubes)?);
        }
        if let Some(link) = pending_cube_int {
            m.cube_map_interior = Some(self.cube_with_resident(link, resident_cubes)?);
        }
        if p.enabled("F_FULLBRIGHT") && matches!(family, Surface::GlobalLit | Surface::Hero) {
            m.surface = Surface::Unlit;
        }
        // In Dota 2 build 7029 global_lit_simple.vfx, forward additive and non-overlay
        // translucent draws skip global lighting unless F_ALLOW_LIGHTING_ON_TRANSLUCENT is set.
        if family == Surface::GlobalLit
            && !grass
            && !p.enabled("F_ALLOW_LIGHTING_ON_TRANSLUCENT")
            && (m.blend == Blend::Additive || (m.blend == Blend::Alpha && !p.enabled("F_OVERLAY")))
        {
            m.surface = Surface::Unlit;
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::{dota_filmic, texcoord_rows};

    /// The sheet of gold on who rolls in build 7029 is four times as wide as its mesh.
    #[test]
    fn a_texture_is_scaled_and_turned_about_its_middle_and_then_shifted() {
        let place = |rows: [[f32; 3]; 2], [u, v]: [f32; 2]| {
            rows.map(|[along, across, shift]| along * u + across * v + shift)
        };
        let is_at = |[u, v]: [f32; 2], [x, y]: [f32; 2]| (u - x).abs().max((v - y).abs()) < 1e-6;
        let plain = texcoord_rows([1.0; 3], 0.0, [0.0; 3]);
        assert_eq!(place(plain, [0.2, 0.9]), [0.2, 0.9]);
        let scaled = texcoord_rows([4.0, 2.0, 0.0], 0.0, [0.0; 3]);
        assert!(is_at(place(scaled, [0.5, 0.5]), [0.5, 0.5]));
        assert!(is_at(place(scaled, [0.75, 0.75]), [1.5, 1.0]));
        let turned = texcoord_rows([1.0; 3], 90.0, [0.1, 0.0, 0.0]);
        assert!(is_at(place(turned, [1.0, 0.5]), [0.6, 1.0]));
    }

    #[test]
    fn dota_filmic_is_monotonic_clamped_and_matches_7029_points() {
        assert_eq!(dota_filmic(0.0), 0.0);
        assert_eq!(dota_filmic(-1.0), 0.0);
        assert_eq!(dota_filmic(f32::NAN), 0.0);
        assert_eq!(dota_filmic(f32::NEG_INFINITY), 0.0);
        assert_eq!(dota_filmic(f32::INFINITY), 1.0);
        assert_eq!(dota_filmic(1.0e6), 1.0);

        // Verified Dota 2 build 7029 points: shadows deepen, midtones lift.
        assert!((dota_filmic(0.05) - 0.037_446).abs() < 1e-4);
        assert!((dota_filmic(0.10) - 0.081_489).abs() < 1e-4);
        assert!((dota_filmic(0.50) - 0.543_869).abs() < 1e-4);

        let mut prev = 0.0_f32;
        for step in 0..=2000 {
            let x = step as f32 * 0.01;
            let y = dota_filmic(x);
            assert!(y.is_finite() && (0.0..=1.0).contains(&y));
            assert!(y >= prev, "non-monotonic at x={x}: {y} < {prev}");
            prev = y;
        }
    }
}
