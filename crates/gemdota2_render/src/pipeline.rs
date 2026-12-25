use crate::{
    Blend, Config, Material, PageFormat, Surface, VertexFamily,
    device::RenderDevice,
    gpu::*,
    resident::DrawEntry,
    status::{StatusLooks, StatusPicture},
    texture::{self, DEPTH, HDR},
};
use gemdota2_assets::{StaticVertex, TerrainVertex};
use wgpu::{
    BindGroup, BindGroupLayout, Device, RenderPipeline, ShaderModule, TextureUsages as Usage,
    TextureView,
};

pub(crate) fn layout(device: &Device, groups: &[Option<&BindGroupLayout>]) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: groups,
        immediate_size: 0,
    })
}

pub(crate) fn shader(device: &Device, label: &'static str, source: &'static str) -> ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    })
}

pub(crate) fn bloom_size(size: [u32; 2]) -> [u32; 2] {
    [(size[0] / 4).max(1), (size[1] / 4).max(1)]
}

pub(crate) fn reflection_size(size: [u32; 2]) -> [u32; 2] {
    [(size[0] / 2).max(1), (size[1] / 2).max(1)]
}

pub(crate) struct Targets {
    pub depth: TextureView,
    pub hdr: TextureView,
    pub hdr_atmo: TextureView,
    pub bloom_src: TextureView,
    pub bloom_a: TextureView,
    pub bloom_b: TextureView,
    pub shadow: TextureView,
    pub selection: TextureView,
    pub background: TextureView,
    pub floor: TextureView,
    pub reflection: TextureView,
    pub reflection_depth: TextureView,
}

impl Targets {
    fn with_shadow(device: &Device, config: Config, water: bool, shadow: TextureView) -> Self {
        let attachment = Usage::RENDER_ATTACHMENT;
        let sampled = attachment | Usage::TEXTURE_BINDING;
        let view = |name, size, format, usage| {
            texture::texture(device, name, size, format, usage).create_view(&Default::default())
        };
        let depth_usage = if water || cfg!(feature = "snapshot") {
            sampled | Usage::COPY_SRC
        } else {
            sampled
        };
        let extent = if water { config.size } else { [1, 1] };
        let refl_ext = if water {
            reflection_size(config.size)
        } else {
            [1, 1]
        };
        let copy = Usage::TEXTURE_BINDING | Usage::COPY_DST;
        let bloom_ext = bloom_size(config.size);
        Self {
            background: view("refraction", config.size, HDR, copy),
            floor: view("bed", extent, DEPTH, copy),
            reflection: view("planar reflection", refl_ext, HDR, sampled),
            reflection_depth: view("planar reflection depth", refl_ext, DEPTH, attachment),
            depth: view("depth", config.size, DEPTH, depth_usage),
            hdr: view("scene color", config.size, HDR, sampled | Usage::COPY_SRC),
            hdr_atmo: view(
                "atmosphere color",
                config.size,
                HDR,
                sampled | Usage::COPY_DST | Usage::COPY_SRC,
            ),
            bloom_src: view("bloom source", config.size, HDR, sampled),
            bloom_a: view("bloom a", bloom_ext, HDR, sampled),
            bloom_b: view("bloom b", bloom_ext, HDR, sampled),
            selection: view(
                "selected silhouette",
                config.size,
                wgpu::TextureFormat::Rgba8Unorm,
                sampled,
            ),
            shadow,
        }
    }

    pub fn new(device: &Device, config: Config, water: bool) -> Self {
        let shadow = texture::texture(
            device,
            "shadow",
            [config.shadow_size; 2],
            DEPTH,
            Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING,
        )
        .create_view(&Default::default());
        Self::with_shadow(device, config, water, shadow)
    }

    /// Recreate only viewport-sized attachments while keeping the shadow map intact.
    pub fn resize(&mut self, device: &Device, config: Config, water: bool) {
        *self = Self::with_shadow(device, config, water, self.shadow.clone());
    }
}

pub(crate) struct SurfacePass {
    pub scene: BindGroup,
    pub scene_reflect: BindGroup,
    pub terrain_scene: BindGroup,
    pub terrain_scene_reflect: BindGroup,
    pub water_scene: BindGroup,
    /// What status effects paint its bodies with.
    pub status: StatusLooks,
    pub scene_layout: BindGroupLayout,
    pub terrain_scene_layout: BindGroupLayout,
    water_scene_layout: BindGroupLayout,
    pub repeat_sampler: wgpu::Sampler,
    pub lighting: BindGroup,
    pub terrain_lighting: BindGroup,
    pub water_lighting: BindGroup,
    light_layout: BindGroupLayout,
    terrain_light_layout: BindGroupLayout,
    water_light_layout: BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
    compare_sampler: wgpu::Sampler,
    pub variants: Vec<RenderPipeline>,
    pub per_draw: Vec<usize>,
    pub reflect_variants: Vec<RenderPipeline>,
    pub reflect_per_draw: Vec<Option<usize>>,
}

