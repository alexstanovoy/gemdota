//! Pure, `wgpu`-free scene, surface, overlay, and particle draw records.
use crate::{DrawError, ResidencyKey};
use gemdota2_assets::texture::Format as AssetTextureFormat;

macro_rules! id {
    ($name:ident, $base:ty) => {
        #[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name($base);

        impl $name {
            #[must_use]
            pub const fn new(value: $base) -> Self {
                Self(value)
            }
            #[must_use]
            pub const fn get(self) -> $base {
                self.0
            }
        }
    };
}

id!(ModelId, u32);
id!(MaterialId, u32);
id!(PageId, u32);
id!(CubePageId, u32);
id!(OverlayPageId, u32);
id!(Epoch, u64);
id!(QuadIndex, u32);

impl OverlayPageId {
    /// Pinned mutable glyph/mask atlas slot in the isolated overlay page table.
    pub const ATLAS: Self = Self(0);
    /// Dynamic offscreen slot `1`: separable Gaussian backdrop blur (`blur: gaussian(...)`).
    pub const BLUR: Self = Self(1);
    /// Dynamic offscreen slot `2`: `<DOTAScenePanel>` / `<DOTAPortrait>` 3D sub-viewport target.
    pub const SCENE_PORTRAIT: Self = Self(2);
    /// Dynamic offscreen slot `3`: `<DOTAParticleScenePanel>` UI particle sub-viewport target.
    pub const SCENE_PARTICLE: Self = Self(3);
    /// Dynamic slots `4` and `5`: the pictures of films that play.
    pub const FILMS: [Self; 2] = [Self(4), Self(5)];
}

/// Presentation fraction in the current pair of published observations.
/// Endpoints are exact. A discontinuity uses the new observation twice.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sample(u32);

impl Sample {
    pub const START: Self = Self(0);
    pub const END: Self = Self(65536);

    /// Use the engine's half-open frame fraction directly, without a time conversion.
    #[must_use]
    pub const fn from_q16(fraction: u16) -> Self {
        Self(fraction as u32)
    }

    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }

    pub fn at(
        time: crate::GameTime,
        from: crate::GameTime,
        to: crate::GameTime,
    ) -> Result<Self, DrawError> {
        if from >= to {
            return Err(DrawError::Time);
        }
        let elapsed = time
            .micros()
            .clamp(from.micros(), to.micros())
            .abs_diff(from.micros());
        let duration = to.micros().abs_diff(from.micros());
        let fraction = match elapsed.checked_mul(65536) {
            Some(n) => (n / duration) as u32,
            None => ((u128::from(elapsed) << 16) / u128::from(duration)) as u32,
        };
        Ok(Self(fraction))
    }
}

/// A slot within one model pool. Generations strictly increase on reuse within an epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstanceId {
    pub model: ModelId,
    pub slot: u32,
    pub generation: u32,
}

/// Z-up. Signed Q16.16 world units and unit quaternion [x, y, z, w].
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub origin: [i32; 3],
    /// World yaw in binary angles, composed after the model rotation.
    pub facing: u16,
    pub rotation: [f32; 4],
    pub scale: f32,
}

impl Transform {
    pub const IDENTITY: Self = Self {
        origin: [0; 3],
        facing: 0,
        rotation: [0., 0., 0., 1.],
        scale: 1.,
    };
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub from: Transform,
    pub to: Transform,
    /// Conservative world radius around the interpolated origin for the entire
    /// bracket, including scale, animation and attachments. In whole units.
    pub radius: u16,
    /// Linear. One that is not wholly opaque casts no shadow.
    pub tint: [f32; 4],
    /// What of it is less opaque than this is not there. None is as its materials ask.
    #[cfg_attr(feature = "fixture", serde(default))]
    pub cut: Option<f32>,
}

/// Vertex buffer packing family for 3D geometry chunks.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum VertexFamily {
    /// 144 B skinned actor / wearable vertex.
    Skinned = 0,
    /// 32 B compact static world / prop / water vertex.
    Static = 1,
    /// 40 B compact terrain multiblend vertex.
    Terrain = 2,
}

/// Three rows of an affine model-space skin matrix, including inverse bind, Q16.16.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bone(pub [[i32; 4]; 3]);

impl Bone {
    pub const IDENTITY: Self = Self([[65536, 0, 0, 0], [0, 65536, 0, 0], [0, 0, 65536, 0]]);

    /// Model × inverse-bind, column-major input to row-major Q16.16 storage.
    pub fn from_columns(matrix: [[f32; 4]; 4]) -> Result<Self, DrawError> {
        let mut rows = [[0; 4]; 3];
        for (i, column) in matrix.into_iter().enumerate() {
            for (row, v) in rows.iter_mut().zip(column) {
                let value = (v * 65536.).round();
                if !(-2147483648.0..2147483648.0).contains(&value) {
                    return Err(DrawError::Invalid("skin matrix range"));
                }
                row[i] = value as i32;
            }
        }
        Ok(Self(rows))
    }
}

/// Hardware blend mode for one overlay quad.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum OverlayBlend {
    #[default]
    Normal = 0,
    Screen = 1,
    Overlay = 2,
}

/// Soft shadow rendering mode for one overlay quad.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum OverlayShadow {
    #[default]
    None = 0,
    OuterFill = 1,
    OuterHollow = 2,
    Inset = 3,
}

/// One stop of a parsed CSS gradient, in sRGB `[0, 1]` for perceptual interpolation.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GradientStop {
    pub offset: f32,
    pub srgb: [f32; 4],
}

