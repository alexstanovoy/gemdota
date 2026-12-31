//! Author order and placement-specific draw selection survive batching.
//! The active world is chosen by the mounted map, never by model filenames.
use crate::{
    AmbientProp, Error, Link, Material, NamedParticle, Result, Texture, Tier,
    aligned::{BulkSlice, bundle_wire},
    schema::Id,
    wire::wire,
};

pub const MAX_LIGHT_ZONES: usize = 16;
/// Dimension per axis of a cooked `.vcc` 3D color-correction LUT (`16x16x16`).
pub const COLOR_LUT_SIZE: u32 = 16;
/// Byte length of the cooked `16x16x16` RGBA8 3D color-correction LUT.
pub const COLOR_LUT_BYTES: usize =
    (COLOR_LUT_SIZE as usize) * (COLOR_LUT_SIZE as usize) * (COLOR_LUT_SIZE as usize) * 4;
/// Maximum raw geometry payload per cooked `WorldChunk` (16 MiB), well below
/// the 64 MiB shard and GPU chunk ceilings.
pub const MAX_WORLD_CHUNK_BYTES: usize = 16 << 20;
/// The most nodes a side of a [`HeightField`] may have.
pub const MAX_HEIGHTFIELD_SIDE: u32 = 1025;
const MAX_SIM_OFFSET: i32 = 32_767;
const INV_2_4: f64 = 0.416_666_666_666_666_7;

/// Compact 32-byte static world / prop vertex.
/// Positions are stored relative to the chunk `origin_q16` (or local model space
/// for instanced `StaticPropGroup` parts).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Zeroable, bytemuck::Pod)]
pub struct StaticVertex {
    pub position: [f32; 3],
    /// Octahedral 16-bit normal (`[-32767, 32767]`, `Snorm16x2`).
    pub normal_oct: [i16; 2],
    /// Octahedral 16-bit tangent (`Sint16x2`): `[0] = (qx << 1) | sign_bit`, `[1] = qy`.
    pub tangent_oct: [i16; 2],
    pub uv: [f32; 2],
    /// sRGB-encoded RGB + linear alpha (`Unorm8x4`).
    pub color: [u8; 4],
}
const _: () = {
    assert!(size_of::<StaticVertex>() == 32);
    assert!(std::mem::offset_of!(StaticVertex, position) == 0);
    assert!(std::mem::offset_of!(StaticVertex, normal_oct) == 12);
    assert!(std::mem::offset_of!(StaticVertex, tangent_oct) == 16);
    assert!(std::mem::offset_of!(StaticVertex, uv) == 20);
    assert!(std::mem::offset_of!(StaticVertex, color) == 28);
};
wire!(StaticVertex {
    position,
    normal_oct,
    tangent_oct,
    uv,
    color
});

/// Compact 40-byte terrain vertex (`StaticVertex` + multiblend weights & softness).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Zeroable, bytemuck::Pod)]
pub struct TerrainVertex {
    pub base: StaticVertex,
    /// Multiblend layer weights (`TEXCOORD_1`, `Unorm8x4`).
    pub blend: [u8; 4],
    /// Multiblend transition softness (`TEXCOORD_2`, `Unorm8x4`).
    pub softness: [u8; 4],
}
const _: () = {
    assert!(size_of::<TerrainVertex>() == 40);
    assert!(std::mem::offset_of!(TerrainVertex, base) == 0);
    assert!(std::mem::offset_of!(TerrainVertex, blend) == 32);
    assert!(std::mem::offset_of!(TerrainVertex, softness) == 36);
};
wire!(TerrainVertex {
    base,
    blend,
    softness
});

/// Vertex payload family carried by a cooked `WorldChunk` (zero-copy `AlignedBuf` slices).
#[derive(Clone, Debug, PartialEq)]
pub enum WorldChunkVertices {
    Static(BulkSlice<StaticVertex>),
    Terrain(BulkSlice<TerrainVertex>),
}

impl WorldChunkVertices {
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::Static(v) => v.len(),
            Self::Terrain(v) => v.len(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[must_use]
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Static(v) => v.byte_len(),
            Self::Terrain(v) => v.byte_len(),
        }
    }

    pub fn clear(&mut self) -> usize {
        match self {
            Self::Static(v) => v.clear(),
            Self::Terrain(v) => v.clear(),
        }
    }
}

crate::aligned::bundle_wire_enum!(WorldChunkVertices {
    0 => Static(v),
    1 => Terrain(v),
});