pub(crate) struct Bindings<'a> {
    pub frame: &'a wgpu::Buffer,
    pub reflect_frame: &'a wgpu::Buffer,
    pub slots: &'a wgpu::Buffer,
    pub bones: &'a wgpu::Buffer,
    pub parameters: &'a wgpu::Buffer,
    pub point_lights: &'a wgpu::Buffer,
    pub fog: &'a wgpu::Texture,
    pub clouds: &'a TextureView,
    pub targets: &'a Targets,
}

pub(crate) struct SceneBuffers<'a> {
    pub frame: &'a wgpu::Buffer,
    pub reflect_frame: &'a wgpu::Buffer,
    pub slots: &'a wgpu::Buffer,
    pub bones: &'a wgpu::Buffer,
    pub parameters: &'a wgpu::Buffer,
    pub point_lights: &'a wgpu::Buffer,
}

impl SurfacePass {
    fn build_scene_groups(
        device: &Device,
        scene_layout: &BindGroupLayout,
        terrain_layout: &BindGroupLayout,
        water_layout: &BindGroupLayout,
        repeat_sampler: &wgpu::Sampler,
        b: SceneBuffers<'_>,
        status: &StatusLooks,
    ) -> (BindGroup, BindGroup, BindGroup, BindGroup, BindGroup) {
        let surf = |frame| {
            Surface0 {
                frame,
                slots: b.slots,
                bones: b.bones,
                materials: b.parameters,
                point_lights: b.point_lights,
                repeat_sampler,
                status_looks: &status.looks,
                status_warps: status.view(StatusPicture::Warp),
                status_details: status.view(StatusPicture::Detail),
            }
            .bind(device, scene_layout)
        };
        let terr = |frame| {
            Terrain0 {
                frame,
                slots: b.slots,
                materials: b.parameters,
                point_lights: b.point_lights,
                repeat_sampler,
            }
            .bind(device, terrain_layout)
        };
        let water = Water0 {
            frame: b.frame,
            slots: b.slots,
            materials: b.parameters,
            repeat_sampler,
            point_lights: b.point_lights,
        }
        .bind(device, water_layout);
        (
            surf(b.frame),
            surf(b.reflect_frame),
            terr(b.frame),
            terr(b.reflect_frame),
            water,
        )
    }

    fn build_light_groups(
        device: &Device,
        layouts: [&BindGroupLayout; 3],
        samplers: [&wgpu::Sampler; 2],
        fog: &wgpu::Texture,
        clouds: &TextureView,
        targets: &Targets,
    ) -> (BindGroup, BindGroup, BindGroup) {
        let [light_layout, terrain_layout, water_layout] = layouts;
        let [clamp_sampler, compare_sampler] = samplers;
        let lighting = Surface2 {
            sight: &fog.create_view(&Default::default()),
            clamp_sampler,
            shadow: &targets.shadow,
            compare: compare_sampler,
            clouds,
        }
        .bind(device, light_layout);
        let terrain_lighting = Terrain2 {
            shadow: &targets.shadow,
            clouds,
            compare: compare_sampler,
        }
        .bind(device, terrain_layout);
        let water_lighting = Water2 {
            background: &targets.background,
            bed: &targets.floor,
            reflection_map: &targets.reflection,
            clamp_sampler,
        }
        .bind(device, water_layout);
        (lighting, terrain_lighting, water_lighting)
    }

    pub fn new(
        rd: &RenderDevice,
        inputs: Bindings<'_>,
        materials: &[Material],
        entries: &[DrawEntry],
        fixed: bool,
    ) -> Self {
        let device = rd.device();
        let status = StatusLooks::new(rd);
        let (scene, scene_reflect, terrain_scene, terrain_scene_reflect, water_scene) =
            Self::build_scene_groups(
                device,
                &rd.surface_scene_layout,
                &rd.terrain_scene_layout,
                &rd.water_scene_layout,
                &rd.repeat_sampler,
                SceneBuffers {
                    frame: inputs.frame,
                    reflect_frame: inputs.reflect_frame,
                    slots: inputs.slots,
                    bones: inputs.bones,
                    parameters: inputs.parameters,
                    point_lights: inputs.point_lights,
                },
                &status,
            );
        let (lighting, terrain_lighting, water_lighting) = Self::build_light_groups(
            device,
            [
                &rd.surface_light_layout,
                &rd.terrain_light_layout,
                &rd.water_light_layout,
            ],
            [&rd.clamp_sampler, &rd.compare_sampler],
            inputs.fog,
            inputs.clouds,
            inputs.targets,
        );
        let mut pass = Self {
            status,
            scene,
            scene_reflect,
            terrain_scene,
            terrain_scene_reflect,
            water_scene,
            scene_layout: rd.surface_scene_layout.clone(),
            terrain_scene_layout: rd.terrain_scene_layout.clone(),
            water_scene_layout: rd.water_scene_layout.clone(),
            repeat_sampler: rd.repeat_sampler.clone(),
            lighting,
            terrain_lighting,
            water_lighting,
            light_layout: rd.surface_light_layout.clone(),
            terrain_light_layout: rd.terrain_light_layout.clone(),
            water_light_layout: rd.water_light_layout.clone(),
            clamp_sampler: rd.clamp_sampler.clone(),
            compare_sampler: rd.compare_sampler.clone(),
            variants: Vec::new(),
            per_draw: Vec::new(),
            reflect_variants: Vec::new(),
            reflect_per_draw: Vec::new(),
        };
        pass.sync_draws(rd, materials, entries, fixed);
        pass
    }