/// One analytical linear or radial gradient in normalized `[0, 1]` quad coordinates.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gradient {
    pub radial: bool,
    pub points: [f32; 4],
    pub radii: [f32; 2],
    pub stop_count: u8,
    pub stops: [GradientStop; 8],
}

/// Optional opacity-mask texture bound on `@group(1)` for an overlay quad.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpacityMask {
    pub page: OverlayPageId,
    pub layer: u32,
    pub uv: [f32; 4],
    pub ycocg: bool,
    pub strength: f32,
    /// When true, scale both linear RGB colour and alpha cover by the mask texel instead of
    /// applying CSS luminance opacity masking.
    #[cfg_attr(feature = "fixture", serde(default))]
    pub modulate_rgba: bool,
}

/// Optional radial sector clip (clockwise from 12 o'clock, angles in radians).
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadialClip {
    pub center: [f32; 2],
    pub start: f32,
    pub sweep: f32,
}

/// The UI supplies paint order and already sampled transforms. Corners run
/// clockwise from top left in 1/64 physical pixels. Clip is [left,top,right,bottom).
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    /// None selects the mutable overlay atlas (`OverlayPageId::ATLAS`). Some selects
    /// a resident overlay image page without repacking or changing painter order.
    pub page: Option<OverlayPageId>,
    /// Linear brightness, saturation and contrast multipliers.
    pub filters: [f32; 3],
    /// Hue rotation in radians.
    pub hue: f32,
    /// Corner radius in Q26.6 physical pixels (used when `radii` is all zero).
    pub radius: i32,
    /// Per-corner radii `[tl, tr, br, bl]` in Q26.6 physical pixels.
    pub radii: [i32; 4],
    /// Hollow border stroke widths `[top, right, bottom, left]` in Q26.6 (`[0; 4]` = filled). A straight
    /// side shows the whole pixels of its width, and a round corner the part of one as well.
    /// For an outer shadow, the insets from this quad to the panel box that casts it instead, and for
    /// an inner one, those to the hole that it leaves.
    pub border: [i32; 4],
    /// Optional clockwise sweep fraction, starting at 12 o'clock.
    pub progress: Option<f32>,
    /// Optional explicit radial sector clip (overrides `progress` when set).
    pub radial_clip: Option<RadialClip>,
    pub shadow_blur: i32,
    pub shadow_mode: OverlayShadow,
    pub silhouette: bool,
    pub blend: OverlayBlend,
    /// Optional 0-based index into `Delta::Gradients` when rendering a gradient fill.
    pub gradient: Option<u32>,
    pub opacity_mask: Option<OpacityMask>,
    /// Optional 1-based index into `Delta::Gradients` for `opacity-brush`, or 0 for none.
    pub opacity_brush: u32,
    pub corners: [[i32; 2]; 4],
    pub clip: [i32; 4],
    pub uv: [f32; 4],
    pub layer: u32,
    pub tint: [f32; 4],
    /// Treat red as glyph coverage in a mask atlas.
    pub mask: bool,
    /// Decode scaled YCoCg in the colour pass. Exclusive with mask.
    pub ycocg: bool,
    /// 1-based index into the overlay's complex clip table, or 0 for scissor only.
    pub clip_node: u32,
}

impl Default for Quad {
    fn default() -> Self {
        Self {
            page: None,
            filters: [1.0; 3],
            hue: 0.0,
            radius: 0,
            radii: [0; 4],
            border: [0; 4],
            progress: None,
            radial_clip: None,
            shadow_blur: 0,
            shadow_mode: OverlayShadow::None,
            silhouette: false,
            blend: OverlayBlend::Normal,
            gradient: None,
            opacity_mask: None,
            opacity_brush: 0,
            corners: [[0; 2]; 4],
            clip: [0; 4],
            uv: [0.0, 0.0, 1.0, 1.0],
            layer: 0,
            tint: [1.0; 4],
            mask: false,
            ycocg: false,
            clip_node: 0,
        }
    }
}

