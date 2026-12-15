//! Resolve actual build-6997 placements and materials for the fixed cameras.
//! Only the VPK importer runs natively. No pack or image ships in the tree.
use super::*;
mod hud;
#[cfg(feature = "snapshot")]
pub mod sweep;
use gemdota2_assets::{
    self as a, Link,
    cook::{Install, Plan},
    texture::{Class, Role},
};
use gemdota2_particles as fx;
use glam::{
    Mat3, Mat4, Vec3,
    camera::rh::{proj::directx, view::look_at_mat4},
};
use heatel::{Resource, world::WorldDescriptors};
use heatel_dota::world::DotaEnvironment;

fn environment(root: &std::path::Path) -> (DotaEnvironment, f32) {
    let dir = heatel::DirSource::new(root);
    let base = heatel::Vpk::open(&dir, "pak01_dir.vpk").unwrap();
    let map = heatel::Vpk::open(&dir, "maps/dota.vpk").unwrap();
    let path = "maps/dota/world.vwrld_c";
    let packages = [&map, &base];
    let keys = heatel::world::EntityKeyTable::with_defaults(&["MinExposure", "MaxExposure"]);
    let lumps = heatel::world::active_entity_lumps_with_keys(&dir, &packages, path, &keys).unwrap();
    let mut controllers = lumps
        .iter()
        .flat_map(|l| &l.entities)
        .filter(|e| e.get("classname").and_then(|c| c.as_str()) == Some("env_tonemap_controller"));
    let controller = controllers.next().unwrap();
    assert!(
        controllers.next().is_none(),
        "need active tonemap selection"
    );
    let exposure = |key| controller.get(key).unwrap().as_f64().unwrap() as f32;
    let fixed = exposure("MinExposure");
    assert_eq!(fixed, exposure("MaxExposure"), "need adaptive exposure");
    (DotaEnvironment::read(&dir, &packages, path).unwrap(), fixed)
}

use std::{collections::BTreeMap, env, path::PathBuf};

pub const CAPTURES: [(&str, &str); 2] = [
    ("03a_terrain_river_vision_16x9_dpr1", "frame_000030"),
    ("01_terrain_day_mid_16x9_dpr1", "frame_000035"),
];

pub fn golden(index: usize, suffix: &str) -> PathBuf {
    let (scene, frame) = CAPTURES[index];
    PathBuf::from(env::var_os("GEMDOTA_GOLDENS").expect("set GEMDOTA_GOLDENS"))
        .join(scene)
        .join("dota")
        .join(format!("{frame}.{suffix}"))
}

fn fixed(n: f32) -> i32 {
    let scaled = (n * 65536.).round();
    assert!(
        (-2147483648.0..2147483648.0).contains(&scaled),
        "fixture coordinate out of Q16.16 range after transform"
    );
    scaled as i32
}
fn linear(n: f32) -> f32 {
    if n <= 0.04045 {
        n / 12.92
    } else {
        libm::powf((n + 0.055) / 1.055, 2.4)
    }
}

fn camera(index: usize, world: &DotaEnvironment, exposure: f32) -> View {
    let metadata: serde_json::Value =
        serde_json::from_slice(&std::fs::read(golden(index, "json")).unwrap()).unwrap();
    camera_from_frame(&metadata, world, exposure)
}

