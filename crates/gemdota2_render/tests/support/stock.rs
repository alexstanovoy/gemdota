//! Native fixture adapter only. Production consumes cooked pages and palettes.
#[path = "install.rs"]
pub mod install;
use gemdota2_render::*;
use glam::{Mat4, Quat, Vec3};
use heatel::{Resource, anim, texture::PixelFormat};
use heatel_dota::material::DotaMaterialExt;
use install::Install;

pub const NAMES: [&str; 5] = [
    "pudge",
    "axe",
    "faceless_void",
    "legion_commander",
    "phoenix",
];
const STEP: i32 = 160;
const UNIT: i32 = 65536;
const EPOCH: Epoch = Epoch::new(1);

pub struct Stock {
    pub bodies: Vec<Body>,
    pub materials: Vec<Material>,
    textures: Vec<Texture>,
}

pub struct Body {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub poses: Vec<Vec<Bone>>,
}

struct Texture {
    data: Vec<u8>,
    size: [u32; 2],
    mips: u32,
    format: PageFormat,
}

fn source([y, z, x]: [f32; 3]) -> [f32; 3] {
    [x, y, z]
}
fn fixed(x: f32) -> i32 {
    (x * UNIT as f32).round() as i32
}

fn weights(values: [f32; 8]) -> [u16; 8] {
    let mut sum = 0.;
    let mut previous = 0;
    values.map(|value| {
        sum += value;
        let scaled = (sum * 32768.).round() as u16;
        let weight = scaled - previous;
        previous = scaled;
        weight
    })
}

fn mesh(model: &heatel::Model) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for mesh in &model.meshes {
        for (index, block) in mesh.vertices.iter().enumerate() {
            let base = vertices.len() as u32;

            let skin = block.skin.as_ref().unwrap();
            for i in 0..block.len() {
                let [ty, tz, tx, w] = block.tangents.as_ref().unwrap()[i];
                let mut joints = [0; 8];
                let mut influences = [0.; 8];
                joints[..4].copy_from_slice(&skin.joints[i]);
                influences[..4].copy_from_slice(&skin.weights[i]);
                if let Some(extra) = &block.skin_secondary {
                    joints[4..].copy_from_slice(&extra.joints[i]);
                    influences[4..].copy_from_slice(&extra.weights[i]);
                }
                vertices.push(Vertex {
                    position: source(block.positions[i]).map(|x| fixed(x / 0.0254)),
                    normal: source(block.normals.as_ref().unwrap()[i]),
                    tangent: [tx, ty, tz, w],
                    uv: block.uvs[0][i],
                    weights: weights(influences),
                    joints,
                    blend: [1., 0., 0., 0.],
                    softness: [0.5; 4],
                    paint: [1.; 4],
                    face: 0,
                });
            }
            for part in mesh.primitives.iter().filter(|p| p.vertices == index) {
                indices.extend(part.indices.iter().map(|i| i + base));
            }
        }
    }
    (vertices, indices)
}

fn key<const N: usize>(keys: &anim::Keys<N>, time: f32, bind: [f32; N]) -> [f32; N] {
    let index = keys
        .times
        .partition_point(|&instant| instant <= time)
        .saturating_sub(1);
    keys.values.get(index).copied().unwrap_or(bind)
}

// Sample actual authored keys, without asking the renderer to choose sequences.
fn poses(model: &heatel::Model, resource: &Resource<'_>) -> Vec<Vec<Bone>> {
    let sequences = anim::read_sequences(resource).unwrap();
    let idle = sequences
        .iter()
        .find(|s| {
            s.frames > 1
                && s.activities
                    .iter()
                    .any(|a| a.name == "ACT_DOTA_IDLE" && a.modifiers.is_empty())
        })
        .expect("default idle");
    let clip = anim::read_clips(resource, &[&idle.name]).unwrap().remove(0);
    let mut bind = Vec::new();
    let mut poses = Vec::new();
    for frame in 0..idle.frames {
        let time = idle.time_of(frame);
        let mut matrices = Vec::new();
        let mut palette = Vec::new();
        for (index, (bone, track)) in model.bones.iter().zip(&clip.tracks).enumerate() {
            let transform = |t: [f32; 3], r: [f32; 4], s: [f32; 3]| {
                let [y, z, x, w] = r;
                Mat4::from_scale_rotation_translation(
                    Vec3::from_array(source(s)),
                    Quat::from_xyzw(x, y, z, w).normalize(),
                    Vec3::from_array(source(t)) / 0.0254,
                )
            };
            if frame == 0 {
                bind.push(
                    bone.parent.map_or(Mat4::IDENTITY, |p| bind[p])
                        * transform(bone.translation, bone.rotation, [bone.scale; 3]),
                );
            }
            let pose = bone.parent.map_or(Mat4::IDENTITY, |p| matrices[p])
                * transform(
                    key(&track.translation, time, bone.translation),
                    key(&track.rotation, time, bone.rotation),
                    key(&track.scale, time, [bone.scale; 3]),
                );
            matrices.push(pose);
            let skin = pose * bind[index].inverse();
            palette.push(Bone(std::array::from_fn(|row| {
                skin.row(row).to_array().map(fixed)
            })));
        }
        assert_eq!(palette.len(), model.bones.len());
        poses.push(palette);
    }
    poses
}

