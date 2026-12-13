//! Author order and placement-specific draw selection survive batching.
//! The active world is chosen by the mounted map, never by model filenames.
use crate::{
    Error, Link, Material, Model, ParticleSet, Result, SourceMap, Tier, schema::Id, wire::wire,
};

pub const MAX_LIGHT_ZONES: usize = 16;
const MAX_HEIGHTFIELD_SIDE: u32 = 1025;
const MAX_SIM_OFFSET: i32 = 32_767;

/// Pre-cooked fixed-point terrain elevation grid in simulation coordinates (`dotaoss` frame).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeightField {
    /// Lower-left corner `[min_x, min_y]` in whole world units (simulation frame).
    pub min_xy: [i32; 2],
    /// Grid cell spacing in Q16.16 fixed-point world units (`> 0`).
    pub cell_q16: i32,
    /// Grid sample dimensions `[width, height]`.
    pub size: [u32; 2],
    /// Row-major Q16.16 Z heights (`size[0] * size[1]`).
    pub heights: Vec<i32>,
}
wire!(HeightField {
    min_xy,
    cell_q16,
    size,
    heights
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
    /// Playable world / camera bounds `[min_x, min_y, width, height]` in simulation units.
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

#[derive(Debug)]
pub struct World {
    pub placements: Vec<Placement>,
    pub grass: Vec<Grass>,
    pub particles: Vec<Emitter>,
    pub sky: Option<Link<Material>>,
    pub lighting: Option<WorldLighting>,
    pub map_frame: Option<MapFrame>,
    pub heightfield: Option<HeightField>,
}
wire!(World {
    placements,
    grass,
    particles,
    sky,
    lighting,
    map_frame,
    heightfield
});

/// Map-authored regional day/night pre-linearized lighting zones, distance fog curve,
/// day/night transition duration, and fixed tonemap exposure.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldLighting {
    pub zones: Vec<LightZone>,
    /// Distance fog curve exponent from `env_fog_controller`.
    pub fog_exponent: f32,
    /// Seconds taken to transition between day and night (`foglerptime`).
    pub turn_secs: f32,
    /// Authored tonemap exposure from `env_tonemap_controller` (`MinExposure`).
    pub exposure: f32,
}
wire!(WorldLighting {
    zones,
    fog_exponent,
    turn_secs,
    exposure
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

/// Pre-linearized shading, unit light directions, distance fog, and FoW veil parameters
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
    /// Hemisphere sky ambient linear RGB (pre-multiplied by `sky_scale`).
    pub ambient: [f32; 3],
    /// Hemisphere shade linear RGB (pre-multiplied by `shade_scale`).
    pub shade: [f32; 3],
    /// Hemisphere ground linear RGB (pre-multiplied by `ground_scale`).
    pub ground: [f32; 3],
    /// Specular highlight linear RGB.
    pub specular: [f32; 3],
    /// Distance fog linear RGB.
    pub fog: [f32; 3],
    pub fog_start: f32,
    pub fog_end: f32,
    /// Fog-of-war darkness divisor (`fog_light = 1 / veil_darkness`).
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
    ambient,
    shade,
    ground,
    specular,
    fog,
    fog_start,
    fog_end,
    veil_darkness,
    veil_tint,
    sky_tint
});

#[derive(Debug)]
pub struct Placement {
    pub model: Link<Model>,
    /// Three rows of a Source-space affine transform.
    pub transform: [[f32; 4]; 3],
    pub tint: [f32; 4],
    pub layer: Option<String>,
    pub skin: Option<String>,
    pub class: Option<String>,
    pub overlay: bool,
    /// Aggregate fragment, restricted to this draw in mesh zero.
    pub draw: Option<u32>,
    /// Entity `body` selector index for models with multiple mesh groups.
    pub body: Option<u64>,
    pub overrides: Vec<Override>,
}
wire!(Placement {
    model,
    transform,
    tint,
    layer,
    skin,
    class,
    overlay,
    draw,
    body,
    overrides
});

#[derive(Debug)]
pub struct Override {
    pub mesh: u32,
    pub draw: Option<u32>,
    pub material: Link<Material>,
    pub tint: Option<[f32; 3]>,
}
wire!(Override {
    mesh,
    draw,
    material,
    tint
});

#[derive(Debug)]
pub struct Grass {
    pub tiles: Link<SourceMap>,
    pub materials: Vec<Option<Link<Material>>>,
}
wire!(Grass { tiles, materials });

#[derive(Debug)]
pub struct Emitter {
    pub effect: Link<ParticleSet>,
    pub start_active: bool,
    pub origin: [i64; 3],
    pub angles: [u16; 3],
    pub control: Option<Point>,
}
wire!(Emitter {
    effect,
    start_active,
    origin,
    angles,
    control
});
#[derive(Debug)]
pub struct Point {
    pub index: u32,
    pub value: [i64; 3],
}
wire!(Point { index, value });

impl World {
    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        if self.placements.len() > 1 << 20
            || self.particles.len() > 1 << 16
            || self.grass.len() > 4096
        {
            return Err(Error::Limit("world records"));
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
        for p in &self.placements {
            if p.transform
                .iter()
                .flatten()
                .chain(&p.tint)
                .any(|v| !v.is_finite())
                || p.overrides.len() > 8192
            {
                return Err(Error::Invalid("world transform, tint or overrides"));
            }
            refs.push(p.model.id());
            for value in &p.overrides {
                if value.tint.is_some_and(|v| v.iter().any(|x| !x.is_finite())) {
                    return Err(Error::Invalid("world material tint"));
                }
                refs.push(value.material.id());
            }
        }
        for layer in &self.grass {
            if layer.materials.len() > 64 {
                return Err(Error::Limit("grass channels"));
            }
            refs.push(layer.tiles.id());
            refs.extend(layer.materials.iter().flatten().map(|v| v.id()));
        }
        refs.extend(self.particles.iter().map(|v| v.effect.id()));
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
            || !self.turn_secs.is_finite()
            || self.turn_secs < 0.0
            || !self.exposure.is_finite()
            || self.exposure <= 0.0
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
            || !non_neg(&self.ambient)
            || !non_neg(&self.shade)
            || !non_neg(&self.ground)
            || !non_neg(&self.specular)
            || !non_neg(&self.fog)
            || !non_neg(&self.veil_tint)
            || !non_neg(&self.sky_tint)
            || !self.fog_start.is_finite()
            || !self.fog_end.is_finite()
            || self.fog_end <= self.fog_start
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
