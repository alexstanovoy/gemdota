use std::collections::BTreeMap;

use super::{
    Install, Plan,
    catalog::brads,
    cc::bake_vcc_lut,
    fields::{fixed, wide},
    heightfield::cook_heightfield,
    hud::{MapOverview, parse_overview},
};
use crate::{
    Error, Link, Material, Model, Result,
    texture::{Class, Role},
    world::{
        Emitter, FowBlocker, Grass, LightZone, MapFrame, Override, Placement, Point, PointLight,
        World, WorldLighting, ZoneShade,
    },
};
use heatel::{
    Budget,
    kv3::Value as Kv3Value,
    material::{MaterialParameter, Source2Material},
    world::{EntityKeyTable, EntityLump, GrassFile, PlacementSource, WorldDescriptors},
};
use heatel_dota::world::{DOTA_ENTITY_KEYS, DotaEnvironment};

/// Exact Source 2 centered -> `dotaoss` simulation coordinate shift derived once at cook time.
const SIM_ORIGIN_SHIFT: i32 = dotaoss_core::rules::MAP_SIZE >> 1;

const INV_255: f64 = 0.003_921_568_627_450_98;
const INV_12_92: f64 = 0.077_399_380_804_953_56;
const INV_1_055: f64 = 0.947_867_298_578_199_1;
const BIAS_1_055: f64 = 0.052_132_701_421_800_95;
const DEG_TO_RAD: f64 = 0.017_453_292_519_943_295;
const DEFAULT_ZONE_PREFIX: &str = "[PR#]default_";
const CC_GLOBAL_PATH: &str = "materials/correction/cc_global.vcc";
const BLOOM_MATERIAL_PATH: &str = "materials/dev/bloom.vmat";

const EXTRA_ENTITY_KEYS: &[&str] = &[
    "MinExposure",
    "MaxExposure",
    "body",
    "fogmaxdensity",
    "texturename",
    "cloudscale",
    "cloud1direction",
    "cloud1speed",
    "cloud2direction",
    "cloud2speed",
    "specularpower",
    "ambient_shadow_amount",
    "shadow_secondary_color_day",
    "shadow_secondary_color_night",
    "height_fog_texture1",
    "height_fog_scale0",
    "height_fog_scale1",
    "height_fog_rotation0",
    "height_fog_rotation1",
    "height_fog_scroll0U_day",
    "height_fog_scroll0V_day",
    "height_fog_scroll0U_night",
    "height_fog_scroll0V_night",
    "height_fog_scroll1U_day",
    "height_fog_scroll1V_day",
    "height_fog_scroll1U_night",
    "height_fog_scroll1V_night",
    "height_fog_exclusion_inner_radius",
    "height_fog_exclusion_height_bias",
    "lightcolor",
    "intensity",
    "radius",
];

#[derive(Default)]
struct WorldExtras<'a> {
    env: Option<&'a DotaEnvironment>,
    lighting: Option<WorldLighting>,
    map_frame: Option<MapFrame>,
    heightfield: Option<crate::HeightField>,
}

fn world_entity_keys() -> EntityKeyTable {
    let mut names = Vec::with_capacity(DOTA_ENTITY_KEYS.len() + EXTRA_ENTITY_KEYS.len());
    names.extend_from_slice(DOTA_ENTITY_KEYS);
    names.extend_from_slice(EXTRA_ENTITY_KEYS);
    EntityKeyTable::with_defaults(&names)
}

impl Plan {
    /// Import a map world with its full pre-linearized lighting zones, tonemap exposure,
    /// bloom scale, color-correction 3D LUT, cloud shadows, height fog, deferred point lights,
    /// FoW blockers, tree positions, cooked `MapFrame`, cooked fixed-point `HeightField`,
    /// and entity bodygroup selectors.
    pub fn place_world(&mut self, install: &Install, path: &str) -> Result<World> {
        let data = install.world(path)?;
        let keys = world_entity_keys();
        let lumps = install.entities_with_keys(path, &keys)?;
        let env = DotaEnvironment::from_lumps(&lumps)?;
        let lighting = self.cook_lighting(install, &env, &lumps)?;
        let overview = read_map_overview(install, path, self.overview_for(path));
        let resolved = resolve_map_frame(&env, Some(&data), overview.as_ref());
        let map_frame = resolved.map(|(frame, _)| frame);
        let heightfield = resolved.and_then(|(frame, source_bounds)| {
            cook_heightfield(install, &data, &lumps, source_bounds, frame.sim_offset)
        });
        let extras = WorldExtras {
            env: Some(&env),
            lighting,
            map_frame,
            heightfield,
        };
        self.place_with(install, &data, &lumps, extras)
    }