fn camera_from_frame(metadata: &serde_json::Value, world: &DotaEnvironment, exposure: f32) -> View {
    let [width, height]: [u32; 2] =
        serde_json::from_value(metadata["physical_size"].clone()).unwrap();
    let camera = &metadata["camera"];
    let point = |key: &str| {
        Vec3::from_array(std::array::from_fn(|i| {
            camera[key][i].as_f64().unwrap() as f32
        }))
    };
    let eye = point("eye");
    // Camera height can be clamped or follow terrain. Some capture targets
    // are requested points, so reconstruct the look ray from the recorded eye.
    let scalar = |name: &str| camera[name].as_f64().unwrap() as f32;
    let pitch = scalar("pitch").to_radians();
    let yaw = scalar("yaw").to_radians();
    let forward = Vec3::new(
        libm::cosf(yaw) * libm::cosf(pitch),
        libm::sinf(yaw) * libm::cosf(pitch),
        -libm::sinf(pitch),
    );
    let center = eye + forward * scalar("distance");
    assert_eq!(camera["fov"].as_f64(), Some(75.));
    // The build 6997 camera probe measured 829.28 px focal length at 1080p.
    let lens = directx::perspective(
        2. * libm::atanf(540_f32 / 829.28),
        width as f32 / height as f32,
        50.,
        20000.,
    );
    let profile = world.lighting.as_ref().unwrap();
    let period = match scalar("time_of_day") {
        0.5 => 0,
        0.0 => 1,
        other => panic!("need authored day/night transition weight at {other}"),
    };
    let zones = profile
        .zones
        .iter()
        .zip(&world.zones)
        .map(|(z, env)| {
            let weight = z.weight_at([center.x as f64, center.y as f64]) as f32;
            let shade = if period == 0 { z.day } else { z.night };
            (weight, shade, env)
        })
        .collect::<Vec<_>>();
    let total = zones.iter().map(|z| z.0).sum::<f32>();
    assert!(total > 0., "no active lighting zone");
    let mut sun = Vec3::ZERO;
    let mut ambient = Vec3::ZERO;
    let mut direction = Vec3::ZERO;
    let mut spec_dir = Vec3::ZERO;
    let mut sky_dir = Vec3::ZERO;
    let mut darkness = 0.;
    let mut environment = Environment {
        fog_exponent: profile.fog_exponent as f32,
        ..Default::default()
    };
    for (weight, z, source) in zones {
        let w = weight / total;
        let rgb = |c: [f64; 3]| Vec3::from_array(c.map(|v| linear(v as f32 / 255.))) * w;
        let add = |dst: &mut [f32; 3], v: Vec3| *dst = (Vec3::from_array(*dst) + v).to_array();
        let ray = |a: Option<heatel::world::LightAngles>, [pitch, yaw]: [f64; 2]| {
            Vec3::from_array(
                a.unwrap_or(heatel::world::LightAngles([pitch, yaw, 0.]))
                    .direction()
                    .map(|v| -v as f32),
            ) * w
        };
        direction += ray(source.sun_angles[period], profile.sun_dir);
        spec_dir += ray(source.specular_angles[period], profile.spec_dir);
        sky_dir += ray(source.ambient_angles[period], profile.sun_dir);
        add(&mut environment.sky_tint, rgb(z.sky_tint));
        sun += rgb(z.sun) * z.sun_scale as f32;
        ambient += rgb(z.sky) * z.sky_scale as f32;
        add(&mut environment.shade, rgb(z.shade) * z.shade_scale as f32);
        add(
            &mut environment.ground,
            rgb(z.shade) * z.ground_scale as f32,
        );
        add(&mut environment.specular, rgb(z.specular));
        add(&mut environment.distance_fog, rgb(z.fog));
        add(
            &mut environment.veil_tint,
            Vec3::from_array(z.veil_cast.map(|x| x as f32 / 255.)) * w,
        );
        environment.fog_start += z.fog_start as f32 * w;
        environment.fog_end += z.fog_end as f32 * w;
        darkness += z.veil_darkness as f32 * w;
    }
    let direction = direction.normalize();
    environment.specular_direction = spec_dir.normalize().to_array();
    environment.ambient_direction = sky_dir.normalize().to_array();
    let [lo, hi] = world.fog_of_war.bounds.expect("authored map bounds");
    let shadow = directx::orthographic(-2400., 2400., -2400., 2400., 1., 10000.);
    View {
        view_projection: (lens * look_at_mat4(eye, center, Vec3::Z)).to_cols_array_2d(),
        light_projection: (shadow * look_at_mat4(center + direction * 5000., center, Vec3::Z))
            .to_cols_array_2d(),
        eye: eye.to_array().map(fixed),
        light_direction: direction.to_array(),
        sun: sun.to_array(),
        ambient: ambient.to_array(),
        environment: Some(environment),
        fog_bounds: [
            lo[0] as f32,
            lo[1] as f32,
            (hi[0] - lo[0]) as f32,
            (hi[1] - lo[1]) as f32,
        ],
        fog_light: darkness.recip(),
        exposure,
        sample: Sample::END,
    }
}

#[derive(Default)]
struct Shape {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}
type Shapes = BTreeMap<String, Shape>;
fn source([y, z, x]: [f32; 3]) -> Vec3 {
    Vec3::new(x, y, z)
}

