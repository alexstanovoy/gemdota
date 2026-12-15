use super::{
    Install, Plan,
    catalog::brads,
    fields::{fixed, wide},
    heightfield::cook_heightfield,
    hud::{MapOverview, parse_overview},
};
use crate::{
    Error, Link, Material, Model, Result,
    texture::Class,
    world::{
        Emitter, Grass, LightZone, MapFrame, Override, Placement, Point, World, WorldLighting,
        ZoneShade,
    },
};
use heatel::{
    Budget,
    world::{EntityKeyTable, EntityLump, GrassFile, PlacementSource, WorldDescriptors},
};
use heatel_dota::world::DotaEnvironment;

/// Exact Source 2 centered -> `dotaoss` simulation coordinate shift derived once at cook time.
const SIM_ORIGIN_SHIFT: i32 = dotaoss_core::rules::MAP_SIZE >> 1;

const INV_255: f64 = 0.003_921_568_627_450_98;
const INV_12_92: f64 = 0.077_399_380_804_953_56;
const INV_1_055: f64 = 0.947_867_298_578_199_1;
const BIAS_1_055: f64 = 0.052_132_701_421_800_95;
const DEG_TO_RAD: f64 = 0.017_453_292_519_943_295;

impl Plan {
    /// Import a map world with its full pre-linearized lighting zones, tonemap exposure,
    /// cooked `MapFrame`, cooked fixed-point `HeightField`, and entity bodygroup selectors.
    pub fn place_world(&mut self, install: &Install, path: &str) -> Result<World> {
        let data = install.world(path)?;
        let keys = EntityKeyTable::with_defaults(&["MinExposure", "MaxExposure"]);
        let lumps = install.entities_with_keys(path, &keys)?;
        let env = DotaEnvironment::from_lumps(&lumps)?;
        let exposure = read_exposure(&lumps);
        let lighting = convert_lighting(&env, exposure);
        let overview = read_map_overview(install, path, self.overview_for(path));
        let resolved = resolve_map_frame(&env, Some(&data), overview.as_ref());
        let map_frame = resolved.map(|(frame, _)| frame);
        let heightfield = resolved.and_then(|(frame, source_bounds)| {
            cook_heightfield(install, &data, &lumps, source_bounds, frame.sim_offset)
        });
        self.place_with(install, &data, &lumps, lighting, map_frame, heightfield)
    }

    /// Import the descriptors once. Use the same model/VMAT tasks for terrain,
    /// overlays, props and active model entities as for animated units.
    pub fn place(&mut self, install: &Install, data: &WorldDescriptors) -> Result<World> {
        self.place_with(install, data, &[], None, None, None)
    }

    fn place_with(
        &mut self,
        install: &Install,
        data: &WorldDescriptors,
        lumps: &[EntityLump],
        lighting: Option<WorldLighting>,
        map_frame: Option<MapFrame>,
        heightfield: Option<crate::HeightField>,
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
                        material: Link::<Material>::material(&slot.material, Class::World)?,
                        tint: slot.linear_tint,
                    })
                })
                .collect::<Result<_>>()?;
            let body = entity_body(lumps, prop.source);
            placements.push(Placement {
                model: Link::<Model>::model(&prop.model, Class::World)?,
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
        let cooked_chunks =
            super::chunks::cook_world_chunks(install, self, data, lumps, &placements)?;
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
            chunks: cooked_chunks.chunks,
            prop_groups: cooked_chunks.prop_groups,
            cook_stats: cooked_chunks.stats,
            water_z: cooked_chunks.water_z,
            grass,
            particles,
            sky,
            lighting,
            map_frame,
            heightfield,
        })
    }
}

pub(super) fn map_name_from_world_path(world_path: &str) -> Option<&str> {
    let trimmed = world_path.strip_prefix("maps/")?;
    let name = trimmed.split('/').next()?;
    (!name.is_empty()).then_some(name)
}

pub(super) fn read_map_overview(
    install: &Install,
    world_path: &str,
    override_bytes: Option<&[u8]>,
) -> Option<MapOverview> {
    if let Some(bytes) = override_bytes
        && let Some(parsed) = parse_overview(bytes)
    {
        return Some(parsed);
    }
    let map_name = map_name_from_world_path(world_path)?;
    let overview_path = format!("resource/overviews/{map_name}.txt");
    let bytes = install.read(&overview_path).ok()?;
    parse_overview(&bytes)
}