/// First-class cooked world geometry chunk (compact 32 B static or 40 B terrain vertices)
/// sized strictly below `MAX_WORLD_CHUNK_BYTES` (16 MiB).
#[derive(Clone, Debug, PartialEq)]
pub struct WorldChunk {
    /// Draw priority (`0` = terrain, `1` = water, `2` = static prop/overlay).
    pub priority: u8,
    /// Which of the pieces of the world that are seen through it is drawn after: those of all
    /// lower layers.
    pub layer: u16,
    pub material: Link<Material>,
    /// Linear primitive tint multiplier (`[1.0; 4]` for world-baked chunks).
    pub tint: [f32; 4],
    /// Source-space Q16.16 chunk origin (`[0, 0, 0]` for instanced local-space prop chunks).
    pub origin_q16: [i32; 3],
    /// Tight bounding sphere radius in world units (`1..=32767`).
    pub radius: u16,
    pub vertices: WorldChunkVertices,
    pub indices: BulkSlice<u32>,
}
bundle_wire!(WorldChunk {
    priority,
    layer,
    material,
    tint,
    origin_q16,
    radius,
    @bulk vertices,
    @bulk indices
});

impl WorldChunk {
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.vertices
            .byte_len()
            .saturating_add(self.indices.byte_len())
    }

    pub(crate) fn has_unreleased_blob(&self) -> bool {
        !self.vertices.is_empty() || !self.indices.is_empty()
    }

    pub(crate) fn collect_bulk<'a>(&'a mut self, out: &mut Vec<&'a mut crate::aligned::BulkBytes>) {
        match &mut self.vertices {
            WorldChunkVertices::Static(v) => {
                if !v.is_empty() {
                    out.push(v.bulk_mut());
                }
            }
            WorldChunkVertices::Terrain(v) => {
                if !v.is_empty() {
                    out.push(v.bulk_mut());
                }
            }
        }
        if !self.indices.is_empty() {
            out.push(self.indices.bulk_mut());
        }
    }

    /// Release CPU vertex and index bulk spans after GPU upload.
    pub fn release_blobs(&mut self) -> usize {
        self.vertices.clear().saturating_add(self.indices.clear())
    }

    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        if self.radius == 0
            || self.radius > 32767
            || !finite(&self.tint)
            || self.vertices.is_empty()
            || self.indices.is_empty()
            || !self.indices.len().is_multiple_of(3)
        {
            return Err(Error::Invalid("world chunk header or indices"));
        }
        if self.byte_len() > MAX_WORLD_CHUNK_BYTES {
            return Err(Error::Limit("world chunk bytes"));
        }
        let n = self.vertices.len();
        if self.indices.iter().any(|&i| i as usize >= n) {
            return Err(Error::Invalid("world chunk index out of range"));
        }
        match &self.vertices {
            WorldChunkVertices::Static(verts) => {
                if verts.iter().any(|v| !finite(&v.position) || !finite(&v.uv)) {
                    return Err(Error::Invalid("world chunk static vertex"));
                }
            }
            WorldChunkVertices::Terrain(verts) => {
                if verts
                    .iter()
                    .any(|v| !finite(&v.base.position) || !finite(&v.base.uv))
                {
                    return Err(Error::Invalid("world chunk terrain vertex"));
                }
            }
        }
        Ok(vec![self.material.id()])
    }
}

/// One rigid hardware-instanced static prop placement in Source space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StaticPropInstance {
    pub origin_q16: [i32; 3],
    pub rotation: [f32; 4],
    pub scale: f32,
    pub radius: u16,
    pub tint: [f32; 4],
}
wire!(StaticPropInstance {
    origin_q16,
    rotation,
    scale,
    radius,
    tint
});

impl StaticPropInstance {
    pub(crate) fn validate(&self) -> Result<()> {
        let turns = self.rotation.iter().any(|part| part.is_normal());
        if !turns
            || !finite(&self.rotation)
            || !finite(&self.tint)
            || !self.scale.is_finite()
            || self.scale <= 0.0
            || self.radius == 0
            || self.radius > 32767
        {
            return Err(Error::Invalid("world prop instance"));
        }
        Ok(())
    }
}

/// Repeated rigid static prop cooked into compact 32 B local-space `WorldChunk` parts
/// plus hardware-instanced transforms.
#[derive(Clone, Debug, PartialEq)]
pub struct StaticPropGroup {
    pub parts: Vec<Link<WorldChunk>>,
    pub instances: Vec<StaticPropInstance>,
}
wire!(StaticPropGroup { parts, instances });

impl StaticPropGroup {
    fn validate(&self) -> Result<()> {
        if self.parts.is_empty()
            || self.parts.len() > 256
            || self.instances.is_empty()
            || self.instances.len() > 1 << 18
        {
            return Err(Error::Invalid("world prop group"));
        }
        self.instances
            .iter()
            .try_for_each(StaticPropInstance::validate)
    }
}