fn clip(view: Mat4, p: Vec3) -> u8 {
    let [x, y, z, w] = (view * p.extend(1.)).to_array();
    u8::from(x < -w)
        | (u8::from(x > w) << 1)
        | (u8::from(y < -w) << 2)
        | (u8::from(y > w) << 3)
        | (u8::from(z < 0.) << 4)
        | (u8::from(z > w) << 5)
}

fn append(
    shape: &mut Shape,
    v: &heatel::vertices::Vertices,
    indices: &[u32],
    xf: Mat4,
    tint: [f32; 4],
    views: &[Mat4],
) {
    let normal = Mat3::from_mat4(xf).inverse().transpose();
    let flip = normal.determinant() < 0.;
    let column = |name: &str| v.extra.iter().find(|e| e.name == name).map(|a| &a.values);
    let weights = column("_TEXCOORD_1");
    let softness = column("_TEXCOORD_2");
    let paint = column("_TEXCOORD_3").or_else(|| column("COLOR_0"));
    let mut remap = vec![u32::MAX; v.len()];
    for &[a, b, c] in indices.as_chunks::<3>().0 {
        let tri = if flip { [a, c, b] } else { [a, b, c] };
        let positions = tri.map(|i| xf.transform_point3(source(v.positions[i as usize]) / 0.0254));
        if !views.is_empty()
            && views.iter().all(|&m| {
                let [x, y, z] = positions.map(|p| clip(m, p));
                x & y & z != 0
            })
        {
            continue;
        }
        for (i, p) in tri.into_iter().zip(positions) {
            let index = i as usize;
            if remap[index] == u32::MAX {
                let n = v.normals.as_ref().map_or(Vec3::Z, |ns| source(ns[index]));
                let t = v.tangents.as_ref().map_or([0., 0., 1., 1.], |ts| ts[index]);
                let tangent = (normal * source([t[0], t[1], t[2]])).normalize_or(Vec3::X);
                let mut color = tint;
                if let Some(paint) = paint {
                    for (k, c) in color[..3].iter_mut().enumerate() {
                        *c *= linear(paint[index][k]);
                    }
                    color[3] *= paint[index][3];
                }
                let mut joints = [0; 8];
                let mut influences = [0.; 8];
                if views.is_empty() {
                    for (k, skin) in [v.skin.as_ref(), v.skin_secondary.as_ref()]
                        .into_iter()
                        .enumerate()
                    {
                        if let Some(skin) = skin {
                            joints[k * 4..k * 4 + 4].copy_from_slice(&skin.joints[index]);
                            influences[k * 4..k * 4 + 4].copy_from_slice(&skin.weights[index]);
                        }
                    }
                }
                let mut total = 0.;
                let mut last = 0;
                let skin = influences.map(|x| {
                    total += x;
                    let q = (total * 32768.).round() as u16;
                    let w = q - last;
                    last = q;
                    w
                });
                remap[index] = shape.vertices.len() as u32;
                shape.vertices.push(Vertex {
                    position: p.to_array().map(fixed),
                    normal: (normal * n).normalize_or(Vec3::Z).to_array(),
                    tangent: tangent.extend(if flip { -t[3] } else { t[3] }).to_array(),
                    uv: v.uvs.first().map_or([0.; 2], |u| u[index]),
                    joints,
                    weights: skin,
                    blend: weights.map_or([0.; 4], |a| a[index]),
                    softness: softness.map_or([0.5; 4], |a| a[index]),
                    paint: color,
                });
            }
            shape.indices.push(remap[index]);
        }
    }
}