impl Stock {
    pub fn load() -> Self {
        let install = Install::open();
        let mut out = Self {
            bodies: Vec::new(),
            materials: Vec::new(),
            textures: Vec::new(),
        };
        for name in NAMES {
            let bytes = install.model_bytes(name);
            let resource = Resource::parse(&bytes).unwrap();
            let model = heatel::Model::read(&resource).unwrap();
            let mut parts = model.meshes.iter().flat_map(|m| &m.primitives);
            let path = &parts.next().unwrap().material;
            assert!(parts.all(|part| &part.material == path));
            let material = install.material(path);
            let look = material.figure_look().unwrap().unwrap();
            let mut image = |name: &str| {
                let path = &material
                    .textures
                    .iter()
                    .find(|(key, _)| key == name)
                    .unwrap()
                    .1;
                let texture = install.texture(path);
                let meta = texture.meta();
                let page = PageId::new(out.textures.len() as u32);
                use PageFormat as F;
                let format = match (texture.pixel_format(), name) {
                    (PixelFormat::Rgba8, _) => F::Rgba8Unorm,
                    (PixelFormat::Bc1, "g_tColor") => F::Bc1RgbaUnormSrgb,
                    (PixelFormat::Bc3, "g_tColor") => F::Bc3RgbaUnormSrgb,
                    (PixelFormat::Bc1, _) => F::Bc1RgbaUnorm,
                    (PixelFormat::Bc3, _) => F::Bc3RgbaUnorm,
                    (other, _) => panic!("unexpected fixture texture {other:?}"),
                };
                let data = (0..meta.mip_count)
                    .flat_map(|i| texture.mip(i).unwrap().data().iter().copied())
                    .collect();
                out.textures.push(Texture {
                    data,
                    format,
                    size: [meta.width, meta.height],
                    mips: u32::from(meta.mip_count),
                });
                Image { page, layer: 0 }
            };
            let mut mat = Material::unlit(image("g_tColor"));
            mat.surface = Surface::Hero;
            mat.casts_shadow = true;
            mat.double_sided = material.int("F_RENDER_BACKFACES") != 0;
            mat.normal = Some((image("g_tNormal"), NormalPacking::AlphaGreen));
            mat.masks = [Some(image("g_tMasks1")), Some(image("g_tMasks2"))];
            mat.fresnel = Some(image("g_tFresnelWarp"));
            if material.int("F_DIFFUSE_WARP") != 0 {
                mat.diffuse_warp = Some(image("g_tDiffuseWarp"));
            }
            let [warp, _, metal, glow, specular, exponent] = look.blend_full;
            mat.floors = [warp, metal, glow, specular, exponent];
            mat.ambient_scale = look.ambient_scale;
            mat.exponent = look.spec_exp;
            mat.specular = look.spec_color.map(|x| x * look.spec_scale);
            mat.rim = look.rim_color.map(|x| x * look.rim_scale);
            mat.emission = look.glow_tint.map(|x| x * look.glow_scale);
            if material.int("F_ALPHA_TEST") != 0 {
                mat.cutoff = material.float("g_flAlphaTestReference").unwrap_or(0.5);
            }
            out.materials.push(mat);
            let (vertices, indices) = mesh(&model);
            out.bodies.push(Body {
                vertices,
                indices,
                poses: poses(&model, &resource),
            });
        }
        out
    }