/// How the trees of a species break up.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeFall {
    pub effect: NamedParticle,
    /// The skin of the pieces, which is that of the tree.
    pub skin: u32,
}
wire!(TreeFall { effect, skin });

/// The trees of a map that look alike but for where they stand. A match fells them and has them
/// grow back, so they are not among its [`StaticPropGroup`]s.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeGroup {
    pub standing: StaticPropGroup,
    /// What a felled one leaves in its place, if anything.
    pub stump: Vec<Link<WorldChunk>>,
    /// None for one that falls by [`World::tree_fall`].
    pub fall: Option<TreeFall>,
}
wire!(TreeGroup {
    standing,
    stump,
    fall
});

/// One tree of [`World::trees`]: its group, and its place among the instances of that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TreeSpot {
    pub group: u32,
    pub tree: u32,
}

/// Where the neutral units of a camp do not appear while somebody is about: a box along the axes,
/// in whole simulation units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CampBox {
    pub min: [i32; 2],
    pub max: [i32; 2],
}
wire!(CampBox { min, max });

/// Cook-time accounting for static world chunking, instancing, and skipped/truncated records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldCookStats {
    pub total_placements: u32,
    pub resolved_placements: u32,
    pub body_selected_placements: u32,
    pub overlay_placements: u32,
    pub instanced_groups: u32,
    pub instanced_placements: u32,
    pub terrain_chunks: u32,
    pub water_chunks: u32,
    pub prop_chunks: u32,
    pub dropped_unsupported_shader: u32,
    pub dropped_missing_model: u32,
    pub dropped_missing_material: u32,
    pub dropped_invalid_geometry: u32,
    pub dropped_unknown_lut_ops: u32,
    pub truncated_entities: u32,
}
wire!(WorldCookStats {
    total_placements,
    resolved_placements,
    body_selected_placements,
    overlay_placements,
    instanced_groups,
    instanced_placements,
    terrain_chunks,
    water_chunks,
    prop_chunks,
    dropped_unsupported_shader,
    dropped_missing_model,
    dropped_missing_material,
    dropped_invalid_geometry,
    dropped_unknown_lut_ops,
    truncated_entities
});

fn encode_oct_unit(n: [f32; 3], fallback: [f64; 3]) -> [f64; 2] {
    let x = f64::from(n[0]);
    let y = f64::from(n[1]);
    let z = f64::from(n[2]);
    let l1 = libm::fma(
        1.0,
        libm::fma(1.0, libm::fabs(x), libm::fabs(y)),
        libm::fabs(z),
    );
    let (ux, uy, uz) = if l1.is_finite() && l1 > 1e-12 {
        let inv = libm::pow(l1, -1.0);
        (libm::fma(x, inv, 0.0), libm::fma(y, inv, 0.0), z)
    } else {
        (fallback[0], fallback[1], fallback[2])
    };
    if uz < 0.0 {
        let sx = if ux >= 0.0 { 1.0 } else { -1.0 };
        let sy = if uy >= 0.0 { 1.0 } else { -1.0 };
        [
            libm::fma(libm::fma(-1.0, libm::fabs(uy), 1.0), sx, 0.0),
            libm::fma(libm::fma(-1.0, libm::fabs(ux), 1.0), sy, 0.0),
        ]
    } else {
        [ux, uy]
    }
}

/// Deterministic octahedral 16-bit normal encoder (`Snorm16x2` range `[-32767, 32767]`).
#[must_use]
pub fn encode_oct16(normal: [f32; 3]) -> [i16; 2] {
    let [ox, oy] = encode_oct_unit(normal, [0.0, 0.0, 1.0]);
    [
        libm::round(libm::fma(ox.clamp(-1.0, 1.0), 32767.0, 0.0)) as i16,
        libm::round(libm::fma(oy.clamp(-1.0, 1.0), 32767.0, 0.0)) as i16,
    ]
}

/// Deterministic octahedral 16-bit tangent encoder with handedness bit in LSB of `[0]`.
#[must_use]
pub fn encode_tangent_oct16(tangent: [f32; 4]) -> [i16; 2] {
    let [ox, oy] = encode_oct_unit([tangent[0], tangent[1], tangent[2]], [1.0, 0.0, 0.0]);
    let qx = libm::round(libm::fma(ox.clamp(-1.0, 1.0), 16383.0, 0.0)) as i16;
    let qy = libm::round(libm::fma(oy.clamp(-1.0, 1.0), 32767.0, 0.0)) as i16;
    let sign_bit = i16::from(tangent[3] < 0.0);
    [(qx << 1) | sign_bit, qy]
}

