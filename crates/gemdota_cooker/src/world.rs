use std::collections::BTreeMap;

use super::{
    Install, Plan,
    camps::camp_boxes,
    catalog::brads,
    cc::bake_vcc_lut_counted,
    fields::{Fields, fixed, wide},
    heightfield::cook_heightfield,
    hud::{MapOverview, parse_overview},
    install::compiled,
    math::{fadd, fmul, fneg, linear_rgb, normalize_255},
    standing::{Placed, UNIT_NAME_KEY},
    textures::{cube_from_faces, decode_vtex_mip0},
};
use crate::Result;
use gemdota_assets::{
    AmbientProp, HeightField, Link, NamedParticle, ParticleSet, Texture, Tier,
    texture::{Class, Role},
    world::{
        Emitter, FowBlocker, LightZone, MapFrame, Point, PointLight, World, WorldLighting,
        ZoneShade, linear_to_srgb_u8,
    },
};
use heatel::{
    Budget,
    kv3::Value as Kv3Value,
    material::{MaterialParameter, Source2Material},
    world::{EntityKeyTable, EntityLump, WorldDescriptors},
};
use heatel_dota::world::{DOTA_ENTITY_KEYS, DotaEnvironment};

/// Exact Source 2 centered -> `dotaoss` simulation coordinate shift derived once at cook time.
const SIM_ORIGIN_SHIFT: i32 = dotaoss_core::rules::MAP_SIZE >> 1;

const DEG_TO_RAD: f64 = 0.017_453_292_519_943_295;
const DEFAULT_ZONE_PREFIX: &str = "[PR#]default_";
/// The kind of effect Dota puts on its maps besides the plain one of the engine.
const MAP_EFFECT_CLASS: &str = "dota_world_particle_system";
const BLOOM_MATERIAL_PATH: &str = "materials/dev/bloom.vmat";
const FOW_CLOUDS_PATH: &str = "materials/dev/fow_clouds_01.vtex";
const DEFAULT_CLOUD_TEXTURE_PATH: &str = "materials/effects/light_clouds_00.vtex";

/// Dota 2 `7.42a` (`build 7029`) runtime cloud-shadow defaults applied by the client when
/// `env_global_light` does not set `dota_no_clouds`.
const STOCK_CLOUD_SCALE: f32 = 8000.0;
const STOCK_CLOUD1_SPEED: f32 = 15.0;
const STOCK_CLOUD2_SPEED: f32 = 10.0;
const STOCK_CLOUD2_ANGLE_RAD: f64 = 1.5;

/// Dota 2 `7.42a` (`build 7029`) default `start_falloff` for deferred point lights when omitted.
const DEFAULT_LIGHT_START_FALLOFF: f64 = 0.5;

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
    "specular_power_day",
    "specular_power_night",
    "specularindependence",
    "specular_independence_day",
    "specular_independence_night",
    "ambient_shadow_amount",
    "shadow_secondary_color_day",
    "shadow_secondary_color_night",
    "height_fog_type",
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
    "fog_flow_map_texture",
    "lightcolor",
    "intensity",
    "radius",
    "start_falloff",
    "enabled",
    "StartDisabled",
    "filename",
    "skyname",
    "angles",
    UNIT_NAME_KEY,
];

#[derive(Default)]
struct WorldExtras<'a> {
    env: Option<&'a DotaEnvironment>,
    lighting: Option<WorldLighting>,
    dropped_unknown_lut_ops: u32,
    map_frame: Option<MapFrame>,
    heightfield: Option<HeightField>,
    ambient: Vec<AmbientProp>,
}

/// The entities a map places, with every key this cooker reads by name.
pub(super) fn entity_lumps(
    install: &Install,
    path: &str,
) -> Result<Vec<heatel::world::EntityLump>> {
    install.entities_with_keys(path, &world_entity_keys())
}

fn world_entity_keys() -> EntityKeyTable {
    let mut names = Vec::with_capacity(DOTA_ENTITY_KEYS.len() + EXTRA_ENTITY_KEYS.len());
    names.extend_from_slice(DOTA_ENTITY_KEYS);
    names.extend_from_slice(EXTRA_ENTITY_KEYS);
    EntityKeyTable::with_defaults(&names)
}

/// An effect that always runs at a place of the map.
fn emitter(
    path: &str,
    set: Link<ParticleSet>,
    origin: [f64; 3],
    angles: [f64; 3],
) -> Result<Emitter> {
    let [pitch, yaw, roll] = angles.map(|angle| brads(angle as f32));
    let path = compiled(path);
    Ok(Emitter {
        effect: NamedParticle { path, set },
        start_active: true,
        origin: triple(origin)?,
        angles: [pitch?, yaw?, roll?],
        control: None,
        by_day: true,
        by_night: true,
        in_fog: true,
    })
}