    pub fn bind_material(
        rd: &RenderDevice,
        pages: &[TextureView],
        cubes: &[TextureView],
        m: &Material,
    ) -> BindGroup {
        let view =
            |image: Option<crate::Image>| &pages[image.unwrap_or(m.color).page.get() as usize];
        let cube = |id: Option<crate::CubePageId>| -> &TextureView {
            id.and_then(|c| cubes.get(c.get() as usize))
                .unwrap_or(&rd.white_cube)
        };
        if m.surface == Surface::Water {
            return Water1 {
                flow_tex: view(Some(m.color)),
                normals: view(m.normal.map(|n| n.0)),
                noise_tex: view(m.masks[0]),
            }
            .bind(rd.device(), &rd.water_page_layout);
        }
        if m.surface == Surface::MultiBlend {
            let color = |i: usize| m.terrain.map(|l| l[i].color);
            let normal = |i: usize| m.terrain.and_then(|l| l[i].normal).map(|n| n.0);
            let spec = |i: usize| m.terrain.and_then(|l| l[i].specular);
            return Terrain1 {
                color0: view(Some(m.color)),
                color1: view(color(1)),
                color2: view(color(2)),
                color3: view(color(3)),
                normal0: view(normal(0)),
                normal1: view(normal(1)),
                normal2: view(normal(2)),
                normal3: view(normal(3)),
                spec0: view(spec(0)),
                spec1: view(spec(1)),
                spec2: view(spec(2)),
                spec3: view(spec(3)),
                tint_mask: view(m.masks[0]),
            }
            .bind(rd.device(), &rd.terrain_page_layout);
        }
        Surface1 {
            colors: view(Some(m.color)),
            normals: view(m.normal.map(|n| n.0)),
            mask_one: view(m.masks[0]),
            mask_two: view(m.masks[1]),
            fresnel_warp: view(m.fresnel.or(m.scroll_mask)),
            diffuse_warp: view(m.diffuse_warp),
            detail_tex: view(m.detail),
            cube_ext: cube(m.cube_map_exterior),
            cube_int: cube(m.cube_map_interior),
        }
        .bind(rd.device(), &rd.surface_page_layout)
    }

    pub fn rebind_scene(&mut self, device: &Device, buffers: SceneBuffers<'_>) {
        let (scene, scene_reflect, terrain_scene, terrain_scene_reflect, water_scene) =
            Self::build_scene_groups(
                device,
                &self.scene_layout,
                &self.terrain_scene_layout,
                &self.water_scene_layout,
                &self.repeat_sampler,
                buffers,
                &self.status,
            );
        self.scene = scene;
        self.scene_reflect = scene_reflect;
        self.terrain_scene = terrain_scene;
        self.terrain_scene_reflect = terrain_scene_reflect;
        self.water_scene = water_scene;
    }

    pub fn sync_draws(
        &mut self,
        rd: &RenderDevice,
        materials: &[Material],
        entries: &[DrawEntry],
        fixed: bool,
    ) {
        self.variants.clear();
        self.reflect_variants.clear();
        let mut keys = Vec::new();
        let mut reflect_keys = Vec::new();
        self.per_draw = entries
            .iter()
            .map(|entry| {
                let material = materials[entry.bucket.material as usize];
                let shadow = entry.bucket.plane_base != 0;
                let key = geometry_pipeline_key(material, shadow, entry.vertex_family, false);
                if let Some(index) = keys.iter().position(|&other| key == other) {
                    return index;
                }
                self.variants.push(rd.geometry_pipeline(key, fixed));
                keys.push(key);
                keys.len() - 1
            })
            .collect();
        self.reflect_per_draw = entries
            .iter()
            .map(|entry| {
                if !entry.mirrored {
                    return None;
                }
                let material = materials[entry.bucket.material as usize];
                let key = geometry_pipeline_key(material, false, entry.vertex_family, true);
                if let Some(index) = reflect_keys.iter().position(|&other| key == other) {
                    return Some(index);
                }
                self.reflect_variants.push(rd.geometry_pipeline(key, fixed));
                reflect_keys.push(key);
                Some(reflect_keys.len() - 1)
            })
            .collect();
    }

    pub fn rebind_targets(
        &mut self,
        device: &Device,
        fog: &wgpu::Texture,
        clouds: &TextureView,
        targets: &Targets,
    ) {
        let (lighting, terrain_lighting, water_lighting) = Self::build_light_groups(
            device,
            [
                &self.light_layout,
                &self.terrain_light_layout,
                &self.water_light_layout,
            ],
            [&self.clamp_sampler, &self.compare_sampler],
            fog,
            clouds,
            targets,
        );
        self.lighting = lighting;
        self.terrain_lighting = terrain_lighting;
        self.water_lighting = water_lighting;
    }
}

pub(crate) fn sampler(device: &Device, repeat: bool, shadow: bool) -> wgpu::Sampler {
    let mode = if repeat {
        wgpu::AddressMode::Repeat
    } else {
        wgpu::AddressMode::ClampToEdge
    };
    device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: mode,
        address_mode_v: mode,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        compare: shadow.then_some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    })
}