/// One transformed or rounded ancestor clip node in the overlay clip tree.
/// `parent` is a 1-based index into the same slice, or 0 for root.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipRegion {
    pub parent: u32,
    pub corners: [[i32; 2]; 4],
    pub axes: [bool; 2],
    pub radius: i32,
    pub radii: [i32; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct Overlay<'a> {
    /// Dedicated UI/overlay texture pages, completely isolated from 3D `Scene::pages`.
    /// `pages[0]` (`OverlayPageId::ATLAS`) is the pinned mutable glyph/mask atlas.
    pub pages: &'a [Page<'a>],
    pub capacity: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum Delta<'a> {
    Spawn(InstanceId, Instance, &'a [Bone]),
    Keyframe(InstanceId, Instance),
    Palette(InstanceId, &'a [Bone]),
    Despawn(InstanceId),
    Style(InstanceId, Style),
    /// Paint a live instance with one of the looks of status effects, by its number, or with none. It
    /// takes the place of a finish.
    Paint(InstanceId, Option<u16>),
    /// Mark a live instance as offscreen-only (`true`: drawn only by ScenePanel offscreen passes,
    /// skipped by main world & shadow culling) or normal (`false`).
    Offscreen(InstanceId, bool),
    /// Overwrite or append a contiguous range in paint order. Holes are invalid.
    Quads {
        first: QuadIndex,
        items: &'a [Quad],
    },
    TruncateQuads(u32),
    /// Replace the overlay's transformed/rounded ancestor clip table.
    Clips(&'a [ClipRegion]),
    /// Replace the overlay's analytical CSS gradient table.
    Gradients(&'a [Gradient]),
    /// Replace a rectangle of a single-mip atlas in its native format. For
    /// compressed pages supply complete blocks and block-aligned coordinates.
    Atlas {
        layer: u32,
        origin: [u32; 2],
        size: [u32; 2],
        bytes: &'a [u8],
    },
    /// A rectangle of the already projected sight mask, row-major R8.
    Fog {
        origin: [u32; 2],
        size: [u32; 2],
        visibility: &'a [u8],
    },
}

/// Apply atomically, in order. Recover a gap with a fresh baseline.
#[derive(Clone, Copy, Debug)]
pub struct Batch<'a> {
    pub epoch: Epoch,
    pub sequence: u64,
    pub changes: &'a [Delta<'a>],
}

/// Pure, `wgpu`-free texture page and render-target format vocabulary.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum PageFormat {
    R8Unorm = 0,
    Rg8Unorm = 1,
    Rgba8Unorm = 2,
    Rgba8UnormSrgb = 3,
    Bgra8Unorm = 4,
    Bgra8UnormSrgb = 5,
    Rgba16Float = 6,
    Bc1RgbaUnorm = 7,
    Bc1RgbaUnormSrgb = 8,
    Bc3RgbaUnorm = 9,
    Bc3RgbaUnormSrgb = 10,
    Bc4RUnorm = 11,
    Bc5RgUnorm = 12,
    Bc6hRgbUfloat = 13,
    Bc7RgbaUnorm = 14,
    Bc7RgbaUnormSrgb = 15,
    Etc2Rgb8Unorm = 16,
    Etc2Rgb8UnormSrgb = 17,
    Etc2Rgba8Unorm = 18,
    Etc2Rgba8UnormSrgb = 19,
    Astc4x4Unorm = 20,
    Astc4x4UnormSrgb = 21,
    Astc6x6Unorm = 22,
    Astc6x6UnormSrgb = 23,
}

impl PageFormat {
    #[must_use]
    pub const fn from_asset(format: AssetTextureFormat, srgb: bool) -> Self {
        match (format, srgb) {
            (AssetTextureFormat::Bc1, false) => Self::Bc1RgbaUnorm,
            (AssetTextureFormat::Bc1, true) => Self::Bc1RgbaUnormSrgb,
            (AssetTextureFormat::Bc3, false) => Self::Bc3RgbaUnorm,
            (AssetTextureFormat::Bc3, true) => Self::Bc3RgbaUnormSrgb,
            (AssetTextureFormat::Bc4, _) => Self::Bc4RUnorm,
            (AssetTextureFormat::Bc5, _) => Self::Bc5RgUnorm,
            (AssetTextureFormat::Bc6h, _) => Self::Bc6hRgbUfloat,
            (AssetTextureFormat::Bc7, false) => Self::Bc7RgbaUnorm,
            (AssetTextureFormat::Bc7, true) => Self::Bc7RgbaUnormSrgb,
            (AssetTextureFormat::Etc2Rgb, false) => Self::Etc2Rgb8Unorm,
            (AssetTextureFormat::Etc2Rgb, true) => Self::Etc2Rgb8UnormSrgb,
            (AssetTextureFormat::Etc2Rgba, false) => Self::Etc2Rgba8Unorm,
            (AssetTextureFormat::Etc2Rgba, true) => Self::Etc2Rgba8UnormSrgb,
            (AssetTextureFormat::Astc4, false) => Self::Astc4x4Unorm,
            (AssetTextureFormat::Astc4, true) => Self::Astc4x4UnormSrgb,
            (AssetTextureFormat::Astc6, false) => Self::Astc6x6Unorm,
            (AssetTextureFormat::Astc6, true) => Self::Astc6x6UnormSrgb,
        }
    }

    /// Whether a frame can be drawn to it. Everything is blended as light, so the target has to turn
    /// that into stored numbers by itself: one of 8 bits a channel that does not is refused.
    #[must_use]
    pub const fn is_output_format(self) -> bool {
        matches!(
            self,
            Self::Bgra8UnormSrgb | Self::Rgba8UnormSrgb | Self::Rgba16Float
        )
    }

    #[must_use]
    pub const fn is_bgra(self) -> bool {
        matches!(self, Self::Bgra8Unorm | Self::Bgra8UnormSrgb)
    }

    #[must_use]
    pub const fn is_srgb(self) -> bool {
        matches!(
            self,
            Self::Rgba8UnormSrgb
                | Self::Bgra8UnormSrgb
                | Self::Bc1RgbaUnormSrgb
                | Self::Bc3RgbaUnormSrgb
                | Self::Bc7RgbaUnormSrgb
                | Self::Etc2Rgb8UnormSrgb
                | Self::Etc2Rgba8UnormSrgb
                | Self::Astc4x4UnormSrgb
                | Self::Astc6x6UnormSrgb
        )
    }
}

/// All layers have identical format, mip count and dimensions. Tight rows,
/// mip-major, largest mip first. Compression is chosen before fetching the pack.
#[derive(Clone, Copy, Debug)]
pub struct Page<'a> {
    /// Physical storage rounded up to a whole compression block.
    pub size: [u32; 2],
    /// Visible top-left rectangle, excluding block padding.
    pub display: [u32; 2],
    pub layers: u32,
    pub mips: u32,
    pub format: PageFormat,
    pub data: &'a [u8],
}

/// Host-supplied owned overlay texture page (e.g. rasterized UI gradients or stock icons).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedPage {
    pub size: [u32; 2],
    pub display: [u32; 2],
    pub layers: u32,
    pub mips: u32,
    pub format: PageFormat,
    pub data: Vec<u8>,
}