fn map_geometry(install: &Install, world: &WorldDescriptors, views: &[View]) -> Shapes {
    let views: Vec<_> = views
        .iter()
        .map(|v| Mat4::from_cols_array_2d(&v.view_projection))
        .collect();
    let mut placements = BTreeMap::new();
    for prop in &world.geometry.placements {
        placements
            .entry(&prop.model)
            .or_insert_with(Vec::new)
            .push(prop);
    }
    let mut shapes = Shapes::new();
    let lumps = install.entities("maps/dota/world.vwrld_c").unwrap();
    let mut skipped = 0;
    for (path, group) in placements {
        let Ok(bytes) = install.read(&format!("{path}_c")) else {
            skipped += group.len();
            continue;
        };
        let body = |p: &heatel::world::WorldPropPlacement| {
            let heatel::world::PlacementSource::Entity { lump, entity } = p.source else {
                return None;
            };
            let value = lumps[lump].entities[entity].get("body")?;
            value.as_u64().or_else(|| value.as_str()?.parse().ok())
        };
        // The authored body may turn on an otherwise empty default group.
        // Resolve selectors through the asset cooker, retaining the most
        // detailed geometry and the original draw order for placement indices.
        let resource = Resource::parse(&bytes).unwrap();
        let selected = group.iter().any(|p| body(p).is_some());
        let selectors = selected.then(|| a::cook::model(install, path, Class::World).unwrap());
        let model = if selected {
            heatel::Model::read_all_bodygroups(&resource)
        } else {
            heatel::Model::read(&resource)
        };
        let Ok(model) = model else {
            skipped += group.len();
            continue;
        };
        for placement in group {
            let mask = selectors
                .as_ref()
                .map(|m| m.body_mask(body(placement)).unwrap_or(m.default_mask));
            let skin = placement.skin.as_ref().and_then(|name| {
                model
                    .material_groups
                    .iter()
                    .find(|(key, _)| key == name)
                    .or_else(|| model.material_groups.get(name.parse::<usize>().ok()?))
            });
            let [x, y, z] = placement.transform;
            let xf = Mat4::from_cols_array_2d(&[x, y, z, [0., 0., 0., 1.]]).transpose();
            for (mi, mesh) in model.meshes.iter().enumerate() {
                if let (Some(source), Some(mask)) = (&selectors, mask)
                    && let Some(part) = source.meshes.iter().find(|m| m.name == mesh.name)
                    && part.group_mask != 0
                    && part.group_mask & mask == 0
                {
                    continue;
                }
                for (di, draw) in mesh.primitives.iter().enumerate() {
                    if placement.draw_call.is_some_and(|i| mi != 0 || di != i) {
                        continue;
                    }
                    let replacement = placement
                        .material_overrides
                        .iter()
                        .find(|r| r.mesh == mi && r.draw_call.is_none_or(|d| d == di));
                    let mut tint = placement.tint;
                    if let Some(color) = draw.tint {
                        for (c, extra) in tint.iter_mut().zip(color) {
                            *c *= extra;
                        }
                    }
                    if let Some(color) = replacement.and_then(|r| r.linear_tint) {
                        tint[..3].copy_from_slice(&color);
                    }
                    let painted = skin
                        .and_then(|(_, paths)| {
                            let (_, defaults) = model.material_groups.first()?;
                            paths.get(defaults.iter().position(|p| p == &draw.material)?)
                        })
                        .unwrap_or(&draw.material);
                    let material = replacement.map_or(painted, |r| &r.material);
                    append(
                        shapes.entry(material.clone()).or_default(),
                        &mesh.vertices[draw.vertices],
                        &draw.indices,
                        xf,
                        tint,
                        &views,
                    );
                }
            }
        }
    }
    shapes.retain(|_, s| !s.indices.is_empty());
    println!(
        "map placements={} unresolved={} visible materials={} triangles={}",
        world.geometry.placements.len(),
        skipped,
        shapes.len(),
        shapes.values().map(|s| s.indices.len() / 3).sum::<usize>()
    );
    shapes
}

const HEROES: [(&str, &str); 10] = [
    ("axe", "ACT_DOTA_OVERRIDE_ABILITY_1"),
    ("pudge", "ACT_DOTA_ATTACK"),
    ("faceless_void", "ACT_DOTA_CAST_ABILITY_4"),
    ("phoenix", "ACT_DOTA_CAST_ABILITY_5"),
    ("legion_commander", "ACT_DOTA_CAST_ABILITY_4"),
    ("nevermore", "ACT_DOTA_RAZE_1"),
    ("abaddon", "ACT_DOTA_ATTACK"),
    ("crystal_maiden", "ACT_DOTA_ATTACK"),
    ("drow_ranger", "ACT_DOTA_ATTACK"),
    ("hoodwink", "ACT_DOTA_ATTACK"),
];