pub(crate) fn mask(write: bool) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: None,
        write_mask: if write {
            wgpu::ColorWrites::ALL
        } else {
            wgpu::ColorWrites::empty()
        },
    }
}

/// The target of a surface, whose shader writes its colour without its alpha. Only sprites, which
/// premultiply, tell the other blends apart.
pub(crate) fn color(format: wgpu::TextureFormat, blend: Blend) -> wgpu::ColorTargetState {
    let blend = match blend {
        Blend::Opaque => None,
        Blend::Alpha | Blend::Mod2x => Some(wgpu::BlendState::ALPHA_BLENDING),
        Blend::Additive | Blend::BlendAdd | Blend::HalfBlendAdd | Blend::NegHalfBlendAdd => {
            Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                // Additive light adds radiance without darkening transparent offscreen coverage.
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            })
        }
    };
    wgpu::ColorTargetState {
        format,
        blend,
        write_mask: wgpu::ColorWrites::ALL,
    }
}

/// The colour target of what is solid of a unit, which may fade as a whole. It leaves the alpha that
/// `mark_units` tells, by which decals know it from the ground they lie on.
fn unit_color() -> wgpu::ColorTargetState {
    wgpu::ColorTargetState {
        format: HDR,
        blend: Some(wgpu::BlendState {
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Constant,
                ..wgpu::BlendComponent::OVER
            },
            ..wgpu::BlendState::ALPHA_BLENDING
        }),
        write_mask: wgpu::ColorWrites::ALL,
    }
}

/// The alpha units leave where decals look for the ground. Its own is `UPRIGHT_ALPHA` at most, and
/// a unit that is hardly there is still told from it.
pub(crate) const UNIT_ALPHA: f64 = 16.0;

/// Has the units a pass draws from here on leave `alpha` where they are solid.
pub(crate) fn mark_units(pass: &mut wgpu::RenderPass<'_>, alpha: f64) {
    pass.set_blend_constant(wgpu::Color {
        a: alpha,
        ..wgpu::Color::BLACK
    });
}

const VERTEX: [wgpu::VertexAttribute; 9] = wgpu::vertex_attr_array![
    0 => Sint32x4, 1 => Float32x4, 2 => Float32x4, 6 => Float32x4,
    4 => Uint32x4, 5 => Uint32x4, 3 => Float32x2, 8=>Float32x4,9=>Float32x4
];

const STATIC_VERTEX: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
    0 => Float32x3, 1 => Snorm16x2, 2 => Sint16x2, 3 => Float32x2, 4 => Unorm8x4
];

const TERRAIN_VERTEX: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![
    0 => Float32x3, 1 => Snorm16x2, 2 => Sint16x2, 3 => Float32x2, 4 => Unorm8x4,
    5 => Unorm8x4, 6 => Unorm8x4
];

const _: () = {
    assert!(std::mem::offset_of!(GpuVertex, blend) == VERTEX[3].offset as usize);
    assert!(std::mem::offset_of!(GpuVertex, uv) == VERTEX[6].offset as usize);
    assert!(std::mem::offset_of!(GpuVertex, joints) == VERTEX[4].offset as usize);
    assert!(std::mem::offset_of!(GpuVertex, weights) == VERTEX[5].offset as usize);
    assert!(std::mem::offset_of!(StaticVertex, normal_oct) == STATIC_VERTEX[1].offset as usize);
    assert!(std::mem::offset_of!(StaticVertex, tangent_oct) == STATIC_VERTEX[2].offset as usize);
    assert!(std::mem::offset_of!(StaticVertex, uv) == STATIC_VERTEX[3].offset as usize);
    assert!(std::mem::offset_of!(StaticVertex, color) == STATIC_VERTEX[4].offset as usize);
    assert!(std::mem::offset_of!(TerrainVertex, blend) == TERRAIN_VERTEX[5].offset as usize);
    assert!(std::mem::offset_of!(TerrainVertex, softness) == TERRAIN_VERTEX[6].offset as usize);
};

pub(crate) struct SurfacePipelineSpec {
    pub material: Material,
    pub shadow: bool,
    pub fixed: bool,
    pub family: VertexFamily,
    pub mirrored: bool,
}