impl OwnedPage {
    #[must_use]
    pub fn as_page(&self) -> Page<'_> {
        Page {
            size: self.size,
            display: self.display,
            layers: self.layers,
            mips: self.mips,
            format: self.format,
            data: &self.data,
        }
    }
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Image {
    pub page: PageId,
    pub layer: u32,
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlayImage {
    pub page: OverlayPageId,
    pub layer: u32,
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NormalPacking {
    Rgb = 1,
    Rg,
    AlphaGreen,
    HemiOct,
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Surface {
    Unlit,
    Hero,
    GlobalLit,
    /// Four consecutive layers of the colour page, weighted by vertex blends.
    MultiBlend,
    Water,
    Crystal,
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Blend {
    Opaque = 0,
    Alpha = 1,
    Additive = 2,
    /// Light added at full strength over what the alpha darkens.
    BlendAdd = 3,
    /// Halfway from `Additive` to `Alpha`.
    HalfBlendAdd = 4,
    /// Halfway from `Additive` to `BlendAdd`.
    NegHalfBlendAdd = 5,
    /// What is behind times twice the colour, so middle grey leaves it as it is.
    Mod2x = 6,
}

impl Blend {
    /// The share of its alpha a particle darkens what is behind by. Below zero, the alpha does
    /// not dim the particle's own light.
    #[must_use]
    pub const fn coverage(self) -> f32 {
        match self {
            Self::Opaque | Self::Alpha | Self::Mod2x => 1.0,
            Self::Additive => 0.0,
            Self::BlendAdd => -1.0,
            Self::HalfBlendAdd => 0.5,
            Self::NegHalfBlendAdd => -0.5,
        }
    }
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    pub color: Image,
    pub scale: f32,
    pub rotation_degrees: f32,
    pub tint: [f32; 3],
    pub secondary: [f32; 3],
    pub offset: [f32; 2],
    pub scroll: [f32; 2],
    pub normal: Option<(Image, NormalPacking)>,
    pub specular: Option<Image>,
    pub ycocg: bool,
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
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
    pub fresnel: bool,
    pub force_fog_override: bool,
    pub fog_override_min: f32,
    pub fog_override_max: f32,
}

/// Cooked linear parameters. None means the VMAT has no such input. A missing
/// required texture must stay out of the scene until its page is available.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub terrain: Option<[Layer; 4]>,
    pub water: Option<Water>,
    pub surface: Surface,
    pub color: Image,
    /// Scaled YCoCg in a linear BC3-equivalent image.
    pub ycocg: bool,
    pub normal: Option<(Image, NormalPacking)>,
    pub fresnel: Option<Image>,
    pub diffuse_warp: Option<Image>,
    pub ambient_scale: f32,
    /// How much of all the light that falls on a hero shows.
    pub illumination: f32,
    pub specular_scale: f32,
    /// `global_lit_simple` / `multiblend` `g_flSpecularBloom` multiplier on `g_tSpecular.b` (default `0.0`).
    pub specular_bloom: f32,
    pub rim_floor: f32,
    pub warp_rows: bool,
    pub warp_after_shadow: bool,
    /// Minimum VMAT mask values for diffuse warp, metal, glow, specular and exponent.
    pub floors: [f32; 5],
    /// Hero masks 1/2 or prop tint/specular masks.
    pub masks: [Option<Image>; 2],
    /// Linear `g_tScrollSpeed` map (`global_lit_simple` `F_SCROLL_UV`: `.g` = scroll speed,
    /// `.a` = static un-scrolled translucency mask).
    pub scroll_mask: Option<Image>,
    /// `[dir_x * speed, dir_y * speed, scroll_mode, alpha_angle_power]` for `global_lit_simple`.
    pub scroll_uv: [f32; 4],
    /// Normal-map bump scale (`g_flBumpStrength`, default `1.0`).
    pub bump_strength: f32,
    /// `multiblend` `F_WORLDSPACE_UVS`: rotate terrain UVs around `(0,0)` rather than `(0.5,0.5)`.
    pub worldspace_uvs: bool,
    /// `global_lit_simple` `F_MODULATE_SPECULAR_BY_ALPHA`: scale specular by base texture alpha.
    pub modulate_specular_by_alpha: bool,
    /// `grasstile_preview`: the map of what shines has it in green, where others have what glows.
    pub shines_by_green: bool,
    /// `ice_surface_dota`: translucent ice/blob surface with interior lighting and masked specular.
    pub is_ice: bool,
    /// How much smaller its textures are taken to be drawn than they are, to show a sharper level of
    /// them. 1 for the level that fits.
    pub mip_scale: f32,
    /// `global_lit_simple` `F_OVERLAY`: apply negative depth bias to prevent terrain z-fighting.
    pub overlay_bias: bool,
    /// `hero`: where on its textures a place of the mesh lies: the rows that turn the coordinates of
    /// the one into those of the other.
    pub texcoord: [[f32; 3]; 2],
    /// `hero` `F_DETAIL` detail texture (`g_tDetail`).
    pub detail: Option<Image>,
    /// `hero` `[g_flDetailBlendFactor, g_flDetailBlendToFull, scale_x, scale_y]`.
    pub detail_params: [f32; 4],
    /// `hero` `[offset_x, offset_y, rotation_rad, F_DETAIL mode]`.
    pub detail_offset_rot_mode: [f32; 4],
    /// `hero` `g_vDetail1ColorTint` (linear RGB).
    pub detail_tint: [f32; 3],
    /// `hero` `g_tCubeMap` or `crystal` `g_tCubeMapExterior`.
    pub cube_map_exterior: Option<CubePageId>,
    /// `crystal` `g_tCubeMapInterior`.
    pub cube_map_interior: Option<CubePageId>,
    /// `hero`: `[cube_scalar, env_blend_to_full, mask_by_metalness, 0.0]`;
    /// `crystal`: `[cube_scalar_ext, cube_scalar_int, fresnel_exp, fresnel_refl]`.
    pub env_params: [f32; 4],
    pub tint: [f32; 4],
    pub secondary_tint: [f32; 3],
    pub specular: [f32; 3],
    pub exponent: f32,
    pub rim: [f32; 3],
    pub emission: [f32; 3],
    pub cutoff: f32,
    pub blend: Blend,
    pub casts_shadow: bool,
    pub double_sided: bool,
}

impl Material {
    #[must_use]
    pub fn unlit(color: Image) -> Self {
        Self {
            surface: Surface::Unlit,
            terrain: None,
            water: None,
            color,
            ycocg: false,
            normal: None,
            masks: [None; 2],
            scroll_mask: None,
            scroll_uv: [0.; 4],
            bump_strength: 1.0,
            worldspace_uvs: false,
            modulate_specular_by_alpha: false,
            shines_by_green: false,
            is_ice: false,
            mip_scale: 1.0,
            overlay_bias: false,
            texcoord: [[1., 0., 0.], [0., 1., 0.]],
            detail: None,
            detail_params: [0.0, 0.0, 1.0, 1.0],
            detail_offset_rot_mode: [0.0; 4],
            detail_tint: [1.0; 3],
            cube_map_exterior: None,
            cube_map_interior: None,
            env_params: [0.0; 4],
            fresnel: None,
            diffuse_warp: None,
            ambient_scale: 1.,
            illumination: 1.,
            specular_scale: 1.,
            specular_bloom: 0.,
            rim_floor: 0.,
            warp_rows: false,
            warp_after_shadow: true,
            floors: [0.; 5],
            tint: [1.; 4],
            secondary_tint: [1.; 3],
            specular: [0.; 3],
            exponent: 1.,
            rim: [0.; 3],
            emission: [0.; 3],
            cutoff: 0.,
            blend: Blend::Opaque,
            casts_shadow: false,
            double_sided: false,
        }
    }
}

/// Model space. Up to eight weights sum to 32768 or all vanish for an unskinned vertex.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub position: [i32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
    pub joints: [u16; 8],
    pub weights: [u16; 8],
    pub blend: [f32; 4],
    pub softness: [f32; 4],
    pub paint: [f32; 4],
    /// One more than the number of this vertex in the [`FaceOffset`]s of its instance. Zero for
    /// a vertex no face moves.
    #[cfg_attr(feature = "fixture", serde(default))]
    pub face: u32,
}

/// No expression moves a vertex further than this along an axis, in Q16.16 world units. A renderer
/// leaves as much room around a model when it looks for what is in sight.
pub const FACE_REACH: i32 = 32 << 16;

/// How far an expression moves one vertex of a face from rest, before its bones do. Model space,
/// both in Q16.16.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaceOffset {
    pub position: [i32; 3],
    pub normal: [i32; 3],
}

/// Indexed triangles. Parts sharing a model use the same instances and poses.
/// Supply verified half-open LOD intervals in whole world units. None extends
/// the interval to infinity. Use [0, infinity) for a model with a single LOD.
#[derive(Clone, Copy, Debug)]
pub struct Part<'a> {
    pub vertices: &'a [Vertex],
    pub indices: &'a [u32],
    pub material: MaterialId,
    pub near: u16,
    pub far: Option<u16>,
}