/// Encode a linear `[0, 1]` channel to sRGB `u8` (`Unorm8x4`) using `libm` only.
#[must_use]
pub fn linear_to_srgb_u8(linear: f64) -> u8 {
    let c = if linear.is_finite() {
        linear.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let srgb = if c <= 0.003_130_8 {
        libm::fma(c, 12.92, 0.0)
    } else {
        libm::fma(1.055, libm::pow(c, INV_2_4), -0.055)
    };
    libm::round(libm::fma(srgb.clamp(0.0, 1.0), 255.0, 0.0)) as u8
}

/// Encode a linear `[0, 1]` scalar to `u8` (`Unorm8`) using `libm` only.
#[must_use]
pub fn unorm_u8(value: f64) -> u8 {
    let c = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    libm::round(libm::fma(c, 255.0, 0.0)) as u8
}

/// Pre-cooked fixed-point terrain elevation grid in simulation coordinates (`dotaoss` frame).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeightField {
    /// Lower-left corner `[min_x, min_y]` in whole world units (simulation frame).
    pub min_xy: [i32; 2],
    /// Grid cell spacing in Q16.16 fixed-point world units (`> 0`).
    pub cell_q16: i32,
    /// Grid sample dimensions `[width, height]`.
    pub size: [u32; 2],
    /// Row-major Q16.16 Z heights (`size[0] * size[1]`), `i32::MIN` where the map has no ground.
    pub heights: Vec<i32>,
    /// How high the water lies over the square that starts at each sample, `i32::MIN` where there
    /// is none. Dry where empty.
    pub water: Vec<i32>,
}
wire!(HeightField {
    min_xy,
    cell_q16,
    size,
    heights,
    water
});

impl HeightField {
    pub fn validate(&self) -> Result<()> {
        let [w, h] = self.size;
        if w < 2
            || h < 2
            || w > MAX_HEIGHTFIELD_SIDE
            || h > MAX_HEIGHTFIELD_SIDE
            || self.cell_q16 <= 0
        {
            return Err(Error::Invalid("world heightfield header"));
        }
        let expected = usize::try_from(u64::from(w).saturating_mul(u64::from(h)))
            .map_err(|_| Error::Limit("world heightfield"))?;
        if self.heights.len() != expected {
            return Err(Error::Invalid("world heightfield samples"));
        }
        if !self.water.is_empty() && self.water.len() != expected {
            return Err(Error::Invalid("water of the world heightfield"));
        }
        Ok(())
    }
}

/// Cooked map spatial frame: simulation-space world, fog-of-war, and minimap bounds
/// plus the exact Source 2 -> `dotaoss` simulation coordinate translation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapFrame {
    /// Exact translation `[dx, dy]` in whole world units mapping Source 2 centered
    /// coordinates into `dotaoss` simulation coordinates (`sim = source + sim_offset`).
    pub sim_offset: [i32; 2],
    /// Where the eye of the camera may be, `[min_x, min_y, width, height]` in simulation units.
    pub world_bounds: [i32; 4],
    /// Fog-of-war grid bounds `[min_x, min_y, width, height]` in simulation units.
    pub fog_bounds: [i32; 4],
    /// Minimap overview texture bounds `[min_x, min_y, width, height]` in simulation units.
    pub minimap_bounds: [i32; 4],
}
wire!(MapFrame {
    sim_offset,
    world_bounds,
    fog_bounds,
    minimap_bounds
});

impl MapFrame {
    #[must_use]
    pub const fn sim_offset_q16(self) -> [i32; 2] {
        [self.sim_offset[0] << 16, self.sim_offset[1] << 16]
    }

    #[must_use]
    pub fn sim_offset_f32(self) -> [f32; 2] {
        self.sim_offset.map(|v| v as f32)
    }

    #[must_use]
    pub fn fog_bounds_f32(self) -> [f32; 4] {
        self.fog_bounds.map(|v| v as f32)
    }

    pub fn validate(&self) -> Result<()> {
        if self
            .sim_offset
            .iter()
            .any(|&v| v.unsigned_abs() > MAX_SIM_OFFSET as u32)
        {
            return Err(Error::Invalid("map frame sim_offset"));
        }
        for rect in [self.world_bounds, self.fog_bounds, self.minimap_bounds] {
            if rect[2] <= 0 || rect[3] <= 0 {
                return Err(Error::Invalid("map frame bounds"));
            }
        }
        Ok(())
    }
}