/// Unified render-pipeline builder for `Surface`, `MultiBlend` (terrain), and `Water` shaders.
pub(crate) fn create_geometry_pipeline(
    device: &Device,
    module: &ShaderModule,
    layout: &wgpu::PipelineLayout,
    spec: SurfacePipelineSpec,
) -> RenderPipeline {
    let SurfacePipelineSpec {
        material,
        shadow,
        fixed,
        family,
        mirrored,
    } = spec;
    let is_ground = family != VertexFamily::Skinned && material.blend == Blend::Opaque;
    let mut skinned_attrs = VERTEX;
    skinned_attrs[7].offset = std::mem::offset_of!(GpuVertex, paint) as u64;
    skinned_attrs[8].offset = std::mem::offset_of!(GpuVertex, softness) as u64;

    let (stride, attrs, vertex_entry, frag_entry, label, depth_write, blend): (
        u64,
        &[wgpu::VertexAttribute],
        &str,
        &str,
        &str,
        bool,
        Blend,
    ) = match material.surface {
        Surface::MultiBlend => (
            size_of::<TerrainVertex>() as u64,
            &TERRAIN_VERTEX,
            if shadow {
                "terrain_shadow_terrain_vertex"
            } else {
                "terrain_terrain_vertex"
            },
            if shadow {
                "terrain_shadow_fragment"
            } else if mirrored {
                "terrain_reflect_fragment"
            } else {
                "terrain_fragment"
            },
            if shadow {
                "terrain-caster"
            } else if mirrored {
                "terrain-reflection"
            } else {
                "terrain"
            },
            true,
            Blend::Alpha,
        ),
        Surface::Water => (
            size_of::<StaticVertex>() as u64,
            &STATIC_VERTEX,
            "water_static_vertex",
            "water_fragment",
            "water",
            true,
            Blend::Alpha,
        ),
        _ => {
            let (s, a, ve) = match family {
                VertexFamily::Skinned => (
                    size_of::<GpuVertex>() as u64,
                    &skinned_attrs[..],
                    if shadow {
                        "shadow_vertex"
                    } else {
                        "world_vertex"
                    },
                ),
                VertexFamily::Static => (
                    size_of::<StaticVertex>() as u64,
                    &STATIC_VERTEX[..],
                    if shadow {
                        "shadow_static_vertex"
                    } else {
                        "world_static_vertex"
                    },
                ),
                VertexFamily::Terrain => (
                    size_of::<TerrainVertex>() as u64,
                    &STATIC_VERTEX[..],
                    if shadow {
                        "shadow_static_vertex"
                    } else {
                        "world_static_vertex"
                    },
                ),
            };
            let b = if material.blend == Blend::Opaque {
                Blend::Alpha
            } else {
                material.blend
            };
            (
                s,
                a,
                ve,
                if shadow {
                    "shadow_fragment"
                } else if mirrored {
                    "reflect_fragment"
                } else if is_ground {
                    "ground_fragment"
                } else {
                    "world_fragment"
                },
                if shadow {
                    "caster"
                } else if mirrored {
                    "reflection"
                } else {
                    "world"
                },
                material.blend == Blend::Opaque,
                b,
            )
        }
    };

    let buffers = [
        Some(wgpu::VertexBufferLayout {
            array_stride: stride,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: attrs,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: 8,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![7 => Uint32x2],
        }),
    ];
    let skin_const = [("fixed_skin", f64::from(fixed))];
    let use_skin_const = !matches!(material.surface, Surface::MultiBlend | Surface::Water)
        && family == VertexFamily::Skinned;
    let constants: &[(&str, f64)] = if use_skin_const { &skin_const } else { &[] };
    let bloom_target = if depth_write {
        color(HDR, Blend::Opaque)
    } else {
        wgpu::ColorTargetState {
            format: HDR,
            blend: None,
            write_mask: wgpu::ColorWrites::empty(),
        }
    };
    let is_unit = family == VertexFamily::Skinned && material.blend == Blend::Opaque;
    let scene_target = if is_unit {
        unit_color()
    } else if depth_write {
        // The map never fades, and its alpha is how far up it points.
        color(HDR, Blend::Opaque)
    } else {
        color(HDR, blend)
    };
    let main_targets = [Some(scene_target), Some(mask(true)), Some(bloom_target)];
    let reflect_targets = [Some(color(HDR, blend))];
    let frag_targets: &[Option<wgpu::ColorTargetState>] = if shadow {
        &[]
    } else if mirrored {
        &reflect_targets
    } else {
        &main_targets
    };
    let bias = if shadow {
        wgpu::DepthBiasState {
            constant: 2,
            slope_scale: 4.5,
            clamp: 0.,
        }
    } else if material.overlay_bias
        && !matches!(material.surface, Surface::MultiBlend | Surface::Water)
    {
        wgpu::DepthBiasState {
            constant: -2,
            slope_scale: -1.0,
            clamp: 0.,
        }
    } else {
        Default::default()
    };

    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vertex_entry),
            buffers: &buffers,
            compilation_options: wgpu::PipelineCompilationOptions {
                constants,
                ..Default::default()
            },
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(frag_entry),
            compilation_options: Default::default(),
            targets: frag_targets,
        }),
        primitive: wgpu::PrimitiveState {
            front_face: if mirrored {
                wgpu::FrontFace::Cw
            } else {
                wgpu::FrontFace::Ccw
            },
            cull_mode: (!material.double_sided).then_some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(depth_write),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias,
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) fn create_sky_pipeline(
    device: &Device,
    module: &ShaderModule,
    pipe_layout: &wgpu::PipelineLayout,
) -> RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        layout: Some(pipe_layout),
        label: Some("reflection-sky"),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("sky"),
            compilation_options: Default::default(),
            targets: &[Some(color(HDR, Blend::Opaque))],
        }),
        primitive: Default::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) struct SkyPass {
    pub bind: BindGroup,
    group_layout: BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
}

