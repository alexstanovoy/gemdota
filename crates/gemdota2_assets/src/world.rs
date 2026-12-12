//! Author order and placement-specific draw selection survive batching.
//! The active world is chosen by the mounted map, never by model filenames.
use crate::{
    Error, Link, Material, Model, ParticleSet, Result, SourceMap, Tier, schema::Id, wire::wire,
};

#[derive(Debug)]
pub struct World {
    pub placements: Vec<Placement>,
    pub grass: Vec<Grass>,
    pub particles: Vec<Emitter>,
    pub sky: Option<Link<Material>>,
}
wire!(World {
    placements,
    grass,
    particles,
    sky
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