/// Cooked local deferred point light (`env_deferred_light_client_only` / `env_deferred_light`)
/// in Source 2 centered world coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    /// Deterministic canonical light identifier assigned at cook time.
    pub id: u32,
    /// Source-space 3D position.
    pub origin: [f32; 3],
    /// Pre-linearized RGB multiplied by authored `intensity`.
    pub color: [f32; 3],
    /// Falloff radius in world units (`> 0`).
    pub radius: f32,
    /// Normalized inner falloff start `[0, 1]` (`start_falloff`, Dota 7.42a default `0.5`).
    pub start_falloff: f32,
}
wire!(PointLight {
    id,
    origin,
    color,
    radius,
    start_falloff
});

/// Cooked fog-of-war occlusion node (`ent_fow_blocker_node`) in Source 2
/// centered world coordinates. When `next` is `Some(i)`, the segment from
/// `self.origin` to `fow_blockers[i].origin` blocks sight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FowBlocker {
    pub origin: [f32; 2],
    pub next: Option<u32>,
}
wire!(FowBlocker { origin, next });

#[derive(Clone, Debug)]
pub struct World {
    pub chunks: Vec<Link<WorldChunk>>,
    pub prop_groups: Vec<StaticPropGroup>,
    pub cook_stats: WorldCookStats,
    pub water_z: Option<f32>,
    pub particles: Vec<Emitter>,
    /// Cooked 6-face sRGB cubemap texture for planar water reflections
    /// (`dota_reflection_skybox` when authored, else map/zone sky cubemap).
    pub sky: Option<Link<Texture>>,
    /// Authored Z-axis yaw in degrees from `dota_reflection_skybox` (`angles[1]`).
    pub sky_yaw_deg: f32,
    pub lighting: Option<WorldLighting>,
    pub point_lights: Vec<PointLight>,
    pub fow_blockers: Vec<FowBlocker>,
    pub trees: Vec<TreeGroup>,
    /// What a tree put up during a match is drawn with. Empty if the game has no such model.
    pub planted_tree: Vec<Link<WorldChunk>>,
    /// The effect that trees without one of their own, such as those put up, fall apart with.
    pub tree_fall: Option<NamedParticle>,
    pub ambient: Vec<AmbientProp>,
    pub camps: Vec<CampBox>,
    pub map_frame: Option<MapFrame>,
    pub heightfield: Option<HeightField>,
}
wire!(World {
    chunks,
    prop_groups,
    cook_stats,
    water_z,
    particles,
    sky,
    sky_yaw_deg,
    lighting,
    point_lights,
    fow_blockers,
    trees,
    planted_tree,
    tree_fall,
    ambient,
    camps,
    map_frame,
    heightfield
});

/// Map-authored regional day/night pre-linearized lighting zones, distance fog curve,
/// height fog textures, FoW cloud mask, cloud shadows, bloom scale, 3D color-correction LUT,
/// and fixed tonemap exposure.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldLighting {
    pub zones: Vec<LightZone>,
    /// Distance fog curve exponent from `env_fog_controller`.
    pub fog_exponent: f32,
    /// Maximum distance fog opacity from `env_fog_controller` (`fogmaxdensity`).
    pub fog_max_density: f32,
    /// Suppress distance fog in planar reflection renders (`no_reflection_fog`).
    pub no_reflection_fog: bool,
    /// Seconds taken to transition between day and night (`foglerptime`).
    pub turn_secs: f32,
    /// Authored tonemap exposure from `env_tonemap_controller` (`MinExposure`).
    pub exposure: f32,
    /// Map global specular exponent from `env_global_light` (`specularpower`, `0` when absent).
    pub specular_power: f32,
    /// Quarter-resolution HDR bloom scale from `materials/dev/bloom.vmat_c` (`g_flBloomScale`).
    pub bloom_scale: f32,
    /// Baked `16x16x16` RGBA8 3D color-correction LUT from an enabled map `color_correction` entity, if present.
    pub color_lut: Option<Vec<u8>>,
    /// Scrolling cloud-shadow mask texture (`env_global_light.texturename`).
    pub cloud_texture: Option<Link<Texture>>,
    pub cloud_scale: f32,
    pub cloud1_dir: [f32; 2],
    pub cloud1_speed: f32,
    pub cloud2_dir: [f32; 2],
    pub cloud2_speed: f32,
    /// Dedicated fog-of-war cloud texture (`materials/dev/fow_clouds_01.vtex`).
    pub fow_clouds_texture: Option<Link<Texture>>,
    /// Height-fog scrolling layer textures, flow advection map, and world opacity map.
    pub height_fog_texture0: Option<Link<Texture>>,
    pub height_fog_texture1: Option<Link<Texture>>,
    pub height_fog_opacity_map: Option<Link<Texture>>,
    pub height_fog_flow_map: Option<Link<Texture>>,
}
wire!(WorldLighting {
    zones,
    fog_exponent,
    fog_max_density,
    no_reflection_fog,
    turn_secs,
    exposure,
    specular_power,
    bloom_scale,
    color_lut,
    cloud_texture,
    cloud_scale,
    cloud1_dir,
    cloud1_speed,
    cloud2_dir,
    cloud2_speed,
    fow_clouds_texture,
    height_fog_texture0,
    height_fog_texture1,
    height_fog_opacity_map,
    height_fog_flow_map
});