#[derive(Clone, Copy, Debug)]
pub struct Model<'a> {
    pub capacity: u32,
    pub bones: u32,
    /// How many [`FaceOffset`]s each instance has. A face may move vertices that no part draws.
    pub faces: u32,
    pub parts: &'a [Part<'a>],
}

#[derive(Clone, Copy, Debug)]
pub struct Scene<'a> {
    pub epoch: Epoch,
    /// Sequence of the first complete cut, including a baseline after loss.
    pub first_sequence: u64,
    pub pages: &'a [Page<'a>],
    pub materials: &'a [Material],
    pub models: &'a [Model<'a>],
    /// R8, initially dark. The first row is at the minimum world Y.
    pub fog_size: [u32; 2],
    pub overlay: Option<Overlay<'a>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Batching {
    /// Compute writes ordered instance lists and indexed indirect arguments.
    Indirect,
    /// CPU culling, direct instancing. Uses the same geometry and vertex shader.
    Direct,
}

/// Both matrices are column-major, right-handed world to WebGPU clip (depth 0..1).
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Region and day/night sample at the camera focus, when supplied by the map.
    pub environment: Option<Environment>,
    pub sample: Sample,
    pub view_projection: [[f32; 4]; 4],
    pub light_projection: [[f32; 4]; 4],
    pub eye: [i32; 3],
    pub light_direction: [f32; 3],
    pub sun: [f32; 3],
    pub ambient: [f32; 3],
    /// [min X, min Y, width, height] in world units.
    pub fog_bounds: [f32; 4],
    /// Multiplier of linear light in fully fogged areas.
    pub fog_light: f32,
    pub exposure: f32,
}