    /// Import the descriptors once. Use the same model/VMAT tasks for terrain,
    /// overlays, props and active model entities as for animated units.
    pub fn place(&mut self, install: &Install, data: &WorldDescriptors) -> Result<World> {
        self.place_with(install, data, &[], WorldExtras::default())
    }

    fn place_with(
        &mut self,
        install: &Install,
        data: &WorldDescriptors,
        lumps: &[EntityLump],
        extras: WorldExtras<'_>,
    ) -> Result<World> {
        let WorldExtras {
            env,
            lighting,
            map_frame,
            heightfield,
        } = extras;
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
        let sky_path = data
            .environment
            .sky
            .as_deref()
            .filter(|path| path.ends_with(".vmat"))
            .or_else(|| {
                env.and_then(|e| {
                    e.zones.iter().find_map(|z| {
                        z.sky_materials[0]
                            .as_deref()
                            .or(z.sky_materials[1].as_deref())
                            .filter(|p| p.ends_with(".vmat"))
                    })
                })
            });
        let sky = sky_path
            .filter(|path| install.contains_resource(path))
            .map(|path| self.material(path, Class::World))
            .transpose()?;
        let point_lights = extract_point_lights(lumps);
        let fow_blockers = extract_fow_blockers(lumps);
        let trees = extract_trees(lumps);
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
            point_lights,
            fow_blockers,
            trees,
            map_frame,
            heightfield,
        })
    }

    fn cook_lighting(
        &mut self,
        install: &Install,
        env: &DotaEnvironment,
        lumps: &[EntityLump],
    ) -> Result<Option<WorldLighting>> {
        let Some(profile) = env.lighting.as_ref() else {
            return Ok(None);
        };
        if profile.zones.is_empty() {
            return Ok(None);
        }
        let exposure = read_exposure(lumps);
        let bloom_scale = read_bloom_scale(install);
        let color_lut = read_color_lut(install)?;

        let fog_ctrl = find_entity(lumps, "env_fog_controller");
        let fog_max_density = fog_ctrl
            .and_then(|e| entity_f64(e, "fogmaxdensity"))
            .map_or(1.0, |v| (v as f32).clamp(0.0, 1.0));
        let no_reflection_fog = fog_ctrl
            .and_then(|e| entity_bool(e, "no_reflection_fog"))
            .unwrap_or(true);

        let global_light = find_entity(lumps, "env_global_light");
        let specular_power = global_light
            .and_then(|e| entity_f64(e, "specularpower"))
            .filter(|&v| v > 0.0)
            .map_or(32.0, |v| v as f32);
        let no_clouds = global_light
            .and_then(|e| entity_bool(e, "dota_no_clouds"))
            .unwrap_or(false);
        let cloud_path = (!no_clouds)
            .then(|| global_light.and_then(|e| entity_path(e, "texturename")))
            .flatten();
        let cloud_texture = self.schedule_world_data_tex(install, cloud_path.as_deref())?;
        let cloud_scale = global_light
            .and_then(|e| entity_f64(e, "cloudscale"))
            .filter(|&v| v > 0.0)
            .map_or(0.0, |v| v as f32);
        let cloud1_dir = global_light
            .and_then(|e| entity_vec3(e, "cloud1direction"))
            .map_or([1.0, 0.0], yaw_dir_2d);
        let cloud1_speed = global_light
            .and_then(|e| entity_f64(e, "cloud1speed"))
            .map_or(0.0, |v| v as f32);
        let cloud2_dir = global_light
            .and_then(|e| entity_vec3(e, "cloud2direction"))
            .map_or([0.0, 1.0], yaw_dir_2d);
        let cloud2_speed = global_light
            .and_then(|e| entity_f64(e, "cloud2speed"))
            .map_or(0.0, |v| v as f32);

        let raw_zones: Vec<&Kv3Value> = lumps
            .iter()
            .flat_map(|l| &l.entities)
            .filter(|e| is_default_lightinfo(e))
            .collect();
        let first_zone = raw_zones.first().copied();
        let ambient_shadow_amount = first_zone
            .and_then(|e| entity_f64(e, "ambient_shadow_amount"))
            .or_else(|| global_light.and_then(|e| entity_f64(e, "ambient_shadow_amount")))
            .map_or(0.0, |v| (v as f32).clamp(0.0, 1.0));
        let height_fog_max_z = first_zone
            .and_then(|e| entity_f64(e, "height_fog_max_z"))
            .or_else(|| global_light.and_then(|e| entity_f64(e, "height_fog_max_z")))
            .map_or(0.0, |v| v as f32);
        let height_fog_falloff = first_zone
            .and_then(|e| entity_f64(e, "height_fog_falloff"))
            .or_else(|| global_light.and_then(|e| entity_f64(e, "height_fog_falloff")))
            .map_or(0.0, |v| (v as f32).max(0.0));
        let height_fog_exclusion_inner_radius = first_zone
            .and_then(|e| entity_f64(e, "height_fog_exclusion_inner_radius"))
            .or_else(|| {
                global_light.and_then(|e| entity_f64(e, "height_fog_exclusion_inner_radius"))
            })
            .map_or(0.0, |v| (v as f32).max(0.0));
        let height_fog_exclusion_height_bias = first_zone
            .and_then(|e| entity_f64(e, "height_fog_exclusion_height_bias"))
            .or_else(|| {
                global_light.and_then(|e| entity_f64(e, "height_fog_exclusion_height_bias"))
            })
            .map_or(0.0, |v| v as f32);
        let height_fog_scale = [
            first_zone
                .and_then(|e| entity_f64(e, "height_fog_scale0"))
                .map_or(1024.0, |v| (v as f32).max(0.0)),
            first_zone
                .and_then(|e| entity_f64(e, "height_fog_scale1"))
                .map_or(1024.0, |v| (v as f32).max(0.0)),
        ];
        let height_fog_rotation = [
            first_zone
                .and_then(|e| entity_f64(e, "height_fog_rotation0"))
                .map_or(0.0, |v| v as f32),
            first_zone
                .and_then(|e| entity_f64(e, "height_fog_rotation1"))
                .map_or(0.0, |v| v as f32),
        ];
        let hf_tex0_path = first_zone
            .and_then(|e| entity_path(e, "height_fog_texture0"))
            .or_else(|| global_light.and_then(|e| entity_path(e, "height_fog_texture0")));
        let hf_tex1_path = first_zone
            .and_then(|e| entity_path(e, "height_fog_texture1"))
            .or_else(|| global_light.and_then(|e| entity_path(e, "height_fog_texture1")));
        let hf_opacity_path = first_zone
            .and_then(|e| entity_path(e, "height_fog_textureOpacity"))
            .or_else(|| env.zones.first().and_then(|z| z.fog_opacity_map.clone()))
            .or_else(|| global_light.and_then(|e| entity_path(e, "height_fog_textureOpacity")));
        let height_fog_texture0 = self.schedule_world_data_tex(install, hf_tex0_path.as_deref())?;
        let height_fog_texture1 = self.schedule_world_data_tex(install, hf_tex1_path.as_deref())?;
        let height_fog_opacity_map =
            self.schedule_world_data_tex(install, hf_opacity_path.as_deref())?;

        let zones = profile
            .zones
            .iter()
            .enumerate()
            .map(|(i, zone)| {
                let extra = env.zones.get(i);
                let raw = raw_zones.get(i).copied();
                let sun_angles = extra.map_or([None; 2], |z| z.sun_angles);
                let ambient_angles = extra.map_or([None; 2], |z| z.ambient_angles);
                let specular_angles = extra.map_or([None; 2], |z| z.specular_angles);
                LightZone {
                    center: [zone.center[0] as f32, zone.center[1] as f32],
                    inner: zone.inner as f32,
                    outer: zone.outer as f32,
                    day: convert_shade(
                        zone.day,
                        raw,
                        "day",
                        to_light_direction(sun_angles[0], profile.sun_dir),
                        to_ambient_direction(ambient_angles[0], profile.sun_dir),
                        to_light_direction(specular_angles[0], profile.spec_dir),
                    ),
                    night: convert_shade(
                        zone.night,
                        raw,
                        "night",
                        to_light_direction(sun_angles[1], profile.sun_dir),
                        to_ambient_direction(ambient_angles[1], profile.sun_dir),
                        to_light_direction(specular_angles[1], profile.spec_dir),
                    ),
                }
            })
            .collect();

        Ok(Some(WorldLighting {
            zones,
            fog_exponent: profile.fog_exponent as f32,
            fog_max_density,
            no_reflection_fog,
            turn_secs: profile.turn_secs as f32,
            exposure,
            specular_power,
            ambient_shadow_amount,
            bloom_scale,
            color_lut,
            cloud_texture,
            cloud_scale,
            cloud1_dir,
            cloud1_speed,
            cloud2_dir,
            cloud2_speed,
            height_fog_max_z,
            height_fog_falloff,
            height_fog_exclusion_inner_radius,
            height_fog_exclusion_height_bias,
            height_fog_scale,
            height_fog_rotation,
            height_fog_texture0,
            height_fog_texture1,
            height_fog_opacity_map,
        }))
    }

    fn schedule_world_data_tex(
        &mut self,
        install: &Install,
        path: Option<&str>,
    ) -> Result<Option<Link<crate::Texture>>> {
        let Some(path) = path.filter(|p| !p.is_empty() && install.contains_resource(p)) else {
            return Ok(None);
        };
        Ok(Some(self.texture(path, Class::World, Role::Data)?))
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

fn find_entity<'a>(lumps: &'a [EntityLump], classname: &str) -> Option<&'a Kv3Value> {
    lumps
        .iter()
        .flat_map(|l| &l.entities)
        .find(|e| entity_str(e, "classname") == Some(classname))
}