pub(super) fn resolve_map_frame(
    env: &DotaEnvironment,
    data: Option<&WorldDescriptors>,
    overview: Option<&MapOverview>,
) -> Option<(MapFrame, [i32; 4])> {
    let sim_offset = [SIM_ORIGIN_SHIFT, SIM_ORIGIN_SHIFT];
    let source_fog = env
        .fog_of_war
        .bounds
        .and_then(|[lo, hi]| {
            let x0 = fixed(lo[0] as f32, 0).ok()?;
            let y0 = fixed(lo[1] as f32, 0).ok()?;
            let x1 = fixed(hi[0] as f32, 0).ok()?;
            let y1 = fixed(hi[1] as f32, 0).ok()?;
            let w = x1.checked_sub(x0)?;
            let h = y1.checked_sub(y0)?;
            (w > 0 && h > 0).then_some([x0, y0, w, h])
        })
        .or_else(|| overview.map(|o| o.source_bounds))
        .or_else(|| data.and_then(placement_bounds_xy))?;

    let shift = |[x, y, w, h]: [i32; 4]| {
        [
            x.saturating_add(sim_offset[0]),
            y.saturating_add(sim_offset[1]),
            w,
            h,
        ]
    };
    let fog_bounds = shift(source_fog);
    let minimap_bounds = shift(overview.map_or(source_fog, |o| o.source_bounds));
    let world_bounds = fog_bounds;
    let frame = MapFrame {
        sim_offset,
        world_bounds,
        fog_bounds,
        minimap_bounds,
    };
    frame.validate().ok()?;
    Some((frame, source_fog))
}

fn placement_bounds_xy(data: &WorldDescriptors) -> Option<[i32; 4]> {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut any = false;
    for p in &data.geometry.placements {
        if let (Ok(x), Ok(y)) = (fixed(p.transform[0][3], 0), fixed(p.transform[1][3], 0)) {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            any = true;
        }
    }
    if !any {
        return None;
    }
    let span_x = max_x.saturating_sub(min_x).max(1024);
    let span_y = max_y.saturating_sub(min_y).max(1024);
    Some([min_x, min_y, span_x, span_y])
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

fn srgb_channel_to_linear(c_255: f64) -> f64 {
    if !c_255.is_finite() || c_255 <= 0.0 {
        return 0.0;
    }
    let v = libm::fma(c_255, INV_255, 0.0);
    if v <= 0.04045 {
        libm::fma(v, INV_12_92, 0.0)
    } else {
        libm::pow(libm::fma(v, INV_1_055, BIAS_1_055), 2.4)
    }
}

fn linear_rgb(color: [f64; 3], scale: f64) -> [f32; 3] {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        0.0
    };
    color.map(|c| libm::fma(srgb_channel_to_linear(c), s, 0.0) as f32)
}

fn normalize_255(color: [f64; 3]) -> [f32; 3] {
    color.map(|c| {
        if c.is_finite() && c > 0.0 {
            libm::fma(c, INV_255, 0.0) as f32
        } else {
            0.0
        }
    })
}

fn negate_f64(v: f64) -> f64 {
    if v == 0.0 {
        0.0
    } else {
        f64::from_bits(v.to_bits() ^ (1_u64 << 63))
    }
}