/// Host-selected physical size and resource budget. The output view must be a
/// matching, single-sample render attachment. No special indirect feature is used.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub size: [u32; 2],
    pub format: PageFormat,
    pub shadow_size: u32,
    pub batching: Batching,
    pub timestamps: bool,
    /// Limit on resident logical GPU payload, excluding the host's output.
    pub max_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameStats {
    pub frame: u64,
    /// Queue uploads after initial geometry, material and page residency.
    pub uploaded_bytes: u64,
    /// Actual draw API calls, including shadow and composite. Buckets without an instance in view
    /// take none.
    pub draws: u32,
    pub compute_dispatches: u32,
}

/// Appearance is a resolved, permission-filtered input. It cannot make
/// undisclosed units visible. The engine resolves stacked effects in order.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Finish {
    #[default]
    Base,
    Invisible,
    Ethereal,
    Stone,
    Frozen,
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub finish: Finish,
    /// Linear RGB and effect weight.
    pub tint: [f32; 4],
    /// Coverage at full weight for translucent effects.
    pub opacity: f32,
    /// Authored grazing highlight strength and exponent.
    pub rim: f32,
    pub exponent: f32,
    /// Linear outline colour and strength. Zero alpha clears selection.
    pub outline: [f32; 4],
}

/// How the second detail of a body is laid over its paint, by the numbers of `hero.vfx`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum StatusDetail {
    #[default]
    None,
    Add,
    AddSelfIllum,
    Mod2x,
    Multiply,
    Crossfade,
}

/// What a status effect paints a body with, by the parameters its material has in the game. Where a
/// number is below nothing, the material keeps its own.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StatusDraw {
    /// The table that its colours go through, and how much of that shows.
    pub warp: Option<ResidencyKey>,
    pub warp_weight: f32,
    /// The picture laid over it.
    pub detail: Option<ResidencyKey>,
    pub detail_mode: StatusDetail,
    pub detail_weight: f32,
    pub detail_scale: f32,
    /// In radians, about the middle of the picture.
    pub detail_turn: f32,
    /// As the script has them, which is how the light takes them.
    pub rim: [f32; 3],
    pub rim_scale: f32,
    pub specular: [f32; 3],
    pub specular_scale: f32,
    pub specular_exponent: f32,
    pub ambient: f32,
    /// Of what a body with a cube map mirrors.
    pub environment: f32,
    /// The least of what the masks of its material say, from none to all of it.
    pub least_specular: f32,
    pub least_exponent: f32,
    pub least_metal: f32,
    pub least_self_illum: f32,
    pub least_diffuse_warp: f32,
    /// How little the shine has of the body's own color. Beyond all of it that is taken away.
    pub least_untinted: f32,
}

/// Verified Dota 2 `7.42a` (`build 7029`, `libclient.so`) stock camera distance baseline
/// used to offset distance fog (`max(camera_distance - STOCK_CAMERA_DISTANCE, 0.0)`).
pub const STOCK_CAMERA_DISTANCE: f32 = 1200.0;

/// Maximum frustum-culled local deferred point lights (`env_deferred_light_client_only` and
/// `env_deferred_light`) uploaded per frame in canonical ascending light-ID order.
pub const MAX_VISIBLE_POINT_LIGHTS: usize = 64;

/// One visible local deferred point light in active render/simulation world space.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLightDraw {
    pub id: u32,
    pub origin: [f32; 3],
    pub color: [f32; 3],
    pub radius: f32,
    /// Normalized inner radius `[0, 1]` before smoothstep falloff begins (`start_falloff`).
    pub start_falloff: f32,
}

/// Linear regional lighting and atmospheric input. Sight itself is always
/// the independently projected `Delta::Fog` mask.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Environment {
    pub sky_tint: [f32; 3],
    pub ambient_direction: [f32; 3],
    /// Colours the light on the rims of heroes. Black stands for none given, and leaves it white.
    pub ambient_unscaled: [f32; 3],
    /// Whether nothing at all falls on what is drawn, and its rims stay dark as well.
    pub is_unlit: bool,
    pub shade: [f32; 3],
    pub shade_unscaled: [f32; 3],
    pub ground: [f32; 3],
    pub sun_scale: f32,
    pub specular: [f32; 3],
    pub specular_direction: [f32; 3],
    pub specular_power: f32,
    pub specular_independence: f32,
    pub ambient_shadow_amount: f32,
    pub distance_fog: [f32; 3],
    pub fog_start: f32,
    pub fog_end: f32,
    pub fog_exponent: f32,
    pub fog_max_density: f32,
    pub camera_distance: f32,
    pub camera_forward: [f32; 3],
    pub no_reflection_fog: bool,
    pub veil_tint: [f32; 3],
    pub veil_darkness: f32,
    pub bloom_scale: f32,
    pub color_lut_enabled: bool,
    pub water_z: f32,
    pub sky_yaw_rad: f32,
    pub height_fog_color: [f32; 3],
    pub height_fog_density: f32,
    pub height_fog_max_z: f32,
    pub height_fog_falloff: f32,
    pub height_fog_exclusion_inner_radius: f32,
    pub height_fog_exclusion_height_bias: f32,
    pub height_fog_scale: [f32; 2],
    pub height_fog_rotation: [f32; 2],
    pub height_fog_scroll0: [f32; 2],
    pub height_fog_scroll1: [f32; 2],
    pub height_fog_type: u8,
    pub cloud_scale: f32,
    pub cloud1_dir_speed: [f32; 3],
    pub cloud2_dir_speed: [f32; 3],
    /// Suppress drifting Fog-of-War cloud haze while leaving FoW sight darkening intact.
    #[cfg_attr(feature = "fixture", serde(default))]
    pub suppress_fow_clouds: bool,
}