fn is_default_lightinfo(entity: &Kv3Value) -> bool {
    entity_str(entity, "classname") == Some("ent_dota_lightinfo")
        && entity_str(entity, "targetname")
            .is_some_and(|name| name.starts_with(DEFAULT_ZONE_PREFIX))
}

fn entity_str<'a>(entity: &'a Kv3Value, key: &str) -> Option<&'a str> {
    entity.get(key)?.unflagged().as_str()
}

fn entity_path(entity: &Kv3Value, key: &str) -> Option<String> {
    let raw = entity_str(entity, key)?;
    if raw.is_empty() {
        return None;
    }
    Some(raw.replace('\\', "/"))
}

fn entity_f64(entity: &Kv3Value, key: &str) -> Option<f64> {
    match entity.get(key)?.unflagged() {
        Kv3Value::String(text) => text.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        value => value.finite_f64(),
    }
}

fn entity_bool(entity: &Kv3Value, key: &str) -> Option<bool> {
    match entity.get(key)?.unflagged() {
        Kv3Value::String(text) => match text.trim() {
            "true" => Some(true),
            "false" => Some(false),
            other => other.parse::<i64>().ok().map(|n| n != 0),
        },
        value => value.as_bool().or_else(|| value.as_i64().map(|n| n != 0)),
    }
}