/// One regional `ent_dota_lightinfo` volume with pre-linearized day/night shading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightZone {
    pub center: [f32; 2],
    pub inner: f32,
    pub outer: f32,
    pub day: ZoneShade,
    pub night: ZoneShade,
}
wire!(LightZone {
    center,
    inner,
    outer,
    day,
    night
});

/// Pre-linearized shading, unit light directions, distance fog, height fog, and FoW veil parameters
/// for day or night in one regional zone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneShade {
    /// Unit vector pointing toward the sun (`+Z` upward for downward rays).
    pub sun_direction: [f32; 3],
    /// Unit vector pointing toward the sky hemisphere ambient lobe.
    pub ambient_direction: [f32; 3],
    /// Unit vector pointing toward the specular light source.
    pub specular_direction: [f32; 3],
    /// Direct sun linear RGB (pre-multiplied by `sun_scale`).
    pub sun: [f32; 3],
    /// Authored direct sun intensity multiplier (`light_scale_day/night`).
    pub sun_scale: f32,
    /// Hemisphere sky ambient linear RGB (`ambient_color * ambient_scale * r_dota_shadow_ambient_light`).
    pub ambient: [f32; 3],
    /// Unscaled linear `ambient_color_day/night` (`g_vGlobalLightAmbientColor1` for hero rim tint).
    pub ambient_unscaled: [f32; 3],
    /// Hemisphere upper-shadow linear RGB (`shadow_color * shadow_ground_scale * r_dota_shadow_ambient_light`).
    pub shade: [f32; 3],
    /// Unscaled linear `shadow_color_day/night` (`g_vGlobalLightAmbientColor2` for water fog lighting).
    pub shade_unscaled: [f32; 3],
    /// Hemisphere lower-shadow linear RGB (`shadow_secondary_color * shadow_ground_scale * r_dota_shadow_ambient_light`).
    pub ground: [f32; 3],
    /// Specular highlight linear RGB.
    pub specular: [f32; 3],
    /// Per-zone specular exponent (`specular_power_day/night`, falling back to `env_global_light.specularpower`).
    pub specular_power: f32,
    /// Specular independence blend `[0, 1]` (`0` = added to albedo before lighting, `1` = independent).
    pub specular_independence: f32,
    /// Shadow modulation weight applied to primary sky ambient (`ambient_shadow_amount`).
    pub ambient_shadow_amount: f32,
    /// Distance fog linear RGB.
    pub fog: [f32; 3],
    pub fog_start: f32,
    pub fog_end: f32,
    /// Height fog linear RGB (`height_fog_color_day/night`).
    pub height_fog_color: [f32; 3],
    /// Height fog density (`height_fog_density_day/night`).
    pub height_fog_density: f32,
    /// Per-zone height-fog envelope & UV transform parameters from `ent_dota_lightinfo`.
    pub height_fog_max_z: f32,
    pub height_fog_falloff: f32,
    pub height_fog_exclusion_inner_radius: f32,
    pub height_fog_exclusion_height_bias: f32,
    pub height_fog_scale: [f32; 2],
    pub height_fog_rotation: [f32; 2],
    /// Height fog shader variant (`0` = volumetric exponential fog, `1` = additive caustic fog).
    pub height_fog_type: u8,
    /// Layer-0 height-fog UV scroll velocity `[u, v]`.
    pub height_fog_scroll0: [f32; 2],
    /// Layer-1 height-fog UV scroll velocity `[u, v]`.
    pub height_fog_scroll1: [f32; 2],
    /// Fog-of-war darkness scalar (`fow_darkess_*` / `fow_darkness_*`).
    pub veil_darkness: f32,
    /// Normalized fog-of-war veil RGB cast weights (`veil_cast / 255`).
    pub veil_tint: [f32; 3],
    /// Skybox tint linear RGB.
    pub sky_tint: [f32; 3],
}
wire!(ZoneShade {
    sun_direction,
    ambient_direction,
    specular_direction,
    sun,
    sun_scale,
    ambient,
    ambient_unscaled,
    shade,
    shade_unscaled,
    ground,
    specular,
    specular_power,
    specular_independence,
    ambient_shadow_amount,
    fog,
    fog_start,
    fog_end,
    height_fog_color,
    height_fog_density,
    height_fog_max_z,
    height_fog_falloff,
    height_fog_exclusion_inner_radius,
    height_fog_exclusion_height_bias,
    height_fog_scale,
    height_fog_rotation,
    height_fog_type,
    height_fog_scroll0,
    height_fog_scroll1,
    veil_darkness,
    veil_tint,
    sky_tint
});