impl Plan {
    /// Import a map world with its full pre-linearized lighting zones, tonemap exposure,
    /// bloom scale, color-correction 3D LUT, cloud shadows, height fog, deferred point lights,
    /// FoW blockers, trees, camps of neutrals, cooked `MapFrame`, cooked fixed-point `HeightField`,
    /// and entity bodygroup selectors. On a map that is played, units drawn as units are left out,
    /// and what moves by itself is apart from the rest.
    pub fn place_world(&mut self, install: &Install, path: &str) -> Result<World> {
        let mut data = install.world(path)?;
        let lumps = entity_lumps(install, path)?;
        let mut ambient = Vec::new();
        if let Some(units) = self.units_on(path) {
            let placements = &mut data.geometry.placements;
            placements.retain(|placed| Placed::at(&lumps, placed.source, units) != Placed::Unit);
            ambient = self.take_ambient(install, &lumps, placements)?;
        }
        let env = DotaEnvironment::from_lumps(&lumps)?;
        let (lighting, dropped_unknown_lut_ops) = self.cook_lighting(install, &env, &lumps)?;
        let overview = read_map_overview(install, path, self.overview_for(path))?;
        let resolved = resolve_map_frame(&env, &lumps, Some(&data), overview.as_ref());
        let map_frame = resolved.map(|(frame, _)| frame);
        let heightfield = match resolved.zip(map_name_from_world_path(path)) {
            Some(((frame, bounds), map)) => {
                cook_heightfield(install, map, bounds, frame.sim_offset)?
            }
            None => None,
        };
        let extras = WorldExtras {
            env: Some(&env),
            lighting,
            dropped_unknown_lut_ops,
            map_frame,
            heightfield,
            ambient,
        };
        self.place_with(install, &data, &lumps, extras)
    }

    /// The effects of a map, of which only one that `is_played` on has day, night, fog and a camera high
    /// above it all.
    fn emitters(
        &mut self,
        data: &WorldDescriptors,
        lumps: &[EntityLump],
        is_played: bool,
    ) -> Result<Vec<Emitter>> {
        let mut emitters = Vec::new();
        for entry in &data.particles {
            let point = |(index, value)| -> Result<_> {
                let value = triple(value)?;
                Ok(Point { index, value })
            };
            let effect = if is_played {
                self.distant_particle(&entry.effect, Class::World)?
            } else {
                self.particle(&entry.effect, Class::World)?
            };
            emitters.push(Emitter {
                start_active: entry.start_active,
                control: entry.control_point.map(point).transpose()?,
                ..emitter(&entry.effect, effect, entry.origin, entry.angles)?
            });
        }
        let entities = lumps.iter().flat_map(|lump| &lump.entities);
        let of_map = |own: &&Kv3Value| own.text("classname") == Some(MAP_EFFECT_CLASS);
        for entity in entities.filter(|_| is_played).filter(of_map) {
            emitters.extend(self.map_effect(entity)?);
        }
        Ok(emitters)
    }

