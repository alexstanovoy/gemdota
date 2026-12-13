use super::{Install, Plan, catalog::brads, fields::wide};
use crate::{
    Error, Result,
    texture::Class,
    world::{
        Emitter, Grass, LightZone, Override, Placement, Point, World, WorldLighting, ZoneShade,
    },
};
use heatel::{
    Budget,
    world::{EntityKeyTable, EntityLump, GrassFile, PlacementSource, WorldDescriptors},
};
use heatel_dota::world::DotaEnvironment;

impl Plan {
    /// Import a map world with its full authored lighting zones, tonemap exposure,
    /// fog-of-war extents, and entity bodygroup selectors.
    pub fn place_world(&mut self, install: &Install, path: &str) -> Result<World> {
        let data = install.world(path)?;
        let keys = EntityKeyTable::with_defaults(&["MinExposure", "MaxExposure"]);
        let lumps = install.entities_with_keys(path, &keys)?;
        let env = DotaEnvironment::from_lumps(&lumps)?;
        let exposure = read_exposure(&lumps);
        let lighting = convert_lighting(&env, exposure);
        let fog_bounds = env
            .fog_of_war
            .bounds
            .map(|[lo, hi]| [[lo[0] as f32, lo[1] as f32], [hi[0] as f32, hi[1] as f32]])
            .filter(|[lo, hi]| {
                lo.iter().chain(hi).all(|v| v.is_finite()) && hi[0] > lo[0] && hi[1] > lo[1]
            });
        self.place_with(install, &data, &lumps, lighting, fog_bounds)
    }

    /// Import the descriptors once. Use the same model/VMAT tasks for terrain,
    /// overlays, props and active model entities as for animated units.
    pub fn place(&mut self, install: &Install, data: &WorldDescriptors) -> Result<World> {
        self.place_with(install, data, &[], None, None)
    }

    fn place_with(
        &mut self,
        install: &Install,
        data: &WorldDescriptors,
        lumps: &[EntityLump],
        lighting: Option<WorldLighting>,
        fog_bounds: Option<[[f32; 2]; 2]>,
    ) -> Result<World> {
        let mut placements = Vec::with_capacity(data.geometry.placements.len());
        for prop in &data.geometry.placements {
            let overrides = prop
                .material_overrides
                .iter()
                .map(|slot| {
                    Ok(Override {
                        mesh: index(slot.mesh)?,
                        draw: slot.draw_call.map(index).transpose()?,
                        material: self.material(&slot.material, Class::World)?,
                        tint: slot.linear_tint,
                    })
                })
                .collect::<Result<_>>()?;
            let body = entity_body(lumps, prop.source);
            placements.push(Placement {
                model: self.model(&prop.model, Class::World)?,
                transform: prop.transform,
                tint: prop.tint,
                skin: prop.skin.clone(),
                layer: prop.layer.clone(),
                class: prop.classname.clone(),
                draw: prop.draw_call.map(index).transpose()?,
                body,
                overrides,
                overlay: matches!(
                    prop.source,
                    PlacementSource::SceneObject { overlay: true, .. }
                ),
            });
        }
        let mut grass = Vec::new();
        for path in data
            .geometry
            .nodes
            .iter()
            .filter_map(|node| node.grass.as_ref())
        {
            let bytes = install.read(path)?;
            let file = GrassFile::read(&bytes, &mut Budget::new(128 << 20))?;
            let materials = file
                .materials
                .iter()
                .map(|slot| {
                    slot.as_ref()
                        .map(|path| self.material(path, Class::World))
                        .transpose()
                })
                .collect::<Result<_>>()?;
            grass.push(Grass {
                tiles: self.map_data(path)?,
                materials,
            });
        }
        let mut particles = Vec::new();
        for entry in &data.particles {
            let [pitch, yaw, roll] = entry.angles;
            particles.push(Emitter {
                effect: self.particle(&entry.effect, Class::World)?,
                start_active: entry.start_active,
                origin: triple(entry.origin)?,
                angles: [
                    brads(pitch as f32)?,
                    brads(yaw as f32)?,
                    brads(roll as f32)?,
                ],
                control: entry
                    .control_point
                    .map(|(index, value)| -> Result<_> {
                        Ok(Point {
                            index,
                            value: triple(value)?,
                        })
                    })
                    .transpose()?,
            });
        }
        let sky = data
            .environment
            .sky
            .as_ref()
            .filter(|path| path.ends_with(".vmat"))
            .map(|path| self.material(path, Class::World))
            .transpose()?;
        Ok(World {
            placements,
            grass,
            particles,
            sky,
            lighting,
            fog_bounds,
        })
    }
}