/// An effect the map itself sets going, such as the foam along its river.
#[derive(Clone, Debug)]
pub struct Emitter {
    pub effect: NamedParticle,
    pub start_active: bool,
    pub origin: [i64; 3],
    pub angles: [u16; 3],
    pub control: Option<Point>,
    pub by_day: bool,
    pub by_night: bool,
    /// Whether it shows where its viewer sees nobody.
    pub in_fog: bool,
}
wire!(Emitter {
    effect,
    start_active,
    origin,
    angles,
    control,
    by_day,
    by_night,
    in_fog
});
#[derive(Clone, Debug)]
pub struct Point {
    pub index: u32,
    pub value: [i64; 3],
}
wire!(Point { index, value });

impl World {
    /// Every part of its props and trees.
    pub fn instanced_parts(&self) -> impl Iterator<Item = Link<WorldChunk>> + '_ {
        let props = self.prop_groups.iter().flat_map(|group| &group.parts);
        let trees = self.trees.iter();
        let trees = trees.flat_map(|tree| tree.standing.parts.iter().chain(&tree.stump));
        props.chain(trees).chain(&self.planted_tree).copied()
    }

    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        if self.chunks.len() > 65536
            || self.prop_groups.len() > 16384
            || self.particles.len() > 1 << 16
            || self.point_lights.len() > 4096
            || self.fow_blockers.len() > 4096
            || self.trees.len() > 1024
            || self.planted_tree.len() > 256
            || self.camps.len() > 256
        {
            return Err(Error::Limit("world records"));
        }
        if self.water_z.is_some_and(|z| !z.is_finite()) || !self.sky_yaw_deg.is_finite() {
            return Err(Error::Invalid("world water_z or sky_yaw_deg"));
        }
        for light in &self.point_lights {
            if !finite(&light.origin)
                || !light.color.iter().all(|&v| v.is_finite() && v >= 0.0)
                || !light.radius.is_finite()
                || light.radius <= 0.0
                || !light.start_falloff.is_finite()
                || !(0.0..=1.0).contains(&light.start_falloff)
            {
                return Err(Error::Invalid("world point light"));
            }
        }
        for blocker in &self.fow_blockers {
            if !finite(&blocker.origin)
                || blocker
                    .next
                    .is_some_and(|i| i as usize >= self.fow_blockers.len())
            {
                return Err(Error::Invalid("world fow blocker"));
            }
        }
        for camp in &self.camps {
            if camp.min[0] >= camp.max[0] || camp.min[1] >= camp.max[1] {
                return Err(Error::Invalid("world camp box"));
            }
        }
        if let Some(lighting) = &self.lighting {
            lighting.validate()?;
        }
        if let Some(map_frame) = &self.map_frame {
            map_frame.validate()?;
        }
        if let Some(heightfield) = &self.heightfield {
            heightfield.validate()?;
        }
        let mut refs = Vec::new();
        refs.extend(self.sky.map(Link::id));
        if let Some(lighting) = &self.lighting {
            refs.extend(lighting.cloud_texture.map(Link::id));
            refs.extend(lighting.fow_clouds_texture.map(Link::id));
            refs.extend(lighting.height_fog_texture0.map(Link::id));
            refs.extend(lighting.height_fog_texture1.map(Link::id));
            refs.extend(lighting.height_fog_opacity_map.map(Link::id));
            refs.extend(lighting.height_fog_flow_map.map(Link::id));
        }
        refs.extend(self.chunks.iter().map(|c| c.id()));
        let trees = self.trees.iter().map(|tree| &tree.standing);
        for group in self.prop_groups.iter().chain(trees) {
            group.validate()?;
            refs.extend(group.parts.iter().map(|p| p.id()));
        }
        for tree in &self.trees {
            let fall = tree.fall.as_ref();
            if tree.stump.len() > 256 || fall.is_some_and(|fall| fall.effect.path.len() > 512) {
                return Err(Error::Limit("world tree group"));
            }
            refs.extend(tree.stump.iter().map(|part| part.id()));
            refs.extend(fall.map(|fall| fall.effect.set.id()));
        }
        refs.extend(self.planted_tree.iter().map(|part| part.id()));
        refs.extend(self.tree_fall.as_ref().map(|fall| fall.set.id()));
        refs.extend(AmbientProp::validate_all(&self.ambient)?);
        refs.extend(self.particles.iter().map(|v| v.effect.set.id()));
        Ok(refs)
    }
}