struct Body {
    bytes: Vec<u8>,
    bones: u32,
    geometry: Shapes,
    slots: Vec<Instance>,
    activity: String,
}

fn bodies(install: &Install) -> Vec<Body> {
    let mut roster = Vec::new();
    for (i, (name, activity)) in HEROES.into_iter().enumerate() {
        let key = format!("npc_dota_hero_{name}");
        let text = install
            .read(&format!("scripts/npc/heroes/{key}.txt"))
            .unwrap();
        let source =
            heatel::keyvalues::parse_ordered(heatel::keyvalues::text(&text).unwrap()).unwrap();
        let path = source
            .get("DOTAHeroes")
            .unwrap()
            .get(&key)
            .unwrap()
            .nonempty("Model")
            .unwrap();
        let side = if i < 5 { -1 } else { 1 };
        let x = (i % 5) as i32 - 2;
        roster.push((
            path.to_owned(),
            activity,
            vec![actor_slot(-250 + x * 158, 250 + side * 130, side)],
        ));
    }
    for (path, side) in [
        (
            "models/creeps/lane_creeps/creep_radiant_melee/radiant_melee.vmdl",
            -1,
        ),
        (
            "models/creeps/lane_creeps/creep_bad_ranged/lane_dire_ranged.vmdl",
            1,
        ),
    ] {
        let slots = (0..12)
            .map(|i| {
                actor_slot(
                    -250 + (i % 6) * 120 - 300,
                    250 + side * (330 + (i / 6) * 90),
                    side,
                )
            })
            .collect();
        roster.push((path.to_owned(), "ACT_DOTA_RUN", slots));
    }
    roster
        .into_iter()
        .map(|(path, activity, slots)| {
            let bytes = install.read(&format!("{path}_c")).unwrap();
            let model = heatel::Model::read(&Resource::parse(&bytes).unwrap()).unwrap();
            let mut geometry = Shapes::new();
            for mesh in &model.meshes {
                for draw in &mesh.primitives {
                    append(
                        geometry.entry(draw.material.clone()).or_default(),
                        &mesh.vertices[draw.vertices],
                        &draw.indices,
                        Mat4::IDENTITY,
                        draw.tint.unwrap_or([1.; 4]),
                        &[],
                    );
                }
            }
            Body {
                bytes,
                bones: model.bones.len() as u32,
                geometry,
                slots,
                activity: activity.to_owned(),
            }
        })
        .collect()
}

fn actor_slot(x: i32, y: i32, side: i32) -> Instance {
    let pose = |dy| Transform {
        origin: [x, y + dy, 128].map(|v| v * 65536),
        facing: if side < 0 { 16384 } else { 49152 },
        ..Transform::IDENTITY
    };
    Instance {
        from: pose(0),
        to: pose(-side * 64),
        radius: 256,
        tint: [1.; 4],
    }
}

impl fx::bridge::Resources for Sources<'_> {
    fn system(&self, path: &str) -> Result<fx::bridge::Decoded, String> {
        let bytes = self
            .0
            .read(&format!("{path}_c"))
            .map_err(|e| e.to_string())?;
        let resource = Resource::parse(&bytes).map_err(|e| e.to_string())?;
        fx::bridge::Decoded::read(&resource).map_err(|e| e.to_string())
    }
    fn resolve(&self, _: fx::bridge::AssetKind, path: &str) -> Option<fx::bridge::AssetId> {
        if !self.0.contains(&format!("{path}_c")) {
            return None;
        }
        let mut table = self.1.borrow_mut();
        let i = table.iter().position(|p| p == path).unwrap_or_else(|| {
            table.push(path.to_string());
            table.len() - 1
        });
        fx::bridge::AssetId::new(i as u32 + 1)
    }
    fn sequence_frames(&self, path: &str) -> Option<Vec<u32>> {
        let data = self.0.read(&format!("{path}_c")).ok()?;
        let texture = heatel::Texture::parse(&data).ok()?;
        Some(
            texture
                .sheet()?
                .sequences
                .iter()
                .map(|s| s.frames.len() as u32)
                .collect(),
        )
    }
}
struct Sources<'a>(&'a Install, std::cell::RefCell<Vec<String>>);
struct Run {
    image: Link<a::Texture>,
    data: Vec<Particle>,
    blend: Blend,
    orientation: SpriteOrientation,
}