    pub fn scene<T>(&self, copies: u32, build: impl FnOnce(&Scene<'_>) -> T) -> T {
        let pages = self
            .textures
            .iter()
            .map(|tex| Page {
                data: &tex.data,
                format: tex.format,
                size: tex.size,
                display: tex.size,
                mips: tex.mips,
                layers: 1,
            })
            .collect::<Vec<_>>();
        let parts = self
            .bodies
            .iter()
            .enumerate()
            .map(|(i, b)| {
                [Part {
                    vertices: &b.vertices,
                    indices: &b.indices,
                    material: MaterialId::new(i as u32),
                    near: 0,
                    far: None,
                }]
            })
            .collect::<Vec<_>>();
        let models = self
            .bodies
            .iter()
            .enumerate()
            .map(|(i, b)| Model {
                capacity: copies,
                bones: b.poses[0].len() as u32,
                faces: 0,
                parts: &parts[i],
            })
            .collect::<Vec<_>>();
        build(&Scene {
            first_sequence: 0,
            epoch: EPOCH,
            pages: &pages,
            materials: &self.materials,
            models: &models,
            overlay: None,
            fog_size: [2, 2],
        })
    }

    pub fn changes(&self, copies: u32, step: usize) -> Vec<Delta<'_>> {
        let mut changes = Vec::new();
        if step == 0 {
            changes.push(Delta::Fog {
                origin: [0, 0],
                size: [2, 2],
                visibility: &[255, 255, 255, 255],
            });
        }
        for (i, body) in self.bodies.iter().enumerate() {
            let pose = &body.poses[step % body.poses.len()];
            for slot in 0..copies {
                let id = InstanceId {
                    model: ModelId::new(i as u32),
                    slot,
                    generation: 1,
                };
                if step != 0 {
                    changes.push(Delta::Palette(id, pose));
                    continue;
                }
                let (columns, rows) = grid(copies);
                let index = slot as i32 * NAMES.len() as i32 + i as i32;
                let x = STEP * (2 * (index % columns) - columns + 1) / 2;
                let y = STEP * (2 * (index / columns) - rows + 1) / 2;
                let transform = |offset| Transform {
                    origin: [(x + offset) * UNIT, y * UNIT, 0],
                    facing: 0,
                    rotation: Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2).to_array(),
                    scale: 1.,
                };
                changes.push(Delta::Spawn(
                    id,
                    Instance {
                        from: transform(-16),
                        to: transform(16),
                        radius: STEP as u16,
                        tint: [1.; 4],
                        cut: None,
                    },
                    pose,
                ));
            }
        }
        changes
    }
}

pub fn publish(renderer: &mut Renderer, sequence: u64, changes: &[Delta<'_>]) {
    renderer
        .apply(Batch {
            epoch: EPOCH,
            sequence,
            changes,
        })
        .unwrap();
}

fn grid(copies: u32) -> (i32, i32) {
    let count = copies * NAMES.len() as u32;
    let columns = ((count * 16 / 9).isqrt().max(5)).min(count);
    (columns as i32, count.div_ceil(columns) as i32)
}

pub fn view(copies: u32, sample: Sample) -> View {
    let (columns, rows) = grid(copies);
    let width = (STEP * columns).max(STEP * rows * 16 / 9) as f32;
    let half = width / 2.;
    let height = half * 9. / 16.;
    let center = Vec3::new(0., 0., 40.);
    let eye = center + Vec3::new(0., -width, width);
    let light = Vec3::new(1., -2., 3.).normalize();
    let projection =
        glam::camera::rh::proj::directx::orthographic(-half, half, -height, height, 1., width * 3.);
    let sun =
        glam::camera::rh::proj::directx::orthographic(-width, width, -width, width, 1., width * 3.);
    View {
        environment: None,
        sample,
        view_projection: (projection * glam::camera::rh::view::look_at_mat4(eye, center, Vec3::Z))
            .to_cols_array_2d(),
        light_projection: (sun
            * glam::camera::rh::view::look_at_mat4(center + light * width, center, Vec3::Z))
        .to_cols_array_2d(),
        eye: eye.to_array().map(fixed),
        light_direction: light.to_array(),
        sun: [1.; 3],
        ambient: [0.5; 3],
        fog_bounds: [-half, -half, width, width],
        fog_light: 0.,
        exposure: 1.,
    }
}