impl WorldLighting {
    fn validate(&self) -> Result<()> {
        if self.zones.is_empty() || self.zones.len() > MAX_LIGHT_ZONES {
            return Err(Error::Invalid("world light zones"));
        }
        if !self.fog_exponent.is_finite()
            || self.fog_exponent <= 0.0
            || !self.fog_max_density.is_finite()
            || !(0.0..=1.0).contains(&self.fog_max_density)
            || !self.turn_secs.is_finite()
            || self.turn_secs < 0.0
            || !self.exposure.is_finite()
            || self.exposure <= 0.0
            || !self.specular_power.is_finite()
            || self.specular_power < 0.0
            || !self.bloom_scale.is_finite()
            || self.bloom_scale < 0.0
            || self
                .color_lut
                .as_ref()
                .is_some_and(|lut| lut.len() != COLOR_LUT_BYTES)
            || !self.cloud_scale.is_finite()
            || self.cloud_scale < 0.0
            || !finite(&self.cloud1_dir)
            || !self.cloud1_speed.is_finite()
            || !finite(&self.cloud2_dir)
            || !self.cloud2_speed.is_finite()
        {
            return Err(Error::Invalid("world lighting header"));
        }
        for zone in &self.zones {
            zone.validate()?;
        }
        Ok(())
    }
}

impl LightZone {
    fn validate(&self) -> Result<()> {
        if !finite(&self.center)
            || !self.inner.is_finite()
            || !self.outer.is_finite()
            || self.inner < 0.0
            || self.outer <= self.inner
        {
            return Err(Error::Invalid("world light zone bounds"));
        }
        self.day.validate()?;
        self.night.validate()
    }
}

impl ZoneShade {
    fn validate(&self) -> Result<()> {
        let valid_dir = |d: &[f32; 3]| finite(d) && d.iter().any(|&v| v != 0.0);
        let non_neg = |c: &[f32; 3]| c.iter().all(|&v| v.is_finite() && v >= 0.0);
        if !valid_dir(&self.sun_direction)
            || !valid_dir(&self.ambient_direction)
            || !valid_dir(&self.specular_direction)
            || !non_neg(&self.sun)
            || !self.sun_scale.is_finite()
            || self.sun_scale < 0.0
            || !non_neg(&self.ambient)
            || !non_neg(&self.ambient_unscaled)
            || !non_neg(&self.shade)
            || !non_neg(&self.shade_unscaled)
            || !non_neg(&self.ground)
            || !non_neg(&self.specular)
            || !self.specular_power.is_finite()
            || self.specular_power < 0.0
            || !self.specular_independence.is_finite()
            || !(0.0..=1.0).contains(&self.specular_independence)
            || !self.ambient_shadow_amount.is_finite()
            || !(0.0..=1.0).contains(&self.ambient_shadow_amount)
            || !non_neg(&self.fog)
            || !non_neg(&self.height_fog_color)
            || !non_neg(&self.veil_tint)
            || !non_neg(&self.sky_tint)
            || !self.fog_start.is_finite()
            || !self.fog_end.is_finite()
            || self.fog_end <= self.fog_start
            || !self.height_fog_density.is_finite()
            || self.height_fog_density < 0.0
            || !self.height_fog_max_z.is_finite()
            || !self.height_fog_falloff.is_finite()
            || self.height_fog_falloff < 0.0
            || !self.height_fog_exclusion_inner_radius.is_finite()
            || self.height_fog_exclusion_inner_radius < 0.0
            || !self.height_fog_exclusion_height_bias.is_finite()
            || !finite(&self.height_fog_scale)
            || self.height_fog_scale.iter().any(|&v| v < 0.0)
            || !finite(&self.height_fog_rotation)
            || self.height_fog_type > 1
            || !finite(&self.height_fog_scroll0)
            || !finite(&self.height_fog_scroll1)
            || !self.veil_darkness.is_finite()
            || self.veil_darkness <= 0.0
        {
            return Err(Error::Invalid("world zone shade"));
        }
        Ok(())
    }
}

fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}