impl SkyPass {
    fn make_bind(
        device: &Device,
        layout: &BindGroupLayout,
        clamp_sampler: &wgpu::Sampler,
        reflect_frame: &wgpu::Buffer,
        sky_cube: &TextureView,
    ) -> BindGroup {
        Sky0 {
            frame: reflect_frame,
            sky_cube,
            clamp_sampler,
        }
        .bind(device, layout)
    }

    pub fn new(rd: &RenderDevice, reflect_frame: &wgpu::Buffer, sky_cube: &TextureView) -> Self {
        let bind = Self::make_bind(
            rd.device(),
            &rd.sky_layout,
            &rd.clamp_sampler,
            reflect_frame,
            sky_cube,
        );
        Self {
            bind,
            group_layout: rd.sky_layout.clone(),
            clamp_sampler: rd.clamp_sampler.clone(),
        }
    }

    pub fn rebind(
        &mut self,
        device: &Device,
        reflect_frame: &wgpu::Buffer,
        sky_cube: &TextureView,
    ) {
        self.bind = Self::make_bind(
            device,
            &self.group_layout,
            &self.clamp_sampler,
            reflect_frame,
            sky_cube,
        );
    }
}

pub(crate) fn create_fullscreen_hdr_pipeline(
    device: &Device,
    module: &ShaderModule,
    pipe_layout: &wgpu::PipelineLayout,
    label: &'static str,
    fragment_entry: &'static str,
) -> RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        layout: Some(pipe_layout),
        label: Some(label),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment_entry),
            compilation_options: Default::default(),
            targets: &[Some(color(HDR, Blend::Opaque))],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) struct AtmosphereTextures<'a> {
    pub sight: &'a TextureView,
    pub hf_tex0: &'a TextureView,
    pub hf_tex1: &'a TextureView,
    pub fog_opacity: &'a TextureView,
    pub hf_flow: &'a TextureView,
    pub fow_clouds: &'a TextureView,
}

pub(crate) struct AtmospherePass {
    pub bind: BindGroup,
    group_layout: BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
    repeat_sampler: wgpu::Sampler,
}

impl AtmospherePass {
    fn make_bind(
        device: &Device,
        layout: &BindGroupLayout,
        clamp_sampler: &wgpu::Sampler,
        repeat_sampler: &wgpu::Sampler,
        frame: &wgpu::Buffer,
        targets: &Targets,
        textures: AtmosphereTextures<'_>,
    ) -> BindGroup {
        Atmosphere0 {
            frame,
            hdr: &targets.hdr,
            depth_tex: &targets.depth,
            sight: textures.sight,
            bloom: &targets.bloom_a,
            hf_tex0: textures.hf_tex0,
            hf_tex1: textures.hf_tex1,
            fog_opacity: textures.fog_opacity,
            hf_flow: textures.hf_flow,
            fow_clouds: textures.fow_clouds,
            clamp_sampler,
            repeat_sampler,
        }
        .bind(device, layout)
    }

    pub fn new(
        rd: &RenderDevice,
        frame: &wgpu::Buffer,
        targets: &Targets,
        textures: AtmosphereTextures<'_>,
    ) -> Self {
        let bind = Self::make_bind(
            rd.device(),
            &rd.atmosphere_layout,
            &rd.clamp_sampler,
            &rd.repeat_sampler,
            frame,
            targets,
            textures,
        );
        Self {
            bind,
            group_layout: rd.atmosphere_layout.clone(),
            clamp_sampler: rd.clamp_sampler.clone(),
            repeat_sampler: rd.repeat_sampler.clone(),
        }
    }

    pub fn rebind(
        &mut self,
        device: &Device,
        frame: &wgpu::Buffer,
        targets: &Targets,
        textures: AtmosphereTextures<'_>,
    ) {
        self.bind = Self::make_bind(
            device,
            &self.group_layout,
            &self.clamp_sampler,
            &self.repeat_sampler,
            frame,
            targets,
            textures,
        );
    }
}

pub(crate) struct BloomPass {
    pub bind_extract: BindGroup,
    pub bind_blur_h: BindGroup,
    pub bind_blur_v: BindGroup,
    group_layout: BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
}

impl BloomPass {
    fn make_binds(
        device: &Device,
        layout: &BindGroupLayout,
        clamp_sampler: &wgpu::Sampler,
        frame: &wgpu::Buffer,
        targets: &Targets,
    ) -> (BindGroup, BindGroup, BindGroup) {
        let make = |source, effects| {
            Bloom0 {
                frame,
                source,
                clamp_sampler,
                effects,
            }
            .bind(device, layout)
        };
        (
            make(&targets.bloom_src, &targets.bloom_b),
            // Neither blur reads the effects, yet no pass may be given its own target.
            make(&targets.bloom_a, &targets.bloom_a),
            make(&targets.bloom_b, &targets.bloom_b),
        )
    }

    pub fn new(rd: &RenderDevice, frame: &wgpu::Buffer, targets: &Targets) -> Self {
        let (bind_extract, bind_blur_h, bind_blur_v) = Self::make_binds(
            rd.device(),
            &rd.bloom_layout,
            &rd.clamp_sampler,
            frame,
            targets,
        );
        Self {
            bind_extract,
            bind_blur_h,
            bind_blur_v,
            group_layout: rd.bloom_layout.clone(),
            clamp_sampler: rd.clamp_sampler.clone(),
        }
    }