/// Convert Source 2 `[pitch, yaw, roll]` light angles into a unit vector pointing
/// **toward** the light source (`+Z` upward for positive downward pitch).
fn to_light_direction(angles: Option<heatel::world::LightAngles>, fallback: [f64; 2]) -> [f32; 3] {
    let [pitch_deg, yaw_deg, _] = angles.map_or([fallback[0], fallback[1], 0.0], |a| a.0);
    if !pitch_deg.is_finite() || !yaw_deg.is_finite() {
        return [0.0, 0.0, 1.0];
    }
    let (sp, cp) = libm::sincos(libm::fma(pitch_deg, DEG_TO_RAD, 0.0));
    let (sy, cy) = libm::sincos(libm::fma(yaw_deg, DEG_TO_RAD, 0.0));
    let dir = [
        negate_f64(libm::fma(cp, cy, 0.0)) as f32,
        negate_f64(libm::fma(cp, sy, 0.0)) as f32,
        sp as f32,
    ];
    if dir.iter().all(|v| v.is_finite()) && dir.iter().any(|&v| v != 0.0) {
        dir
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Convert Source 2 `[pitch, yaw, roll]` ambient fill angles into the unit
/// forward direction dotted directly against surface normals (`+dot(amb_dir, N)`).
/// When a zone omits `ambient_direction_*`, falls back toward the sun direction.
fn to_ambient_direction(
    angles: Option<heatel::world::LightAngles>,
    fallback_sun: [f64; 2],
) -> [f32; 3] {
    let Some(angles) = angles else {
        return to_light_direction(None, fallback_sun);
    };
    let [pitch_deg, yaw_deg, _] = angles.0;
    if !pitch_deg.is_finite() || !yaw_deg.is_finite() {
        return [0.0, 0.0, 1.0];
    }
    let (sp, cp) = libm::sincos(libm::fma(pitch_deg, DEG_TO_RAD, 0.0));
    let (sy, cy) = libm::sincos(libm::fma(yaw_deg, DEG_TO_RAD, 0.0));
    let dir = [
        libm::fma(cp, cy, 0.0) as f32,
        libm::fma(cp, sy, 0.0) as f32,
        negate_f64(sp) as f32,
    ];
    if dir.iter().all(|v| v.is_finite()) && dir.iter().any(|&v| v != 0.0) {
        dir
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn convert_lighting(env: &DotaEnvironment, exposure: f32) -> Option<WorldLighting> {
    let profile = env.lighting.as_ref()?;
    if profile.zones.is_empty() {
        return None;
    }
    let zones = profile
        .zones
        .iter()
        .enumerate()
        .map(|(i, zone)| {
            let extra = env.zones.get(i);
            let sun_angles = extra.map_or([None; 2], |z| z.sun_angles);
            let ambient_angles = extra.map_or([None; 2], |z| z.ambient_angles);
            let specular_angles = extra.map_or([None; 2], |z| z.specular_angles);
            LightZone {
                center: [zone.center[0] as f32, zone.center[1] as f32],
                inner: zone.inner as f32,
                outer: zone.outer as f32,
                day: convert_shade(
                    zone.day,
                    to_light_direction(sun_angles[0], profile.sun_dir),
                    to_ambient_direction(ambient_angles[0], profile.sun_dir),
                    to_light_direction(specular_angles[0], profile.spec_dir),
                ),
                night: convert_shade(
                    zone.night,
                    to_light_direction(sun_angles[1], profile.sun_dir),
                    to_ambient_direction(ambient_angles[1], profile.sun_dir),
                    to_light_direction(specular_angles[1], profile.spec_dir),
                ),
            }
        })
        .collect();
    Some(WorldLighting {
        zones,
        fog_exponent: profile.fog_exponent as f32,
        turn_secs: profile.turn_secs as f32,
        exposure,
    })
}

fn convert_shade(
    shade: heatel_dota::world::ZoneShade,
    sun_direction: [f32; 3],
    ambient_direction: [f32; 3],
    specular_direction: [f32; 3],
) -> ZoneShade {
    ZoneShade {
        sun_direction,
        ambient_direction,
        specular_direction,
        sun: linear_rgb(shade.sun, shade.sun_scale),
        ambient: linear_rgb(shade.sky, shade.sky_scale),
        shade: linear_rgb(shade.shade, shade.shade_scale),
        ground: linear_rgb(shade.shade, shade.ground_scale),
        specular: linear_rgb(shade.specular, 1.0),
        fog: linear_rgb(shade.fog, 1.0),
        fog_start: shade.fog_start as f32,
        fog_end: shade.fog_end as f32,
        veil_darkness: shade.veil_darkness as f32,
        veil_tint: normalize_255(shade.veil_cast),
        sky_tint: linear_rgb(shade.sky_tint, 1.0),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambient_direction_uses_unnegated_source2_forward_angles() {
        let angles = Some(heatel::world::LightAngles([0.0, 23.0, 0.0]));
        let amb = to_ambient_direction(angles, [64.0, 180.0]);
        let (sy, cy) = libm::sincos(23.0_f64 * DEG_TO_RAD);
        assert!((amb[0] - cy as f32).abs() < 1e-6, "x={}", amb[0]);
        assert!((amb[1] - sy as f32).abs() < 1e-6, "y={}", amb[1]);
        assert_eq!(amb[2], 0.0);

        let sun_from_same = to_light_direction(angles, [64.0, 180.0]);
        assert!((amb[0] + sun_from_same[0]).abs() < 1e-6);
        assert!((amb[1] + sun_from_same[1]).abs() < 1e-6);

        let fallback = to_ambient_direction(None, [64.0, 180.0]);
        assert_eq!(fallback, to_light_direction(None, [64.0, 180.0]));
        assert!(fallback[2] > 0.8);
    }
}