fn effects(install: &Install, plan: &mut Plan) -> Vec<Run> {
    use fx::{ControlPoints, CpIndex, CpuParticleSim, EffectId, GameTime, Quat, Start};
    let mut runs = Vec::new();
    let mut unsupported = 0;
    let sources = Sources(install, Default::default());
    for (n, name) in [
        "faceless_void_chronosphere",
        "phoenix_supernova_egg",
        "legion_commander_duel_victory",
        "axe_beserkers_call",
    ]
    .into_iter()
    .enumerate()
    {
        let end = format!("/{name}.vpcf_c");
        let path = install
            .entries()
            .map(|e| e.path())
            .find(|p| p.starts_with("particles/units/heroes/") && p.ends_with(&end))
            .unwrap();
        let tree = fx::bridge::compile(path.trim_end_matches("_c"), &sources).unwrap();
        let mut cp = ControlPoints::default();
        let origin = Vec3::new(-560. + n as f32 * 200., 250., 180.);
        cp.set_transform(CpIndex::ORIGIN, origin, Quat::IDENTITY);
        for (index, value) in [
            (1, Vec3::splat(300.)),
            (2, Vec3::X * 3.),
            (3, Vec3::X * 8.),
            (4, Vec3::X),
            (5, Vec3::ZERO),
            (6, Vec3::X * 150.),
            (7, Vec3::ZERO),
            (60, Vec3::splat(255.)),
            (61, Vec3::ZERO),
            (62, Vec3::ZERO),
        ] {
            cp.set_transform(CpIndex::new(index).unwrap(), value, Quat::IDENTITY);
        }
        let mut sim = CpuParticleSim::new(
            tree.definition,
            Start {
                at: GameTime::from_micros(0),
                id: EffectId::new(n as u64 + 1).unwrap(),
                variation: 0,
                held: true,
            },
            &cp,
        );
        sim.advance(GameTime::from_micros(375000), &cp).unwrap();
        let mut state = fx::gpu::State::default();
        sim.root().render(|b| {
            let heatel::particle::Renderer::Sprites(sprite) = &b.renderer.class else {
                unsupported += 1;
                return;
            };
            let Some(path) = &sprite.look.texture else {
                unsupported += 1;
                return;
            };
            state.capture(b.system);
            let mut rows = Vec::new();
            for sample in b.samples() {
                let Some(original) = state
                    .particles
                    .iter()
                    .take(b.particles.len())
                    .find(|p| u64::from(p.id[0]) | (u64::from(p.id[1]) << 32) == sample.birth)
                else {
                    continue;
                };
                let mut row = *original;
                row.position = sample.position.to_array();
                row.radius = sample.radius;
                row.color = sample
                    .color
                    .to_array()
                    .map(|x| x * sample.paint.map_or(1., |p| p.overbright));
                row.alpha = sample.alpha;
                row.alpha2 = 1.;
                row.rotation = sample.roll;
                rows.push(row);
            }
            if !rows.is_empty() {
                let blend = match sprite.look.blend {
                    heatel::particle::Blend::Add | heatel::particle::Blend::BlendAdd => {
                        Blend::Additive
                    }
                    _ => Blend::Alpha,
                };
                let orientation = match sprite.look.orientation {
                    heatel::particle::Orientation::ScreenZ => SpriteOrientation::ScreenZ,
                    heatel::particle::Orientation::WorldZ => SpriteOrientation::WorldZ,
                    heatel::particle::Orientation::ParticleNormal
                    | heatel::particle::Orientation::ScreenToNormal => {
                        SpriteOrientation::ParticleNormal
                    }
                    _ => SpriteOrientation::Screen,
                };
                runs.push(Run {
                    image: plan.texture(path, Class::Hero, Role::Colour).unwrap(),
                    data: rows,
                    blend,
                    orientation,
                });
            }
        });
        println!(
            "effect {name} live={} gaps={:?}",
            sim.metrics().live,
            tree.coverage.unsupported
        );
    }
    println!(
        "{} sprite groups, {unsupported} other renderer groups",
        runs.len()
    );
    runs
}