impl Environment {
    /// Disable visual atmospheric haze (distance fog, height fog, and drifting FoW clouds)
    /// while leaving Fog of War darkening (`veil_tint`, `veil_darkness`, sight texture) intact.
    pub fn disable_atmospheric_haze(&mut self) {
        self.fog_start = 0.0;
        self.fog_end = 0.0;
        self.fog_max_density = 0.0;
        self.height_fog_density = 0.0;
        self.suppress_fow_clouds = true;
    }
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            sky_tint: [0.0; 3],
            ambient_direction: [0.0; 3],
            ambient_unscaled: [0.0; 3],
            is_unlit: false,
            shade: [0.0; 3],
            shade_unscaled: [0.0; 3],
            ground: [0.0; 3],
            sun_scale: 1.0,
            specular: [0.0; 3],
            specular_direction: [0.0; 3],
            specular_power: 0.0,
            specular_independence: 0.0,
            ambient_shadow_amount: 0.0,
            distance_fog: [0.0; 3],
            fog_start: 0.0,
            fog_end: 0.0,
            fog_exponent: 1.0,
            fog_max_density: 1.0,
            camera_distance: STOCK_CAMERA_DISTANCE,
            camera_forward: [0.0, 0.0, -1.0],
            no_reflection_fog: false,
            veil_tint: [0.0; 3],
            veil_darkness: 0.0,
            bloom_scale: 0.0,
            color_lut_enabled: false,
            water_z: 0.0,
            sky_yaw_rad: 0.0,
            height_fog_color: [0.0; 3],
            height_fog_density: 0.0,
            height_fog_max_z: 0.0,
            height_fog_falloff: 0.0,
            height_fog_exclusion_inner_radius: 0.0,
            height_fog_exclusion_height_bias: 0.0,
            height_fog_scale: [0.0; 2],
            height_fog_rotation: [0.0; 2],
            height_fog_scroll0: [0.0; 2],
            height_fog_scroll1: [0.0; 2],
            height_fog_type: 0,
            cloud_scale: 0.0,
            cloud1_dir_speed: [1.0, 0.0, 0.0],
            cloud2_dir_speed: [0.0, 1.0, 0.0],
            suppress_fow_clouds: false,
        }
    }
}

pub use gemdota2_gpu_types::effects::SpriteOrientation;

/// A contiguous span of sprite particles in renderer declaration order.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteDraw {
    pub page: PageId,
    pub count: u32,
    pub blend: Blend,
    pub orientation: SpriteOrientation,
    pub uv: [f32; 4],
    pub overbright: f32,
    pub radius_scale: f32,
    pub alpha_scale: f32,
    #[cfg_attr(feature = "fixture", serde(default))]
    pub ignore_fow: bool,
    #[cfg_attr(feature = "fixture", serde(default))]
    pub look: SpriteLook,
    #[cfg_attr(feature = "fixture", serde(default))]
    pub clock: SpriteClock,
}

impl Default for SpriteDraw {
    fn default() -> Self {
        Self {
            page: PageId::new(0),
            count: 0,
            blend: Blend::Alpha,
            orientation: SpriteOrientation::Screen,
            uv: [0.0, 0.0, 1.0, 1.0],
            overbright: 1.0,
            radius_scale: 1.0,
            alpha_scale: 1.0,
            ignore_fow: false,
            look: SpriteLook::default(),
            clock: SpriteClock::default(),
        }
    }
}

impl SpriteDraw {
    /// Multiplies the colour of all it draws, from the head of a trail to its tail.
    pub fn tint(&mut self, tint: [f32; 3]) {
        let paint = |color: &mut [f32; 3]| {
            for (part, scale) in color.iter_mut().zip(tint) {
                *part *= scale;
            }
        };
        paint(&mut self.look.color_scale);
        if let SpriteShape::Trail(trail) = &mut self.look.shape {
            paint(&mut trail.tail_color);
        }
    }
}

/// The age and the last step of the system a renderer draws, in seconds. They scroll a rope's
/// texture and turn a trail's travel into a speed.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpriteClock {
    pub age: f32,
    pub step: f32,
}

/// How a renderer shapes, shades and textures its particles. The default draws a card of the
/// texel times the particle's linear colour.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteLook {
    pub shape: SpriteShape,
    /// Multiplies the particle's colour as it is authored, before `gamma_colors` applies.
    pub color_scale: [f32; 3],
    /// Extra colour, as a share of the particle's own.
    pub add_self: f32,
    /// The colour is clamped to 1 before it blends.
    pub saturate: bool,
    /// The particles' colours are authored in gamma space.
    pub gamma_colors: bool,
    /// A projected material shades it. That scales what is behind by light itself, where the card
    /// of a sprite does by the numbers of its texture.
    pub projected: bool,
    /// The light of the map falls on it as on something that faces the camera.
    pub lit: bool,
    /// Drawn over whatever is in front.
    pub ignore_depth: bool,
    /// It feeds the bloom and is not drawn itself.
    #[cfg_attr(feature = "fixture", serde(default))]
    pub bloom_only: bool,
    /// It shows what is behind it, bent the way its texture tells: how far at most, as a share of
    /// the picture's width and height.
    #[cfg_attr(feature = "fixture", serde(default))]
    pub bend: Option<f32>,
    /// How near, along the view, it is to what is behind it where nothing of it is left, and how far
    /// where all of it is.
    #[cfg_attr(feature = "fixture", serde(default))]
    pub feather: Option<[f32; 2]>,
    /// World units a card is moved toward the camera when it is depth-tested.
    pub depth_bias: f32,
    pub playback: SheetPlayback,
    /// The least radius, the radii a card starts to fade and is gone at, and the largest, as
    /// shares of the distance to the camera.
    pub size_limits: Option<[f32; 4]>,
    /// What the particles fade and shrink by as it goes out of sight.
    #[cfg_attr(feature = "fixture", serde(default))]
    pub visibility: Option<VisibilityProxy>,
    pub base: TextureMix,
    pub layer: Option<TextureLayer>,
}