fn entity_body(lumps: &[EntityLump], source: PlacementSource) -> Option<u64> {
    let PlacementSource::Entity { lump, entity } = source else {
        return None;
    };
    let value = lumps.get(lump)?.entities.get(entity)?.get("body")?;
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn read_exposure(lumps: &[EntityLump]) -> f32 {
    let Some(controller) = lumps.iter().flat_map(|l| &l.entities).find(|e| {
        e.get("classname").and_then(heatel::kv3::Value::as_str) == Some("env_tonemap_controller")
    }) else {
        return 1.0;
    };
    let read = |key: &str| {
        controller
            .get(key)
            .and_then(heatel::kv3::Value::finite_f64)
            .map(|v| v as f32)
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    read("MinExposure")
        .or_else(|| read("MaxExposure"))
        .unwrap_or(1.0)
}

fn convert_lighting(env: &DotaEnvironment, exposure: f32) -> Option<WorldLighting> {
    let profile = env.lighting.as_ref()?;
    if profile.zones.is_empty() {
        return None;
    }
    let convert_angles = |slot: [Option<heatel::world::LightAngles>; 2]| {
        slot.map(|a| a.map(|v| v.0.map(|x| x as f32)))
    };
    let zones = profile
        .zones
        .iter()
        .enumerate()
        .map(|(i, zone)| {
            let extra = env.zones.get(i);
            LightZone {
                center: [zone.center[0] as f32, zone.center[1] as f32],
                inner: zone.inner as f32,
                outer: zone.outer as f32,
                day: convert_shade(zone.day),
                night: convert_shade(zone.night),
                sun_angles: extra.map_or([None; 2], |z| convert_angles(z.sun_angles)),
                ambient_angles: extra.map_or([None; 2], |z| convert_angles(z.ambient_angles)),
                specular_angles: extra.map_or([None; 2], |z| convert_angles(z.specular_angles)),
            }
        })
        .collect();
    Some(WorldLighting {
        zones,
        sun_dir: [profile.sun_dir[0] as f32, profile.sun_dir[1] as f32],
        spec_dir: [profile.spec_dir[0] as f32, profile.spec_dir[1] as f32],
        fog_exponent: profile.fog_exponent as f32,
        turn_secs: profile.turn_secs as f32,
        exposure,
    })
}

fn convert_shade(shade: heatel_dota::world::ZoneShade) -> ZoneShade {
    ZoneShade {
        sun: shade.sun.map(|v| v as f32),
        sun_scale: shade.sun_scale as f32,
        sky: shade.sky.map(|v| v as f32),
        sky_scale: shade.sky_scale as f32,
        shade: shade.shade.map(|v| v as f32),
        shade_scale: shade.shade_scale as f32,
        ground_scale: shade.ground_scale as f32,
        specular: shade.specular.map(|v| v as f32),
        fog: shade.fog.map(|v| v as f32),
        fog_start: shade.fog_start as f32,
        fog_end: shade.fog_end as f32,
        veil_darkness: shade.veil_darkness as f32,
        veil_cast: shade.veil_cast.map(|v| v as f32),
        sky_tint: shade.sky_tint.map(|v| v as f32),
    }
}

fn index(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| Error::Limit("world index"))
}
fn triple([x, y, z]: [f64; 3]) -> Result<[i64; 3]> {
    Ok([
        wide(x as f32, 16)?,
        wide(y as f32, 16)?,
        wide(z as f32, 16)?,
    ])
}