fn entity_vec3(entity: &Kv3Value, key: &str) -> Option<[f64; 3]> {
    match entity.get(key)?.unflagged() {
        Kv3Value::String(text) => {
            let mut parts = text.split_ascii_whitespace();
            let mut out = [0.0; 3];
            for slot in &mut out {
                *slot = parts
                    .next()?
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())?;
            }
            parts.next().is_none().then_some(out)
        }
        value => {
            let list = value.as_array()?;
            Some([
                list.first()?.finite_f64()?,
                list.get(1)?.finite_f64()?,
                list.get(2)?.finite_f64()?,
            ])
        }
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
    let Some(controller) = find_entity(lumps, "env_tonemap_controller") else {
        return 1.0;
    };
    let read = |key: &str| {
        entity_f64(controller, key)
            .map(|v| v as f32)
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    read("MinExposure")
        .or_else(|| read("MaxExposure"))
        .unwrap_or(1.0)
}

fn read_bloom_scale(install: &Install) -> f32 {
    if !install.contains_resource(BLOOM_MATERIAL_PATH) {
        return 0.0;
    }
    install
        .resource(BLOOM_MATERIAL_PATH, |resource| {
            let mat = Source2Material::read(resource, &mut Budget::new(4 << 20))?;
            let scale = mat
                .parameters()
                .find_map(|(name, value)| match (name, value) {
                    ("g_flBloomScale", MaterialParameter::Float(v))
                        if v.is_finite() && v >= 0.0 =>
                    {
                        Some(v)
                    }
                    _ => None,
                })
                .unwrap_or(0.0);
            Ok(scale)
        })
        .unwrap_or(0.0)
}

fn read_color_lut(install: &Install) -> Result<Option<Vec<u8>>> {
    if !install.contains(CC_GLOBAL_PATH) {
        return Ok(None);
    }
    let bytes = install.read(CC_GLOBAL_PATH)?;
    Ok(Some(bake_vcc_lut(&bytes)?))
}

fn extract_point_lights(lumps: &[EntityLump]) -> Vec<PointLight> {
    let mut raw: Vec<([f32; 3], [f32; 3], f32)> = Vec::new();
    for entity in lumps.iter().flat_map(|l| &l.entities) {
        if entity_str(entity, "classname") != Some("env_deferred_light_client_only") {
            continue;
        }
        if entity_bool(entity, "StartDisabled") == Some(true) {
            continue;
        }
        let Some(origin) = entity_vec3(entity, "origin") else {
            continue;
        };
        let Some(radius) = entity_f64(entity, "radius").filter(|&r| r > 0.0) else {
            continue;
        };
        let Some(intensity) = entity_f64(entity, "intensity").filter(|&i| i > 0.0) else {
            continue;
        };
        let color_srgb = entity_vec3(entity, "lightcolor").unwrap_or([255.0; 3]);
        let color = linear_rgb(color_srgb, intensity);
        if color.iter().all(|&c| c <= 0.0) {
            continue;
        }
        raw.push((
            [origin[0] as f32, origin[1] as f32, origin[2] as f32],
            color,
            radius as f32,
        ));
    }
    raw.sort_by(|a, b| {
        a.0[0]
            .total_cmp(&b.0[0])
            .then_with(|| a.0[1].total_cmp(&b.0[1]))
            .then_with(|| a.0[2].total_cmp(&b.0[2]))
            .then_with(|| a.2.total_cmp(&b.2))
            .then_with(|| a.1[0].total_cmp(&b.1[0]))
            .then_with(|| a.1[1].total_cmp(&b.1[1]))
            .then_with(|| a.1[2].total_cmp(&b.1[2]))
    });
    raw.truncate(4096);
    raw.into_iter()
        .enumerate()
        .map(|(idx, (origin, color, radius))| PointLight {
            id: idx as u32,
            origin,
            color,
            radius,
        })
        .collect()
}

fn extract_fow_blockers(lumps: &[EntityLump]) -> Vec<FowBlocker> {
    let mut nodes: Vec<([f32; 2], Option<String>, Option<String>)> = Vec::new();
    for entity in lumps.iter().flat_map(|l| &l.entities) {
        if entity_str(entity, "classname") != Some("ent_fow_blocker_node") {
            continue;
        }
        let Some(origin) = entity_vec3(entity, "origin") else {
            continue;
        };
        let name = entity_str(entity, "targetname")
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let next = entity_str(entity, "TargetNode")
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        nodes.push(([origin[0] as f32, origin[1] as f32], name, next));
    }
    nodes.truncate(4096);
    let mut by_name: BTreeMap<String, u32> = BTreeMap::new();
    for (idx, (_, name, _)) in nodes.iter().enumerate() {
        if let Some(name) = name {
            by_name.entry(name.clone()).or_insert(idx as u32);
        }
    }
    nodes
        .into_iter()
        .map(|(origin, _, next)| FowBlocker {
            origin,
            next: next.and_then(|target| by_name.get(&target).copied()),
        })
        .collect()
}

fn extract_trees(lumps: &[EntityLump]) -> Vec<[f32; 2]> {
    let mut trees: Vec<[f32; 2]> = Vec::new();
    for entity in lumps.iter().flat_map(|l| &l.entities) {
        if entity_str(entity, "classname") != Some("ent_dota_tree") {
            continue;
        }
        let Some(origin) = entity_vec3(entity, "origin") else {
            continue;
        };
        trees.push([origin[0] as f32, origin[1] as f32]);
    }
    trees.sort_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    trees.truncate(16384);
    trees
}

fn yaw_dir_2d([_, yaw_deg, _]: [f64; 3]) -> [f32; 2] {
    if !yaw_deg.is_finite() {
        return [1.0, 0.0];
    }
    let (sy, cy) = libm::sincos(libm::fma(yaw_deg, DEG_TO_RAD, 0.0));
    [cy as f32, sy as f32]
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
/// **toward** the light source (`+Z` upward for downward rays).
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

fn convert_shade(
    shade: heatel_dota::world::ZoneShade,
    raw: Option<&Kv3Value>,
    time: &str,
    sun_direction: [f32; 3],
    ambient_direction: [f32; 3],
    specular_direction: [f32; 3],
) -> ZoneShade {
    let secondary_ground = raw
        .and_then(|e| entity_vec3(e, &format!("shadow_secondary_color_{time}")))
        .unwrap_or(shade.shade);
    let height_fog_rgb = raw
        .and_then(|e| {
            entity_vec3(e, &format!("height_fog_color_{time}"))
                .or_else(|| entity_vec3(e, &format!("fog_height_color_{time}")))
                .or_else(|| entity_vec3(e, &format!("fog_hight_color_{time}")))
        })
        .unwrap_or(shade.fog);
    let height_fog_density = raw
        .and_then(|e| entity_f64(e, &format!("height_fog_density_{time}")))
        .map_or(0.0, |v| (v as f32).max(0.0));
    let scroll0_u = raw
        .and_then(|e| entity_f64(e, &format!("height_fog_scroll0U_{time}")))
        .map_or(0.0, |v| v as f32);
    let scroll0_v = raw
        .and_then(|e| entity_f64(e, &format!("height_fog_scroll0V_{time}")))
        .map_or(0.0, |v| v as f32);
    let scroll1_u = raw
        .and_then(|e| entity_f64(e, &format!("height_fog_scroll1U_{time}")))
        .map_or(0.0, |v| v as f32);
    let scroll1_v = raw
        .and_then(|e| entity_f64(e, &format!("height_fog_scroll1V_{time}")))
        .map_or(0.0, |v| v as f32);

    ZoneShade {
        sun_direction,
        ambient_direction,
        specular_direction,
        sun: linear_rgb(shade.sun, shade.sun_scale),
        ambient: linear_rgb(shade.sky, shade.sky_scale),
        ambient_unscaled: linear_rgb(shade.sky, 1.0),
        shade: linear_rgb(shade.shade, shade.shade_scale),
        ground: linear_rgb(secondary_ground, shade.ground_scale),
        specular: linear_rgb(shade.specular, 1.0),
        fog: linear_rgb(shade.fog, 1.0),
        fog_start: shade.fog_start as f32,
        fog_end: shade.fog_end as f32,
        height_fog_color: linear_rgb(height_fog_rgb, 1.0),
        height_fog_density,
        height_fog_scroll0: [scroll0_u, scroll0_v],
        height_fog_scroll1: [scroll1_u, scroll1_v],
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
        let (sy, cy) = libm::sincos(libm::fma(23.0_f64, DEG_TO_RAD, 0.0));
        assert!(
            libm::fabs(libm::fma(1.0, f64::from(amb[0]), negate_f64(cy))) < 1e-6,
            "x={}",
            amb[0]
        );
        assert!(
            libm::fabs(libm::fma(1.0, f64::from(amb[1]), negate_f64(sy))) < 1e-6,
            "y={}",
            amb[1]
        );
        assert_eq!(amb[2], 0.0);

        let sun_from_same = to_light_direction(angles, [64.0, 180.0]);
        assert!(
            libm::fabs(libm::fma(
                1.0,
                f64::from(amb[0]),
                f64::from(sun_from_same[0])
            )) < 1e-6
        );
        assert!(
            libm::fabs(libm::fma(
                1.0,
                f64::from(amb[1]),
                f64::from(sun_from_same[1])
            )) < 1e-6
        );

        let fallback = to_ambient_direction(None, [64.0, 180.0]);
        assert_eq!(fallback, to_light_direction(None, [64.0, 180.0]));
        assert!(fallback[2] > 0.8);
    }
}
