//! Author order and placement-specific draw selection survive batching.
//! The active world is chosen by the mounted map, never by model filenames.
use crate::{
    Error, Link, Material, Model, ParticleSet, Result, SourceMap, Tier, schema::Id, wire::wire,
};

pub const MAX_LIGHT_ZONES: usize = 16;

#[derive(Debug)]
pub struct World {
    pub placements: Vec<Placement>,
    pub grass: Vec<Grass>,
    pub particles: Vec<Emitter>,
    pub sky: Option<Link<Material>>,
    pub lighting: Option<WorldLighting>,
    /// Authored fog-of-war map extents `[[min_x, min_y], [max_x, max_y]]` in world units.
    pub fog_bounds: Option<[[f32; 2]; 2]>,
}
wire!(World {
    placements,
    grass,
    particles,
    sky,
    lighting,
    fog_bounds
});

/// Map-authored regional day/night lighting zones, light directions, distance fog curve,
/// day/night transition duration, and fixed tonemap exposure.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldLighting {
    pub zones: Vec<LightZone>,
    /// Global fallback sun direction `[pitch, yaw]` in Source degrees.
    pub sun_dir: [f32; 2],
    /// Global fallback specular direction `[pitch, yaw]` in Source degrees.
    pub spec_dir: [f32; 2],
    /// Distance fog curve exponent from `env_fog_controller`.
    pub fog_exponent: f32,
    /// Seconds taken to transition between day and night (`foglerptime`).
    pub turn_secs: f32,
    /// Authored tonemap exposure from `env_tonemap_controller` (`MinExposure`).
    pub exposure: f32,
}
wire!(WorldLighting {
    zones,
    sun_dir,
    spec_dir,
    fog_exponent,
    turn_secs,
    exposure
});

/// One regional `ent_dota_lightinfo` volume with day/night shading and per-period angles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightZone {
    pub center: [f32; 2],
    pub inner: f32,
    pub outer: f32,
    pub day: ZoneShade,
    pub night: ZoneShade,
    /// Day and night sun `[pitch, yaw, roll]` angles in Source degrees, when authored per zone.
    pub sun_angles: [Option<[f32; 3]>; 2],
    /// Day and night sky ambient `[pitch, yaw, roll]` angles in Source degrees.
    pub ambient_angles: [Option<[f32; 3]>; 2],
    /// Day and night specular `[pitch, yaw, roll]` angles in Source degrees.
    pub specular_angles: [Option<[f32; 3]>; 2],
}
wire!(LightZone {
    center,
    inner,
    outer,
    day,
    night,
    sun_angles,
    ambient_angles,
    specular_angles
});

/// Authored shading, distance fog, and FoW veil parameters for day or night in one zone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoneShade {
    /// Direct sun sRGB colour (0 to 255).
    pub sun: [f32; 3],
    pub sun_scale: f32,
    /// Hemisphere sky ambient sRGB colour (0 to 255).
    pub sky: [f32; 3],
    pub sky_scale: f32,
    /// Hemisphere shade/ground sRGB colour (0 to 255).
    pub shade: [f32; 3],
    pub shade_scale: f32,
    pub ground_scale: f32,
    /// Specular highlight sRGB colour (0 to 255).
    pub specular: [f32; 3],
    /// Distance fog sRGB colour (0 to 255).
    pub fog: [f32; 3],
    pub fog_start: f32,
    pub fog_end: f32,
    /// Fog-of-war darkness divisor (`fog_light = 1 / veil_darkness`).
    pub veil_darkness: f32,
    /// Fog-of-war veil RGB cast weights (0 to 255).
    pub veil_cast: [f32; 3],
    /// Skybox tint sRGB colour (0 to 255).
    pub sky_tint: [f32; 3],
}
wire!(ZoneShade {
    sun,
    sun_scale,
    sky,
    sky_scale,
    shade,
    shade_scale,
    ground_scale,
    specular,
    fog,
    fog_start,
    fog_end,
    veil_darkness,
    veil_cast,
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
        if let Some([min, max]) = self.fog_bounds
            && (!finite(&min) || !finite(&max) || !(max[0] > min[0] && max[1] > min[1]))
        {
            return Err(Error::Invalid("world fog bounds"));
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
        if !finite(&self.sun_dir)
            || !finite(&self.spec_dir)
            || !self.fog_exponent.is_finite()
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
        for angles in self
            .sun_angles
            .iter()
            .chain(&self.ambient_angles)
            .chain(&self.specular_angles)
            .flatten()
        {
            if !finite(angles) {
                return Err(Error::Invalid("world light zone angles"));
            }
        }
        self.day.validate()?;
        self.night.validate()
    }
}

impl ZoneShade {
    fn validate(&self) -> Result<()> {
        if !finite(&self.sun)
            || !finite(&self.sky)
            || !finite(&self.shade)
            || !finite(&self.specular)
            || !finite(&self.fog)
            || !finite(&self.veil_cast)
            || !finite(&self.sky_tint)
            || !self.sun_scale.is_finite()
            || self.sun_scale < 0.0
            || !self.sky_scale.is_finite()
            || self.sky_scale < 0.0
            || !self.shade_scale.is_finite()
            || self.shade_scale < 0.0
            || !self.ground_scale.is_finite()
            || self.ground_scale < 0.0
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