    /// What Dota's own kind of map effect tells: also when, and to whom, it shows.
    fn map_effect(&mut self, entity: &Kv3Value) -> Result<Option<Emitter>> {
        let is = |key: &str| {
            let value = entity.get(key).map(Kv3Value::unflagged);
            value.is_some_and(|value| value.as_bool() == Some(true) || value.as_str() == Some("1"))
        };
        let Some(name) = entity.text("effect_name").filter(|name| !name.is_empty()) else {
            return Ok(None);
        };
        let place = |key| entity_vec3(entity, key).ok_or(crate::Error::Invalid("map effect"));
        let effect = self.distant_particle(name, Class::World)?;
        Ok(Some(Emitter {
            start_active: is("start_active"),
            by_day: is("showatday"),
            by_night: is("showatnight"),
            in_fog: is("show_in_fog"),
            ..emitter(name, effect, place("origin")?, place("angles")?)?
        }))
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
            dropped_unknown_lut_ops,
            map_frame,
            heightfield,
            ambient,
        } = extras;
        let mut cooked_chunks = super::chunks::cook_world_chunks(install, self, data, lumps)?;
        cooked_chunks.stats.dropped_unknown_lut_ops = dropped_unknown_lut_ops;
        for node in &data.geometry.nodes {
            let Some(path) = &node.grass else { continue };
            let grass = super::chunks::cook_grass(install, self, path, lumps)?;
            let count = u32::try_from(grass.len()).unwrap_or(u32::MAX);
            cooked_chunks.stats.prop_chunks = cooked_chunks.stats.prop_chunks.saturating_add(count);
            cooked_chunks.chunks.extend(grass);
        }
        let particles = self.emitters(data, lumps, map_frame.is_some())?;
        let (sky, sky_yaw_deg) = self.cook_world_sky(install, data, lumps, env)?;
        let (point_lights, cut_lights) = extract_point_lights(lumps);
        let (fow_blockers, cut_blockers) = extract_fow_blockers(lumps);
        cooked_chunks.stats.truncated_entities = cut_lights.saturating_add(cut_blockers);
        let planted_tree = if cooked_chunks.trees.is_empty() {
            Vec::new()
        } else {
            super::chunks::cook_planted_tree(install, self)?
        };
        let tree_fall = if cooked_chunks.trees.is_empty() {
            None
        } else {
            super::chunks::cook_world_effect(
                install,
                self,
                gemdota_assets::constants::TREE_FALL_PARTICLE,
            )?
        };
        let camps = camp_boxes(
            install,
            lumps,
            map_frame.map_or([0, 0], |frame| frame.sim_offset),
        )?;
        Ok(World {
            chunks: cooked_chunks.chunks,
            prop_groups: cooked_chunks.prop_groups,
            cook_stats: cooked_chunks.stats,
            water_z: cooked_chunks.water_z,
            particles,
            sky,
            sky_yaw_deg,
            lighting,
            point_lights,
            fow_blockers,
            trees: cooked_chunks.trees,
            planted_tree,
            tree_fall,
            ambient,
            camps,
            map_frame,
            heightfield,
        })
    }

    fn cook_world_sky(
        &mut self,
        install: &Install,
        data: &WorldDescriptors,
        lumps: &[EntityLump],
        env: Option<&DotaEnvironment>,
    ) -> Result<(Option<Link<Texture>>, f32)> {
        if let Some(prefix) = env.and_then(|e| e.reflection_sky.as_deref()) {
            let yaw = find_entity(lumps, "dota_reflection_skybox")
                .and_then(|e| entity_vec3(e, "angles"))
                .map_or(0.0, |a| a[1] as f32);
            if let Some(tex) = cook_reflection_skybox(install, prefix, self.tier())? {
                let link = self.cooked_texture("world/reflection_sky.gd2tex", tex)?;
                return Ok((Some(link), yaw));
            }
        }
        let sky_mat_path = data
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
        if let Some(mat_path) = sky_mat_path.filter(|p| install.contains_resource(p))
            && let Some(tex_path) = read_material_texture_param(install, mat_path, "g_tSkyTexture")?
            && install.contains_resource(&tex_path)
        {
            return Ok((
                Some(self.texture(&tex_path, Class::World, Role::Colour)?),
                0.0,
            ));
        }
        Ok((None, 0.0))
    }

    fn cook_lighting(
        &mut self,
        install: &Install,
        env: &DotaEnvironment,
        lumps: &[EntityLump],
    ) -> Result<(Option<WorldLighting>, u32)> {
        let Some(profile) = env.lighting.as_ref() else {
            return Ok((None, 0));
        };
        if profile.zones.is_empty() {
            return Ok((None, 0));
        }
        let exposure = read_exposure(lumps);
        let bloom_scale = read_bloom_scale(install)?;
        let (color_lut, dropped_unknown_lut_ops) = read_color_lut(install, lumps)?;

        let fog_ctrl = find_entity(lumps, "env_fog_controller");
        let fog_max_density = fog_ctrl
            .and_then(|e| entity_f64(e, "fogmaxdensity"))
            .map_or(1.0, |v| (v as f32).clamp(0.0, 1.0));
        let no_reflection_fog = fog_ctrl
            .and_then(|e| entity_bool(e, "no_reflection_fog"))
            .unwrap_or(false);

        let global_light = find_entity(lumps, "env_global_light");
        let specular_power = global_light
            .and_then(|e| entity_f64(e, "specularpower"))
            .filter(|&v| v > 0.0)
            .map_or(0.0, |v| v as f32);
        let no_clouds = global_light
            .and_then(|e| entity_bool(e, "dota_no_clouds"))
            .unwrap_or(false);
        let cloud_path = (!no_clouds).then(|| {
            global_light
                .and_then(|e| entity_path(e, "texturename"))
                .unwrap_or_else(|| DEFAULT_CLOUD_TEXTURE_PATH.to_owned())
        });
        let cloud_texture = self.schedule_world_data_tex(install, cloud_path.as_deref())?;
        let (cloud_scale, cloud1_dir, cloud1_speed, cloud2_dir, cloud2_speed) =
            if cloud_texture.is_some() {
                let (s2, c2) = libm::sincos(STOCK_CLOUD2_ANGLE_RAD);
                (
                    STOCK_CLOUD_SCALE,
                    [1.0, 0.0],
                    STOCK_CLOUD1_SPEED,
                    [c2 as f32, s2 as f32],
                    STOCK_CLOUD2_SPEED,
                )
            } else {
                (0.0, [1.0, 0.0], 0.0, [0.0, 1.0], 0.0)
            };

        let raw_zones: Vec<&Kv3Value> = lumps
            .iter()
            .flat_map(|l| &l.entities)
            .filter(|e| is_default_lightinfo(e))
            .collect();
        let first_zone = raw_zones.first().copied();
        let path_zone_or_global = |key: &str| {
            first_zone
                .and_then(|e| entity_path(e, key))
                .or_else(|| global_light.and_then(|e| entity_path(e, key)))
        };
        let hf_tex0_path = path_zone_or_global("height_fog_texture0");
        let hf_tex1_path = path_zone_or_global("height_fog_texture1");
        let hf_opacity_path = path_zone_or_global("height_fog_textureOpacity")
            .or_else(|| env.zones.first().and_then(|z| z.fog_opacity_map.clone()));
        let hf_flow_path = env
            .zones
            .first()
            .and_then(|z| z.fog_flow_map.clone())
            .or_else(|| path_zone_or_global("fog_flow_map_texture"));
        let fow_clouds_texture = self.schedule_world_data_tex(install, Some(FOW_CLOUDS_PATH))?;
        let height_fog_texture0 = self.schedule_world_data_tex(install, hf_tex0_path.as_deref())?;
        let height_fog_texture1 = self.schedule_world_data_tex(install, hf_tex1_path.as_deref())?;
        let height_fog_opacity_map =
            self.schedule_world_data_tex(install, hf_opacity_path.as_deref())?;
        let height_fog_flow_map = self.schedule_world_data_tex(install, hf_flow_path.as_deref())?;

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
                        global_light,
                        "day",
                        to_light_direction(sun_angles[0], profile.sun_dir),
                        to_ambient_direction(ambient_angles[0], profile.sun_dir),
                        to_light_direction(specular_angles[0], profile.spec_dir),
                    ),
                    night: convert_shade(
                        zone.night,
                        raw,
                        global_light,
                        "night",
                        to_light_direction(sun_angles[1], profile.sun_dir),
                        to_ambient_direction(ambient_angles[1], profile.sun_dir),
                        to_light_direction(specular_angles[1], profile.spec_dir),
                    ),
                }
            })
            .collect();

        Ok((
            Some(WorldLighting {
                zones,
                fog_exponent: profile.fog_exponent as f32,
                fog_max_density,
                no_reflection_fog,
                turn_secs: profile.turn_secs as f32,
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
                height_fog_flow_map,
            }),
            dropped_unknown_lut_ops,
        ))
    }

    fn schedule_world_data_tex(
        &mut self,
        install: &Install,
        path: Option<&str>,
    ) -> Result<Option<Link<Texture>>> {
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
) -> Result<Option<MapOverview>> {
    let overview_path = map_name_from_world_path(world_path)
        .map(|map_name| format!("resource/overviews/{map_name}.txt"));
    if let Some(bytes) = override_bytes {
        let path = overview_path.unwrap_or_else(|| format!("{world_path} overview"));
        return parse_overview(bytes)
            .map(Some)
            .map_err(|source| crate::Error::Import {
                path,
                source: Box::new(source),
            });
    }
    let Some(overview_path) = overview_path else {
        return Ok(None);
    };
    if !install.contains(&overview_path) {
        return Ok(None);
    }
    let bytes = install.read(&overview_path)?;
    parse_overview(&bytes)
        .map(Some)
        .map_err(|source| crate::Error::Import {
            path: overview_path,
            source: Box::new(source),
        })
}