    pub fn rebind(&mut self, device: &Device, frame: &wgpu::Buffer, targets: &Targets) {
        let (bind_extract, bind_blur_h, bind_blur_v) = Self::make_binds(
            device,
            &self.group_layout,
            &self.clamp_sampler,
            frame,
            targets,
        );
        self.bind_extract = bind_extract;
        self.bind_blur_h = bind_blur_h;
        self.bind_blur_v = bind_blur_v;
    }
}

pub(crate) struct Composite {
    pub pipeline: RenderPipeline,
    pub bind: BindGroup,
    group_layout: BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
}

pub(crate) fn create_composite_pipeline(
    device: &Device,
    module: &ShaderModule,
    pipe_layout: &wgpu::PipelineLayout,
    format: PageFormat,
) -> RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        layout: Some(pipe_layout),
        label: Some("composite"),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("composite"),
            compilation_options: Default::default(),
            targets: &[Some(color(texture::to_wgpu_format(format), Blend::Opaque))],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl Composite {
    fn make_bind(
        device: &Device,
        layout: &BindGroupLayout,
        clamp_sampler: &wgpu::Sampler,
        frame: &wgpu::Buffer,
        targets: &Targets,
        color_lut: &TextureView,
    ) -> BindGroup {
        Post0 {
            frame,
            hdr: &targets.hdr_atmo,
            selection: &targets.selection,
            color_lut,
            clamp_sampler,
        }
        .bind(device, layout)
    }

    pub fn new(
        rd: &RenderDevice,
        frame: &wgpu::Buffer,
        targets: &Targets,
        color_lut: &TextureView,
        config: Config,
    ) -> Self {
        let bind = Self::make_bind(
            rd.device(),
            &rd.post_layout,
            &rd.clamp_sampler,
            frame,
            targets,
            color_lut,
        );
        Self {
            pipeline: rd.composite_pipeline(config.format),
            bind,
            group_layout: rd.post_layout.clone(),
            clamp_sampler: rd.clamp_sampler.clone(),
        }
    }

    pub fn rebind_targets(
        &mut self,
        device: &Device,
        frame: &wgpu::Buffer,
        targets: &Targets,
        color_lut: &TextureView,
    ) {
        self.bind = Self::make_bind(
            device,
            &self.group_layout,
            &self.clamp_sampler,
            frame,
            targets,
            color_lut,
        );
    }
}

/// Canonical key for every world/scene geometry pipeline reachable from `sync_draws`.
/// Both boot precompilation (`device.rs`) and runtime draw lookup (`sync_draws`) route
/// through this enum so no reachable geometry variant can be omitted from boot precompile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GeometryPipelineKey {
    Water {
        double_sided: bool,
    },
    Terrain {
        shadow: bool,
        double_sided: bool,
        mirrored: bool,
    },
    Surface {
        shadow: bool,
        blend: Blend,
        double_sided: bool,
        family: VertexFamily,
        mirrored: bool,
        overlay_bias: bool,
    },
}

pub(crate) const REACHABLE_GEOMETRY_KEY_COUNT: usize = 2 + 6 + 4 + 8 + 24;

const fn build_reachable_geometry_keys() -> [GeometryPipelineKey; REACHABLE_GEOMETRY_KEY_COUNT] {
    let mut out = [GeometryPipelineKey::Water {
        double_sided: false,
    }; REACHABLE_GEOMETRY_KEY_COUNT];
    let mut idx = 0;
    let bools = [false, true];
    let families = [VertexFamily::Static, VertexFamily::Skinned];
    let blends = [Blend::Opaque, Blend::Alpha, Blend::Additive];

    // Water: never shadow, never mirrored, static vertices.
    let mut ds = 0;
    while ds < bools.len() {
        out[idx] = GeometryPipelineKey::Water {
            double_sided: bools[ds],
        };
        idx += 1;
        ds += 1;
    }

    // Terrain (MultiBlend): main, shadow, and mirrored reflection (never shadow+mirrored).
    let terrain_modes = [(false, false), (true, false), (false, true)];
    let mut m = 0;
    while m < terrain_modes.len() {
        let (shadow, mirrored) = terrain_modes[m];
        let mut ds = 0;
        while ds < bools.len() {
            out[idx] = GeometryPipelineKey::Terrain {
                shadow,
                double_sided: bools[ds],
                mirrored,
            };
            idx += 1;
            ds += 1;
        }
        m += 1;
    }

    // Surface shadow casters: opaque only, never mirrored, never overlay_bias.
    let mut fam = 0;
    while fam < families.len() {
        let mut ds = 0;
        while ds < bools.len() {
            out[idx] = GeometryPipelineKey::Surface {
                shadow: true,
                blend: Blend::Opaque,
                double_sided: bools[ds],
                family: families[fam],
                mirrored: false,
                overlay_bias: false,
            };
            idx += 1;
            ds += 1;
        }
        fam += 1;
    }

    // Surface mirrored reflections: opaque only, never shadow.
    let mut fam = 0;
    while fam < families.len() {
        let mut ds = 0;
        while ds < bools.len() {
            let mut ob = 0;
            while ob < bools.len() {
                out[idx] = GeometryPipelineKey::Surface {
                    shadow: false,
                    blend: Blend::Opaque,
                    double_sided: bools[ds],
                    family: families[fam],
                    mirrored: true,
                    overlay_bias: bools[ob],
                };
                idx += 1;
                ob += 1;
            }
            ds += 1;
        }
        fam += 1;
    }

    // Surface main pass: all blends x static/skinned x double_sided x overlay_bias.
    let mut bl = 0;
    while bl < blends.len() {
        let mut fam = 0;
        while fam < families.len() {
            let mut ds = 0;
            while ds < bools.len() {
                let mut ob = 0;
                while ob < bools.len() {
                    out[idx] = GeometryPipelineKey::Surface {
                        shadow: false,
                        blend: blends[bl],
                        double_sided: bools[ds],
                        family: families[fam],
                        mirrored: false,
                        overlay_bias: bools[ob],
                    };
                    idx += 1;
                    ob += 1;
                }
                ds += 1;
            }
            fam += 1;
        }
        bl += 1;
    }

    assert!(idx == REACHABLE_GEOMETRY_KEY_COUNT);
    out
}