pub fn build() -> Fixture {
    let root = PathBuf::from(env::var_os("DOTA_DIR").unwrap());
    let install = Install::open(&root)
        .unwrap()
        .with_core(root.parent().unwrap().join("core"))
        .unwrap()
        .overlay("maps/dota.vpk")
        .unwrap();
    let world = install.world("maps/dota/world.vwrld_c").unwrap();
    let (lighting, exposure) = environment(&root);
    let views = (0..CAPTURES.len())
        .map(|i| camera(i, &lighting, exposure))
        .collect::<Vec<_>>();
    let map = map_geometry(&install, &world, &views);
    let actors = bodies(&install);
    assemble(&install, &lighting, map, actors, views)
}

fn assemble(
    install: &Install,
    lighting: &DotaEnvironment,
    map: Shapes,
    actors: Vec<Body>,
    views: Vec<View>,
) -> Fixture {
    let mut plan = Plan::new(a::Tier::Bc, 0);
    let mut links = BTreeMap::new();
    for (shapes, class) in std::iter::once((&map, Class::World))
        .chain(actors.iter().map(|b| (&b.geometry, Class::Hero)))
    {
        for path in shapes.keys() {
            links.insert(path.clone(), plan.material(path, class).unwrap());
        }
    }
    let runs = if actors.is_empty() {
        Vec::new()
    } else {
        effects(install, &mut plan)
    };
    let dashboard = (!actors.is_empty()).then(|| {
        let display = hud::Display::new(install);
        let icons = display.schedule(install, &mut plan);
        (display, icons)
    });
    let flow = lighting.zones[0].water_flow_map.as_ref().unwrap();
    assert!(
        lighting
            .zones
            .iter()
            .all(|z| z.water_flow_map.as_ref() == Some(flow))
    );
    let flow = plan.texture(flow, Class::World, Role::Data).unwrap();
    let cooked = plan.cook(install, [0; 32]).unwrap();
    println!("absent links {:?}", cooked.missing);
    let pack = a::Pack::open(&cooked.bytes.index, cooked.identity).unwrap();
    let mut assets = a::Assets::new(&pack, a::Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        assets
            .publish(
                pack.decode(req, &cooked.bytes.shards[req.ordinal()])
                    .unwrap(),
            )
            .unwrap();
    }
    drop(cooked);
    let mut surfaces = material::Surfaces::new(&pack, &assets).with_water_flow(flow);
    let mut collect = |shapes: Shapes| {
        shapes
            .into_iter()
            .filter_map(|(path, shape)| match surfaces.bind(links[&path]) {
                Ok(material) => Some(Geometry {
                    material,
                    vertices: shape.vertices,
                    indices: shape.indices,
                }),
                Err(e) => {
                    eprintln!("unresolved {path} {e} tris={}", shape.indices.len() / 3);
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    let world = collect(map);
    let units = actors
        .into_iter()
        .map(|b| Unit {
            activity: b.activity,
            body: b.bytes,
            geometry: collect(b.geometry),
            bones: b.bones,
            slots: b.slots,
        })
        .collect();
    let mut rows = Vec::new();
    let mut sprites = Vec::new();
    for run in runs {
        let (image, _) = surfaces.image(run.image).unwrap();
        let a::AssetState::Ready(t) = assets.get(pack.key(run.image).unwrap()) else {
            unreachable!()
        };
        let uv = t
            .sequences()
            .first()
            .and_then(|s| s.frames.first())
            .and_then(|f| f.images.first())
            .map_or([0., 0., 1., 1.], |i| i.cropped);
        sprites.push(SpriteDraw {
            page: image.page,
            count: run.data.len() as u32,
            uv,
            blend: run.blend,
            orientation: run.orientation,
        });
        rows.extend_from_slice(bytemuck::cast_slice(&run.data));
    }
    let (hud, overlay_pages) = dashboard
        .map(|(display, icons)| display.record(&icons, &pack, &assets))
        .unwrap_or_default();
    let pages: Vec<_> = surfaces
        .pages()
        .map(|p| Texture {
            format: p.format,
            size: p.size,
            display: p.display,
            mips: p.mips,
            layers: p.layers,
            bytes: p.data.to_vec(),
        })
        .collect();
    let materials = surfaces.materials().collect();
    Fixture {
        hud,
        world,
        units,
        pages,
        overlay_pages,
        materials,
        views,
        rows,
        sprites,
    }
}