impl Default for SpriteLook {
    fn default() -> Self {
        Self {
            shape: SpriteShape::Card,
            color_scale: [1.0; 3],
            add_self: 0.0,
            saturate: false,
            gamma_colors: false,
            projected: false,
            lit: false,
            ignore_depth: false,
            bloom_only: false,
            bend: None,
            feather: None,
            depth_bias: 0.0,
            playback: SheetPlayback::default(),
            size_limits: None,
            visibility: None,
            base: TextureMix::default(),
            layer: None,
        }
    }
}

/// A square facing the camera about a point of the world. The share of it in sight scales a
/// draw's particles, so a flash drawn over everything still dims when a body hides what flashes.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisibilityProxy {
    pub center: [f32; 3],
    /// Half its diagonal, and how far it stands before its point.
    pub radius: f32,
    /// How far from their first to their second value the scales are when all of it is in sight.
    pub strength: f32,
    pub alpha: [f32; 2],
    pub size: [f32; 2],
}

impl VisibilityProxy {
    /// The alpha and size scales when `share` of it is in sight.
    #[must_use]
    pub fn scales(&self, share: f32) -> [f32; 2] {
        let along = self.strength * share;
        [self.alpha, self.size].map(|[from, to]| from + (to - from) * along)
    }
}

/// What a renderer draws through its particles.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SpriteShape {
    /// A card on each particle.
    #[default]
    Card,
    /// A card laid down over all that stands below and above each particle, units aside.
    Decal(DecalShape),
    /// A card stretched back along each particle's motion.
    Trail(TrailShape),
    /// A ribbon through the particles in birth order.
    Rope(RopeShape),
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DecalShape {
    /// How far below and above its particle it reaches, in world units. None for as far as it is
    /// wide.
    pub reach: Option<[f32; 2]>,
    /// How upright the ground stands where nothing of it is left and where it is whole, by the
    /// height of a normal one long. None for one that lies on any.
    pub slope: Option<[f32; 2]>,
    /// Only what is about as opaque as the particle's second sequence number tells shows of its
    /// texture: up to the first of these off, by which the share of it that is left has gone from
    /// all to the second. None for all of the texture.
    pub rim: Option<[f32; 2]>,
    /// All shows that is more opaque than that.
    pub keeps_opaque: bool,
}

/// Trail geometry, in world units and seconds.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrailShape {
    pub least: f32,
    pub most: f32,
    pub length_scale: f32,
    /// How long a trail takes to grow to its length.
    pub fade_in: f32,
    /// The length comes from the distance moved in the last step rather than from the speed.
    pub per_step: bool,
    /// The radius is at most this times the length.
    pub radius_to_length: f32,
    /// The head moves forward by this share of the length.
    pub forward_shift: f32,
    pub head_radius: f32,
    pub tail_radius: f32,
    /// Replaces the look's colour scale at the tail.
    pub tail_color: [f32; 3],
    pub tail_alpha: f32,
}

/// Rope geometry, in world units and seconds.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RopeShape {
    /// The last particle joins the first.
    pub closed: bool,
    /// Straight pieces the curve between two particles is cut into.
    pub pieces: u8,
    /// The length one repeat of the texture covers.
    pub texture_length: f32,
    pub texture_offset: f32,
    pub texture_scroll: f32,
}

/// How a sprite sheet's frames follow a particle's age.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SheetPlayback {
    pub rate: SheetRate,
    /// Each frame fades into the next.
    pub blend_frames: bool,
}

#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SheetRate {
    /// Whole sequences a second.
    Sequences(f32),
    /// Frames a second.
    Frames(f32),
}

impl Default for SheetRate {
    fn default() -> Self {
        Self::Sequences(0.0)
    }
}

/// The last of the numbers stock gives the ways a texture's channels become a card's.
pub const LAST_TEXTURE_CHANNELS: u8 = 14;
/// The last of the numbers stock gives the ways a second texture goes over the first.
pub const LAST_LAYER_BLEND: u8 = 6;

/// How a texture gives a card its colour and alpha.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureMix {
    /// Stock's number for the channels used. 1 takes colour and alpha as they are.
    pub channels: u8,
    /// Scale about the texture's centre and offset, across then along it.
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

impl Default for TextureMix {
    fn default() -> Self {
        Self {
            channels: 1,
            scale: [1.0; 2],
            offset: [0.0; 2],
        }
    }
}

/// A second texture over the first.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureLayer {
    pub page: PageId,
    pub mix: TextureMix,
    /// Stock's number for the blend. 0 multiplies.
    pub blend: u8,
}

/// Pure CPU→GPU particle row matching `gemdota2_particles::gpu::Particle` field-for-field.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParticleRow {
    pub id: [u32; 2],
    pub parent: [u32; 2],
    pub position: [f32; 3],
    pub radius: f32,
    pub previous: [f32; 3],
    pub trail_length: f32,
    pub velocity: [f32; 3],
    pub age: f32,
    pub color: [f32; 3],
    pub alpha: f32,
    pub normal: [f32; 3],
    pub alpha2: f32,
    pub rotation: f32,
    pub roll_speed: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub sequence: u32,
    /// Of the layer's sheet, or how opaque what a decal with a rim shows of its texture is.
    pub second_sequence: f32,
    pub lifetime: f32,
}