pub(crate) const REACHABLE_GEOMETRY_KEYS: [GeometryPipelineKey; REACHABLE_GEOMETRY_KEY_COUNT] =
    build_reachable_geometry_keys();

pub(crate) fn geometry_pipeline_key(
    material: Material,
    shadow: bool,
    family: VertexFamily,
    mirrored: bool,
) -> GeometryPipelineKey {
    match material.surface {
        Surface::Water => GeometryPipelineKey::Water {
            double_sided: material.double_sided,
        },
        Surface::MultiBlend => GeometryPipelineKey::Terrain {
            shadow,
            double_sided: material.double_sided,
            mirrored: !shadow && mirrored,
        },
        _ => GeometryPipelineKey::Surface {
            shadow,
            blend: if shadow || mirrored {
                Blend::Opaque
            } else {
                material.blend
            },
            double_sided: material.double_sided,
            family,
            mirrored: !shadow && mirrored,
            overlay_bias: !shadow && material.overlay_bias,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reachable_geometry_keys_match_all_valid_sync_draws_combinations() {
        let dummy = crate::Image {
            page: crate::PageId::new(0),
            layer: 0,
        };
        let surfaces = [
            Surface::GlobalLit,
            Surface::Hero,
            Surface::Crystal,
            Surface::MultiBlend,
            Surface::Water,
        ];
        let blends = [Blend::Opaque, Blend::Alpha, Blend::Additive];
        let mut produced = Vec::new();

        for &surface in &surfaces {
            let families: &[VertexFamily] = match surface {
                Surface::Water => &[VertexFamily::Static],
                Surface::MultiBlend => &[VertexFamily::Terrain],
                _ => &[VertexFamily::Static, VertexFamily::Skinned],
            };
            for &blend in &blends {
                if matches!(surface, Surface::Water | Surface::MultiBlend) && blend != Blend::Opaque
                {
                    continue;
                }
                for double_sided in [false, true] {
                    for overlay_bias in [false, true] {
                        let mut mat = Material::unlit(dummy);
                        mat.surface = surface;
                        mat.blend = blend;
                        mat.double_sided = double_sided;
                        mat.overlay_bias = overlay_bias;
                        for &family in families {
                            // Main pass (non-shadow, non-mirrored)
                            let main_key = geometry_pipeline_key(mat, false, family, false);
                            if !produced.contains(&main_key) {
                                produced.push(main_key);
                            }
                            // Shadow pass (opaque, non-water only)
                            if surface != Surface::Water && blend == Blend::Opaque {
                                let shadow_key = geometry_pipeline_key(mat, true, family, false);
                                if !produced.contains(&shadow_key) {
                                    produced.push(shadow_key);
                                }
                            }
                            // Reflection pass (opaque, non-water, non-shadow only)
                            if surface != Surface::Water && blend == Blend::Opaque {
                                let reflect_key = geometry_pipeline_key(mat, false, family, true);
                                if !produced.contains(&reflect_key) {
                                    produced.push(reflect_key);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Exact bijection: every reachable key is in REACHABLE_GEOMETRY_KEYS with no duplicates
        // and no unreachable extras (such as shadow+mirrored or shadow+translucent).
        assert_eq!(
            produced.len(),
            REACHABLE_GEOMETRY_KEYS.len(),
            "reachable geometry pipeline count mismatch"
        );
        for key in &produced {
            assert!(
                REACHABLE_GEOMETRY_KEYS.contains(key),
                "missing reachable geometry pipeline key: {key:?}"
            );
        }
        for (i, a) in REACHABLE_GEOMETRY_KEYS.iter().enumerate() {
            assert!(
                !REACHABLE_GEOMETRY_KEYS[i + 1..].contains(a),
                "duplicate geometry pipeline key: {a:?}"
            );
            assert!(
                produced.contains(a),
                "unreachable key in REACHABLE_GEOMETRY_KEYS: {a:?}"
            );
        }
    }
}