pub(super) fn resolve_map_frame(
    env: &DotaEnvironment,
    lumps: &[EntityLump],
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
    let world_bounds = eye_bounds(lumps).map_or(fog_bounds, shift);
    let frame = MapFrame {
        sim_offset,
        world_bounds,
        fog_bounds,
        minimap_bounds,
    };
    frame.validate().ok()?;
    Some((frame, source_fog))
}

/// Where the camera of a map may be, which its `world_bounds` says.
fn eye_bounds(lumps: &[EntityLump]) -> Option<[i32; 4]> {
    let mut entities = lumps.iter().flat_map(|lump| &lump.entities);
    let bounds = entities.find(|entity| {
        entity.get("classname").and_then(Kv3Value::as_str) == Some("world_bounds")
    })?;
    let corner = |key| entity_vec3(bounds, key).map(|corner| corner.map(|axis| axis as f32));
    let [min_x, min_y, _] = corner("min")?;
    let [max_x, max_y, _] = corner("max")?;
    let [min_x, min_y, max_x, max_y] = [min_x, min_y, max_x, max_y].map(|axis| fixed(axis, 0));
    let [min_x, min_y] = [min_x.ok()?, min_y.ok()?];
    let sides = [
        max_x.ok()?.checked_sub(min_x)?,
        max_y.ok()?.checked_sub(min_y)?,
    ];
    let is_area = sides.iter().all(|&side| side > 0);
    is_area.then_some([min_x, min_y, sides[0], sides[1]])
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

pub(super) fn entity_bool(entity: &Kv3Value, key: &str) -> Option<bool> {
    match entity.get(key)?.unflagged() {
        Kv3Value::String(text) => match text.trim() {
            "true" => Some(true),
            "false" => Some(false),
            other => other.parse::<i64>().ok().map(|n| n != 0),
        },
        value => value.as_bool().or_else(|| value.as_i64().map(|n| n != 0)),
    }
}

pub(super) fn entity_vec3(entity: &Kv3Value, key: &str) -> Option<[f64; 3]> {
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

fn read_material_texture_param(
    install: &Install,
    mat_path: &str,
    param: &str,
) -> Result<Option<String>> {
    install.resource(mat_path, |resource| {
        let mat = Source2Material::read(resource, &mut Budget::new(4 << 20))?;
        Ok(mat
            .parameters()
            .find_map(|(name, value)| match (name, value) {
                (n, MaterialParameter::Texture(path)) if n == param && !path.is_empty() => {
                    Some(path.to_owned())
                }
                _ => None,
            }))
    })
}

/// Cook a Source 2 6-face reflection skybox (`dota_reflection_skybox`, e.g.
/// `materials/skybox/sky_tintable_01{ft,bk,up,dn,lf,rt}.vmat`) into one 6-face
/// sRGB cubemap `Texture` ordered `(+X=ft, -X=bk, +Y=up, -Y=dn, +Z=lf, -Z=rt)`
/// to match Source 2 Z-up sampling (`vec3f(rot.x, rot.z, rot.y)`).
fn cook_reflection_skybox(install: &Install, prefix: &str, tier: Tier) -> Result<Option<Texture>> {
    const SUFFIXES: [&str; 6] = ["ft", "bk", "up", "dn", "lf", "rt"];
    enum FaceSource {
        Pixels(Vec<u8>),
        Solid([u8; 4]),
    }
    let mut decoded = Vec::with_capacity(6);
    let mut extent: Option<u32> = None;
    for suffix in SUFFIXES {
        let mat_path = format!("{prefix}{suffix}.vmat");
        if !install.contains_resource(&mat_path) {
            return Ok(None);
        }
        let (solid, tint, color_tex) = install.resource(&mat_path, |resource| {
            let mat = Source2Material::read(resource, &mut Budget::new(4 << 20))?;
            let mut solid = false;
            let mut tint = [1.0_f64; 3];
            let mut color_tex: Option<String> = None;
            for (name, value) in mat.parameters() {
                match (name, value) {
                    ("F_SOLID_COLOR", MaterialParameter::Int(v)) => solid = v != 0,
                    ("g_vColorTint", MaterialParameter::Vector(v)) => {
                        tint = [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])];
                    }
                    ("g_tColor", MaterialParameter::Texture(path)) if !path.is_empty() => {
                        color_tex = Some(path.to_owned());
                    }
                    _ => {}
                }
            }
            Ok((solid, tint, color_tex))
        })?;
        if !solid
            && let Some(tex_path) = color_tex
            && install.contains_resource(&tex_path)
        {
            let raw = install.read(&compiled(&tex_path))?;
            let (mut rgba, [w, h]) = decode_vtex_mip0(&raw)?;
            if w != h || w == 0 {
                return Ok(None);
            }
            if let Some(prev) = extent {
                if prev != w {
                    return Ok(None);
                }
            } else {
                extent = Some(w);
            }
            if tint.iter().any(|&c| libm::fabs(fadd(c, -1.0)) > 1e-4) {
                for px in rgba.as_chunks_mut::<4>().0 {
                    for k in 0..3 {
                        let s = fmul(f64::from(px[k]), tint[k].clamp(0.0, 1.0));
                        px[k] = libm::round(s.clamp(0.0, 255.0)) as u8;
                    }
                }
            }
            decoded.push(FaceSource::Pixels(rgba));
        } else {
            decoded.push(FaceSource::Solid([
                linear_to_srgb_u8(tint[0]),
                linear_to_srgb_u8(tint[1]),
                linear_to_srgb_u8(tint[2]),
                255,
            ]));
        }
    }
    let side = extent.unwrap_or(4);
    let mut faces: [Vec<u8>; 6] = std::array::from_fn(|_| Vec::new());
    for (slot, src) in faces.iter_mut().zip(decoded) {
        *slot = match src {
            FaceSource::Pixels(rgba) => rgba,
            FaceSource::Solid(px) => {
                let mut buf = Vec::with_capacity((side * side * 4) as usize);
                for _ in 0..(side * side) {
                    buf.extend_from_slice(&px);
                }
                buf
            }
        };
    }
    Ok(Some(cube_from_faces(
        faces,
        side,
        tier,
        Class::World,
        true,
    )?))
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

fn read_bloom_scale(install: &Install) -> Result<f32> {
    if !install.contains_resource(BLOOM_MATERIAL_PATH) {
        return Ok(0.0);
    }
    install.resource(BLOOM_MATERIAL_PATH, |resource| {
        let mat = Source2Material::read(resource, &mut Budget::new(4 << 20))?;
        let scale = mat
            .parameters()
            .find_map(|(name, value)| match (name, value) {
                ("g_flBloomScale", MaterialParameter::Float(v)) if v.is_finite() && v >= 0.0 => {
                    Some(v)
                }
                _ => None,
            })
            .unwrap_or(0.0);
        Ok(scale)
    })
}

fn read_color_lut(install: &Install, lumps: &[EntityLump]) -> Result<(Option<Vec<u8>>, u32)> {
    let Some(filename) = lumps
        .iter()
        .flat_map(|l| &l.entities)
        .filter(|e| entity_str(e, "classname") == Some("color_correction"))
        .filter(|e| entity_bool(e, "StartDisabled") != Some(true))
        .find_map(|e| entity_str(e, "filename").filter(|s| !s.is_empty()))
    else {
        return Ok((None, 0));
    };
    let path = filename.replace('\\', "/");
    if !install.contains(&path) {
        return Ok((None, 0));
    }
    let bytes = install.read(&path)?;
    let (lut, unknown_ops) = bake_vcc_lut_counted(&bytes)?;
    Ok((Some(lut), unknown_ops))
}

fn extract_point_lights(lumps: &[EntityLump]) -> (Vec<PointLight>, u32) {
    let mut raw: Vec<([f32; 3], [f32; 3], f32, f32)> = Vec::new();
    for entity in lumps.iter().flat_map(|l| &l.entities) {
        let Some(class) = entity_str(entity, "classname") else {
            continue;
        };
        if class != "env_deferred_light_client_only" && class != "env_deferred_light" {
            continue;
        }
        if entity_bool(entity, "StartDisabled") == Some(true)
            || entity_bool(entity, "enabled") == Some(false)
        {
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
        let start_falloff = entity_f64(entity, "start_falloff")
            .unwrap_or(DEFAULT_LIGHT_START_FALLOFF)
            .clamp(0.0, 1.0) as f32;
        let color_srgb = entity_vec3(entity, "lightcolor").unwrap_or([255.0; 3]);
        let color = linear_rgb(color_srgb, intensity);
        if color.iter().all(|&c| c <= 0.0) {
            continue;
        }
        raw.push((
            [origin[0] as f32, origin[1] as f32, origin[2] as f32],
            color,
            radius as f32,
            start_falloff,
        ));
    }
    raw.sort_by(|a, b| {
        a.0[0]
            .total_cmp(&b.0[0])
            .then_with(|| a.0[1].total_cmp(&b.0[1]))
            .then_with(|| a.0[2].total_cmp(&b.0[2]))
            .then_with(|| a.2.total_cmp(&b.2))
            .then_with(|| a.3.total_cmp(&b.3))
            .then_with(|| a.1[0].total_cmp(&b.1[0]))
            .then_with(|| a.1[1].total_cmp(&b.1[1]))
            .then_with(|| a.1[2].total_cmp(&b.1[2]))
    });
    let truncated = u32::try_from(raw.len().saturating_sub(4096)).unwrap_or(u32::MAX);
    raw.truncate(4096);
    let lights = raw
        .into_iter()
        .enumerate()
        .map(|(idx, (origin, color, radius, start_falloff))| PointLight {
            id: idx as u32,
            origin,
            color,
            radius,
            start_falloff,
        })
        .collect();
    (lights, truncated)
}

fn extract_fow_blockers(lumps: &[EntityLump]) -> (Vec<FowBlocker>, u32) {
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
    let truncated = u32::try_from(nodes.len().saturating_sub(4096)).unwrap_or(u32::MAX);
    nodes.truncate(4096);
    let mut by_name: BTreeMap<String, u32> = BTreeMap::new();
    for (idx, (_, name, _)) in nodes.iter().enumerate() {
        if let Some(name) = name {
            by_name.entry(name.clone()).or_insert(idx as u32);
        }
    }
    let blockers = nodes
        .into_iter()
        .map(|(origin, _, next)| FowBlocker {
            origin,
            next: next.and_then(|target| by_name.get(&target).copied()),
        })
        .collect();
    (blockers, truncated)
}

/// Convert Source 2 `[pitch, yaw, roll]` light angles into a unit vector pointing
/// **toward** the light source (`+Z` upward for downward rays).
fn to_light_direction(angles: Option<heatel::world::LightAngles>, fallback: [f64; 2]) -> [f32; 3] {
    let [pitch_deg, yaw_deg, _] = angles.map_or([fallback[0], fallback[1], 0.0], |a| a.0);
    if !pitch_deg.is_finite() || !yaw_deg.is_finite() {
        return [0.0, 0.0, 1.0];
    }
    let (sp, cp) = libm::sincos(fmul(pitch_deg, DEG_TO_RAD));
    let (sy, cy) = libm::sincos(fmul(yaw_deg, DEG_TO_RAD));
    let dir = [
        fneg(fmul(cp, cy)) as f32,
        fneg(fmul(cp, sy)) as f32,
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
    let (sp, cp) = libm::sincos(fmul(pitch_deg, DEG_TO_RAD));
    let (sy, cy) = libm::sincos(fmul(yaw_deg, DEG_TO_RAD));
    let dir = [fmul(cp, cy) as f32, fmul(cp, sy) as f32, fneg(sp) as f32];
    if dir.iter().all(|v| v.is_finite()) && dir.iter().any(|&v| v != 0.0) {
        dir
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn convert_shade(
    shade: heatel_dota::world::ZoneShade,
    raw: Option<&Kv3Value>,
    global_light: Option<&Kv3Value>,
    time: &str,
    sun_direction: [f32; 3],
    ambient_direction: [f32; 3],
    specular_direction: [f32; 3],
) -> ZoneShade {
    let f64_zone_or_global = |key: &str| {
        raw.and_then(|e| entity_f64(e, key))
            .or_else(|| global_light.and_then(|e| entity_f64(e, key)))
    };
    let secondary_ground = raw
        .and_then(|e| entity_vec3(e, &format!("shadow_secondary_color_{time}")))
        .unwrap_or(shade.shade);
    let specular_power = raw
        .and_then(|e| entity_f64(e, &format!("specular_power_{time}")))
        .filter(|&v| v > 0.0)
        .or_else(|| {
            global_light
                .and_then(|e| entity_f64(e, "specularpower"))
                .filter(|&v| v > 0.0)
        })
        .map_or(0.0, |v| v as f32);
    let specular_independence = raw
        .and_then(|e| entity_f64(e, &format!("specular_independence_{time}")))
        .or_else(|| global_light.and_then(|e| entity_f64(e, "specularindependence")))
        .map_or(0.0, |v| (v as f32).clamp(0.0, 1.0));
    let ambient_shadow_amount =
        f64_zone_or_global("ambient_shadow_amount").map_or(0.0, |v| (v as f32).clamp(0.0, 1.0));
    let height_fog_rgb = raw
        .and_then(|e| {
            entity_vec3(e, &format!("height_fog_color_{time}"))
                .or_else(|| entity_vec3(e, &format!("fog_height_color_{time}")))
                .or_else(|| entity_vec3(e, &format!("fog_hight_color_{time}")))
        })
        .unwrap_or([0.0; 3]);
    let height_fog_density = raw
        .and_then(|e| entity_f64(e, &format!("height_fog_density_{time}")))
        .map_or(0.0, |v| (v as f32).max(0.0));
    let height_fog_max_z = f64_zone_or_global("height_fog_max_z").map_or(0.0, |v| v as f32);
    let height_fog_falloff =
        f64_zone_or_global("height_fog_falloff").map_or(0.0, |v| (v as f32).max(0.0));
    let height_fog_exclusion_inner_radius = f64_zone_or_global("height_fog_exclusion_inner_radius")
        .map_or(0.0, |v| (v as f32).max(0.0));
    let height_fog_exclusion_height_bias =
        f64_zone_or_global("height_fog_exclusion_height_bias").map_or(0.0, |v| v as f32);
    let height_fog_scale = [
        f64_zone_or_global("height_fog_scale0").map_or(0.0, |v| (v as f32).max(0.0)),
        f64_zone_or_global("height_fog_scale1").map_or(0.0, |v| (v as f32).max(0.0)),
    ];
    let height_fog_rotation = [
        f64_zone_or_global("height_fog_rotation0").map_or(0.0, |v| v as f32),
        f64_zone_or_global("height_fog_rotation1").map_or(0.0, |v| v as f32),
    ];
    let height_fog_type = u8::from(f64_zone_or_global("height_fog_type").is_some_and(|v| v >= 0.5));
    let scroll = |axis: &str| {
        raw.and_then(|e| entity_f64(e, &format!("height_fog_scroll{axis}_{time}")))
            .map_or(0.0, |v| v as f32)
    };
    let shadow_ambient = f64::from(gemdota_assets::constants::SHADOW_AMBIENT_LIGHT_SCALE);
    let shadow_ambient_scale = fmul(shade.ground_scale, shadow_ambient);

    ZoneShade {
        sun_direction,
        ambient_direction,
        specular_direction,
        sun: linear_rgb(shade.sun, shade.sun_scale),
        sun_scale: if shade.sun_scale.is_finite() && shade.sun_scale > 0.0 {
            shade.sun_scale as f32
        } else {
            0.0
        },
        ambient: linear_rgb(shade.sky, fmul(shade.sky_scale, shadow_ambient)),
        ambient_unscaled: linear_rgb(shade.sky, 1.0),
        shade: linear_rgb(shade.shade, shadow_ambient_scale),
        shade_unscaled: linear_rgb(shade.shade, 1.0),
        ground: linear_rgb(secondary_ground, shadow_ambient_scale),
        specular: linear_rgb(shade.specular, 1.0),
        specular_power,
        specular_independence,
        ambient_shadow_amount,
        fog: linear_rgb(shade.fog, 1.0),
        fog_start: shade.fog_start as f32,
        fog_end: shade.fog_end as f32,
        height_fog_color: linear_rgb(height_fog_rgb, 1.0),
        height_fog_density,
        height_fog_max_z,
        height_fog_falloff,
        height_fog_exclusion_inner_radius,
        height_fog_exclusion_height_bias,
        height_fog_scale,
        height_fog_rotation,
        height_fog_type,
        height_fog_scroll0: [scroll("0U"), scroll("0V")],
        height_fog_scroll1: [scroll("1U"), scroll("1V")],
        veil_darkness: shade.veil_darkness as f32,
        veil_tint: normalize_255(shade.veil_cast),
        sky_tint: linear_rgb(shade.sky_tint, 1.0),
    }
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
        let (sy, cy) = libm::sincos(fmul(23.0_f64, DEG_TO_RAD));
        assert!(
            libm::fabs(fadd(f64::from(amb[0]), fneg(cy))) < 1e-6,
            "x={}",
            amb[0]
        );
        assert!(
            libm::fabs(fadd(f64::from(amb[1]), fneg(sy))) < 1e-6,
            "y={}",
            amb[1]
        );
        assert_eq!(amb[2], 0.0);

        let sun_from_same = to_light_direction(angles, [64.0, 180.0]);
        assert!(libm::fabs(fadd(f64::from(amb[0]), f64::from(sun_from_same[0]))) < 1e-6);
        assert!(libm::fabs(fadd(f64::from(amb[1]), f64::from(sun_from_same[1]))) < 1e-6);

        let fallback = to_ambient_direction(None, [64.0, 180.0]);
        assert_eq!(fallback, to_light_direction(None, [64.0, 180.0]));
        assert!(fallback[2] > 0.8);
    }

    /// Where the eye of the camera may be over a map with these `world_bounds` and `fog`.
    fn eye_bounds_of(min: &str, max: &str, fog: [i32; 4]) -> [i32; 4] {
        let entity = [("classname", "world_bounds"), ("min", min), ("max", max)];
        let lumps = [EntityLump {
            entities: vec![heatel::kv3::Object::from(entity).into()],
            children: Vec::new(),
        }];
        let overview = MapOverview {
            material: None,
            simple_material: None,
            source_bounds: fog,
        };
        let frame = resolve_map_frame(&DotaEnvironment::default(), &lumps, None, Some(&overview));
        frame.unwrap().0.world_bounds
    }

    #[test]
    fn the_camera_reaches_as_far_as_the_world_bounds_of_a_map() {
        let bounds = eye_bounds_of("-100 -200 0", "300 400 0", [0, 0, 64, 64]);
        assert_eq!(bounds, [9116, 9016, 400, 600]);
    }

    #[test]
    fn the_camera_reaches_as_far_as_the_fog_when_the_world_bounds_enclose_nothing() {
        let fog = [0, 0, 64, 64];
        for max in ["300 -300 0", "-300 400 0", "300 -200 0", "-100 400 0"] {
            let bounds = eye_bounds_of("-100 -200 0", max, fog);
            assert_eq!(bounds, [9216, 9216, 64, 64], "{max}");
        }
    }
}
