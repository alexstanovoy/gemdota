use crate::{
    Blend, Config, Material, PageFormat, Surface, VertexFamily,
    device::RenderDevice,
    gpu::*,
    resident::DrawEntry,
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
    pub fn new(device: &Device, config: Config, water: bool) -> Self {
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
            background: view("refraction", extent, HDR, copy),
            floor: view("bed", extent, DEPTH, copy),
            reflection: view("planar reflection", refl_ext, HDR, sampled),
            reflection_depth: view("planar reflection depth", refl_ext, DEPTH, attachment),
            depth: view("depth", config.size, DEPTH, depth_usage),
            hdr: view("scene color", config.size, HDR, sampled | Usage::COPY_SRC),
            hdr_atmo: view(
                "atmosphere color",
                config.size,
                HDR,
                sampled | Usage::COPY_DST,
            ),
            bloom_a: view("bloom a", bloom_ext, HDR, sampled),
            bloom_b: view("bloom b", bloom_ext, HDR, sampled),
            selection: view(
                "selected silhouette",
                config.size,
                wgpu::TextureFormat::Rgba8Unorm,
                sampled,
            ),
            shadow: view("shadow", [config.shadow_size; 2], DEPTH, sampled),
        }
    }

    /// Recreate only viewport-sized attachments while keeping the shadow map intact.
    pub fn resize(&mut self, device: &Device, config: Config, water: bool) {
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
        if water {
            let copy = Usage::TEXTURE_BINDING | Usage::COPY_DST;
            let refl_ext = reflection_size(config.size);
            self.background = view("refraction", config.size, HDR, copy);
            self.floor = view("bed", config.size, DEPTH, copy);
            self.reflection = view("planar reflection", refl_ext, HDR, sampled);
            self.reflection_depth = view("planar reflection depth", refl_ext, DEPTH, attachment);
        }
        let bloom_ext = bloom_size(config.size);
        self.depth = view("depth", config.size, DEPTH, depth_usage);
        self.hdr = view("scene color", config.size, HDR, sampled | Usage::COPY_SRC);
        self.hdr_atmo = view(
            "atmosphere color",
            config.size,
            HDR,
            sampled | Usage::COPY_DST,
        );
        self.bloom_a = view("bloom a", bloom_ext, HDR, sampled);
        self.bloom_b = view("bloom b", bloom_ext, HDR, sampled);
        self.selection = view(
            "selected silhouette",
            config.size,
            wgpu::TextureFormat::Rgba8Unorm,
            sampled,
        );
    }
}

pub(crate) struct SurfacePass {
    pub scene: BindGroup,
    pub scene_reflect: BindGroup,
    pub terrain_scene: BindGroup,
    pub terrain_scene_reflect: BindGroup,
    pub water_scene: BindGroup,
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
    pub fn new(
        rd: &RenderDevice,
        inputs: Bindings<'_>,
        materials: &[Material],
        entries: &[DrawEntry],
        fixed: bool,
    ) -> Self {
        let device = rd.device();
        let scene_layout = rd.surface_scene_layout.clone();
        let terrain_scene_layout = rd.terrain_scene_layout.clone();
        let water_scene_layout = rd.water_scene_layout.clone();
        let light_layout = rd.surface_light_layout.clone();
        let terrain_light_layout = rd.terrain_light_layout.clone();
        let water_light_layout = rd.water_light_layout.clone();
        let repeat_sampler = rd.repeat_sampler.clone();
        let scene = Surface0 {
            frame: inputs.frame,
            slots: inputs.slots,
            bones: inputs.bones,
            materials: inputs.parameters,
            point_lights: inputs.point_lights,
            repeat_sampler: &repeat_sampler,
        }
        .bind(device, &scene_layout);
        let scene_reflect = Surface0 {
            frame: inputs.reflect_frame,
            slots: inputs.slots,
            bones: inputs.bones,
            materials: inputs.parameters,
            point_lights: inputs.point_lights,
            repeat_sampler: &repeat_sampler,
        }
        .bind(device, &scene_layout);
        let terrain_scene = Terrain0 {
            frame: inputs.frame,
            slots: inputs.slots,
            bones: inputs.bones,
            materials: inputs.parameters,
            point_lights: inputs.point_lights,
            repeat_sampler: &repeat_sampler,
        }
        .bind(device, &terrain_scene_layout);
        let terrain_scene_reflect = Terrain0 {
            frame: inputs.reflect_frame,
            slots: inputs.slots,
            bones: inputs.bones,
            materials: inputs.parameters,
            point_lights: inputs.point_lights,
            repeat_sampler: &repeat_sampler,
        }
        .bind(device, &terrain_scene_layout);
        let water_scene = Water0 {
            frame: inputs.frame,
            slots: inputs.slots,
            bones: inputs.bones,
            materials: inputs.parameters,
            repeat_sampler: &repeat_sampler,
        }
        .bind(device, &water_scene_layout);
        let clamp_sampler = rd.clamp_sampler.clone();
        let compare_sampler = rd.compare_sampler.clone();
        let lighting = Surface2 {
            sight: &inputs.fog.create_view(&Default::default()),
            clamp_sampler: &clamp_sampler,
            shadow: &inputs.targets.shadow,
            compare: &compare_sampler,
            clouds: inputs.clouds,
        }
        .bind(device, &light_layout);
        let terrain_lighting = Terrain2 {
            shadow: &inputs.targets.shadow,
            clouds: inputs.clouds,
            compare: &compare_sampler,
        }
        .bind(device, &terrain_light_layout);
        let water_lighting = Water2 {
            shadow: &inputs.targets.shadow,
            background: &inputs.targets.background,
            bed: &inputs.targets.floor,
            reflection_map: &inputs.targets.reflection,
            clamp_sampler: &clamp_sampler,
            compare: &compare_sampler,
            clouds: inputs.clouds,
        }
        .bind(device, &water_light_layout);
        let mut pass = Self {
            scene,
            scene_reflect,
            terrain_scene,
            terrain_scene_reflect,
            water_scene,
            scene_layout,
            terrain_scene_layout,
            water_scene_layout,
            repeat_sampler,
            lighting,
            terrain_lighting,
            water_lighting,
            light_layout,
            terrain_light_layout,
            water_light_layout,
            clamp_sampler,
            compare_sampler,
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
        let SceneBuffers {
            frame,
            reflect_frame,
            slots,
            bones,
            parameters,
            point_lights,
        } = buffers;
        self.scene = Surface0 {
            frame,
            slots,
            bones,
            materials: parameters,
            point_lights,
            repeat_sampler: &self.repeat_sampler,
        }
        .bind(device, &self.scene_layout);
        self.scene_reflect = Surface0 {
            frame: reflect_frame,
            slots,
            bones,
            materials: parameters,
            point_lights,
            repeat_sampler: &self.repeat_sampler,
        }
        .bind(device, &self.scene_layout);
        self.terrain_scene = Terrain0 {
            frame,
            slots,
            bones,
            materials: parameters,
            point_lights,
            repeat_sampler: &self.repeat_sampler,
        }
        .bind(device, &self.terrain_scene_layout);
        self.terrain_scene_reflect = Terrain0 {
            frame: reflect_frame,
            slots,
            bones,
            materials: parameters,
            point_lights,
            repeat_sampler: &self.repeat_sampler,
        }
        .bind(device, &self.terrain_scene_layout);
        self.water_scene = Water0 {
            frame,
            slots,
            bones,
            materials: parameters,
            repeat_sampler: &self.repeat_sampler,
        }
        .bind(device, &self.water_scene_layout);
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
                let kind = match material.surface {
                    Surface::Water => 1u8,
                    Surface::MultiBlend => 2u8,
                    _ => 0u8,
                };
                let family = entry.vertex_family;
                let overlay_bias = !shadow && material.overlay_bias;
                let key = (
                    shadow,
                    kind,
                    material.blend,
                    material.double_sided,
                    family,
                    overlay_bias,
                );
                if let Some(index) = keys.iter().position(|&other| key == other) {
                    return index;
                }
                self.variants
                    .push(rd.surface_pipeline(material, shadow, fixed, family, false));
                keys.push(key);
                keys.len() - 1
            })
            .collect();
        self.reflect_per_draw = entries
            .iter()
            .map(|entry| {
                let material = materials[entry.bucket.material as usize];
                let shadow = entry.bucket.plane_base != 0;
                if shadow || material.surface == Surface::Water || material.blend != Blend::Opaque {
                    return None;
                }
                let is_terrain = material.surface == Surface::MultiBlend;
                let family = entry.vertex_family;
                let key = (
                    is_terrain,
                    material.double_sided,
                    family,
                    material.overlay_bias,
                );
                if let Some(index) = reflect_keys.iter().position(|&other| key == other) {
                    return Some(index);
                }
                self.reflect_variants
                    .push(rd.surface_pipeline(material, false, fixed, family, true));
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
        self.lighting = Surface2 {
            sight: &fog.create_view(&Default::default()),
            clamp_sampler: &self.clamp_sampler,
            shadow: &targets.shadow,
            compare: &self.compare_sampler,
            clouds,
        }
        .bind(device, &self.light_layout);
        self.terrain_lighting = Terrain2 {
            shadow: &targets.shadow,
            clouds,
            compare: &self.compare_sampler,
        }
        .bind(device, &self.terrain_light_layout);
        self.water_lighting = Water2 {
            shadow: &targets.shadow,
            background: &targets.background,
            bed: &targets.floor,
            reflection_map: &targets.reflection,
            clamp_sampler: &self.clamp_sampler,
            compare: &self.compare_sampler,
            clouds,
        }
        .bind(device, &self.water_light_layout);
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

pub(crate) fn color(format: wgpu::TextureFormat, blend: Blend) -> wgpu::ColorTargetState {
    let blend = match blend {
        Blend::Opaque => None,
        Blend::Alpha => Some(wgpu::BlendState::ALPHA_BLENDING),
        Blend::Additive => Some(wgpu::BlendState {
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
        }),
    };
    wgpu::ColorTargetState {
        format,
        blend,
        write_mask: wgpu::ColorWrites::ALL,
    }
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

pub(crate) fn create_surface_pipeline(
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
    let mut skinned_attrs = VERTEX;
    skinned_attrs[7].offset = std::mem::offset_of!(GpuVertex, paint) as u64;
    skinned_attrs[8].offset = std::mem::offset_of!(GpuVertex, softness) as u64;
    let (stride, attrs): (u64, &[wgpu::VertexAttribute]) = match family {
        VertexFamily::Skinned => (size_of::<GpuVertex>() as u64, &skinned_attrs),
        VertexFamily::Static => (size_of::<StaticVertex>() as u64, &STATIC_VERTEX),
        VertexFamily::Terrain => (size_of::<TerrainVertex>() as u64, &STATIC_VERTEX),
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
    let entry_point = match (family, shadow) {
        (VertexFamily::Skinned, true) => "shadow_vertex",
        (VertexFamily::Skinned, false) => "world_vertex",
        (VertexFamily::Static | VertexFamily::Terrain, true) => "shadow_static_vertex",
        (VertexFamily::Static | VertexFamily::Terrain, false) => "world_static_vertex",
    };
    let skin_const = [("fixed_skin", f64::from(fixed))];
    let constants: &[(&str, f64)] = if family == VertexFamily::Skinned {
        &skin_const
    } else {
        &[]
    };
    let blend = if material.blend == Blend::Opaque {
        Blend::Alpha
    } else {
        material.blend
    };
    let main_targets = [Some(color(HDR, blend)), Some(mask(true))];
    let reflect_targets = [Some(color(HDR, blend))];
    let frag_entry = if shadow {
        "shadow_fragment"
    } else if mirrored {
        "reflect_fragment"
    } else {
        "world_fragment"
    };
    let frag_targets: &[Option<wgpu::ColorTargetState>] = if shadow {
        &[]
    } else if mirrored {
        &reflect_targets
    } else {
        &main_targets
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if shadow {
            "caster"
        } else if mirrored {
            "reflection"
        } else {
            "world"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(entry_point),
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
            depth_write_enabled: Some(material.blend == Blend::Opaque),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: if shadow {
                wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 4.5,
                    clamp: 0.,
                }
            } else if material.overlay_bias {
                wgpu::DepthBiasState {
                    constant: -2,
                    slope_scale: -1.0,
                    clamp: 0.,
                }
            } else {
                Default::default()
            },
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) fn create_terrain_pipeline(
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
    let mut skinned_attrs = VERTEX;
    skinned_attrs[7].offset = std::mem::offset_of!(GpuVertex, paint) as u64;
    skinned_attrs[8].offset = std::mem::offset_of!(GpuVertex, softness) as u64;
    let (stride, attrs): (u64, &[wgpu::VertexAttribute]) = match family {
        VertexFamily::Skinned => (size_of::<GpuVertex>() as u64, &skinned_attrs),
        VertexFamily::Static => (size_of::<StaticVertex>() as u64, &STATIC_VERTEX),
        VertexFamily::Terrain => (size_of::<TerrainVertex>() as u64, &TERRAIN_VERTEX),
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
    let entry_point = match (family, shadow) {
        (VertexFamily::Skinned, true) => "terrain_shadow_vertex",
        (VertexFamily::Skinned, false) => "terrain_vertex",
        (VertexFamily::Static, true) => "terrain_shadow_static_vertex",
        (VertexFamily::Static, false) => "terrain_static_vertex",
        (VertexFamily::Terrain, true) => "terrain_shadow_terrain_vertex",
        (VertexFamily::Terrain, false) => "terrain_terrain_vertex",
    };
    let skin_const = [("fixed_skin", f64::from(fixed))];
    let constants: &[(&str, f64)] = if family == VertexFamily::Skinned {
        &skin_const
    } else {
        &[]
    };
    let main_targets = [Some(color(HDR, Blend::Alpha)), Some(mask(true))];
    let reflect_targets = [Some(color(HDR, Blend::Alpha))];
    let frag_entry = if shadow {
        "terrain_shadow_fragment"
    } else if mirrored {
        "terrain_reflect_fragment"
    } else {
        "terrain_fragment"
    };
    let frag_targets: &[Option<wgpu::ColorTargetState>] = if shadow {
        &[]
    } else if mirrored {
        &reflect_targets
    } else {
        &main_targets
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if shadow {
            "terrain-caster"
        } else if mirrored {
            "terrain-reflection"
        } else {
            "terrain"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(entry_point),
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
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: if shadow {
                wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 4.5,
                    clamp: 0.,
                }
            } else {
                Default::default()
            },
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) fn create_water_pipeline(
    device: &Device,
    module: &ShaderModule,
    layout: &wgpu::PipelineLayout,
    material: Material,
    fixed: bool,
    family: VertexFamily,
) -> RenderPipeline {
    let mut skinned_attrs = VERTEX;
    skinned_attrs[7].offset = std::mem::offset_of!(GpuVertex, paint) as u64;
    skinned_attrs[8].offset = std::mem::offset_of!(GpuVertex, softness) as u64;
    let (stride, attrs, entry_point): (u64, &[wgpu::VertexAttribute], &str) = match family {
        VertexFamily::Skinned => (
            size_of::<GpuVertex>() as u64,
            &skinned_attrs,
            "water_vertex",
        ),
        VertexFamily::Static => (
            size_of::<StaticVertex>() as u64,
            &STATIC_VERTEX,
            "water_static_vertex",
        ),
        VertexFamily::Terrain => (
            size_of::<TerrainVertex>() as u64,
            &STATIC_VERTEX,
            "water_static_vertex",
        ),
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
    let constants: &[(&str, f64)] = if family == VertexFamily::Skinned {
        &skin_const
    } else {
        &[]
    };
    let targets = [Some(color(HDR, Blend::Alpha)), Some(mask(true))];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("water"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(entry_point),
            buffers: &buffers,
            compilation_options: wgpu::PipelineCompilationOptions {
                constants,
                ..Default::default()
            },
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("water_fragment"),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: (!material.double_sided).then_some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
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
    pub pipeline: RenderPipeline,
    pub bind: BindGroup,
    group_layout: BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
}

impl SkyPass {
    pub fn new(rd: &RenderDevice, reflect_frame: &wgpu::Buffer, sky_cube: &TextureView) -> Self {
        let group_layout = rd.sky_layout.clone();
        let clamp_sampler = rd.clamp_sampler.clone();
        let bind = Sky0 {
            frame: reflect_frame,
            sky_cube,
            clamp_sampler: &clamp_sampler,
        }
        .bind(rd.device(), &group_layout);
        Self {
            pipeline: rd.sky_pipeline.clone(),
            bind,
            group_layout,
            clamp_sampler,
        }
    }

    pub fn rebind(
        &mut self,
        device: &Device,
        reflect_frame: &wgpu::Buffer,
        sky_cube: &TextureView,
    ) {
        self.bind = Sky0 {
            frame: reflect_frame,
            sky_cube,
            clamp_sampler: &self.clamp_sampler,
        }
        .bind(device, &self.group_layout);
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
    pub fow_clouds0: &'a TextureView,
    pub fow_clouds1: &'a TextureView,
    pub fog_opacity: &'a TextureView,
}

pub(crate) struct AtmospherePass {
    pub pipeline: RenderPipeline,
    pub bind: BindGroup,
    group_layout: BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
    repeat_sampler: wgpu::Sampler,
}

impl AtmospherePass {
    pub fn new(
        rd: &RenderDevice,
        frame: &wgpu::Buffer,
        targets: &Targets,
        textures: AtmosphereTextures<'_>,
    ) -> Self {
        let group_layout = rd.atmosphere_layout.clone();
        let clamp_sampler = rd.clamp_sampler.clone();
        let repeat_sampler = rd.repeat_sampler.clone();
        let bind = Atmosphere0 {
            frame,
            hdr: &targets.hdr,
            depth_tex: &targets.depth,
            sight: textures.sight,
            fow_clouds0: textures.fow_clouds0,
            fow_clouds1: textures.fow_clouds1,
            fog_opacity: textures.fog_opacity,
            clamp_sampler: &clamp_sampler,
            repeat_sampler: &repeat_sampler,
        }
        .bind(rd.device(), &group_layout);
        Self {
            pipeline: rd.atmosphere_pipeline.clone(),
            bind,
            group_layout,
            clamp_sampler,
            repeat_sampler,
        }
    }

    pub fn rebind(
        &mut self,
        device: &Device,
        frame: &wgpu::Buffer,
        targets: &Targets,
        textures: AtmosphereTextures<'_>,
    ) {
        self.bind = Atmosphere0 {
            frame,
            hdr: &targets.hdr,
            depth_tex: &targets.depth,
            sight: textures.sight,
            fow_clouds0: textures.fow_clouds0,
            fow_clouds1: textures.fow_clouds1,
            fog_opacity: textures.fog_opacity,
            clamp_sampler: &self.clamp_sampler,
            repeat_sampler: &self.repeat_sampler,
        }
        .bind(device, &self.group_layout);
    }
}

pub(crate) struct BloomPass {
    pub extract: RenderPipeline,
    pub blur_h: RenderPipeline,
    pub blur_v: RenderPipeline,
    pub bind_extract: BindGroup,
    pub bind_blur_h: BindGroup,
    pub bind_blur_v: BindGroup,
    group_layout: BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
}

impl BloomPass {
    pub fn new(rd: &RenderDevice, frame: &wgpu::Buffer, targets: &Targets) -> Self {
        let group_layout = rd.bloom_layout.clone();
        let clamp_sampler = rd.clamp_sampler.clone();
        let make = |source| {
            Bloom0 {
                frame,
                source,
                clamp_sampler: &clamp_sampler,
            }
            .bind(rd.device(), &group_layout)
        };
        Self {
            extract: rd.bloom_extract_pipeline.clone(),
            blur_h: rd.bloom_blur_h_pipeline.clone(),
            blur_v: rd.bloom_blur_v_pipeline.clone(),
            bind_extract: make(&targets.hdr_atmo),
            bind_blur_h: make(&targets.bloom_a),
            bind_blur_v: make(&targets.bloom_b),
            group_layout,
            clamp_sampler,
        }
    }

    pub fn rebind(&mut self, device: &Device, frame: &wgpu::Buffer, targets: &Targets) {
        let make = |source| {
            Bloom0 {
                frame,
                source,
                clamp_sampler: &self.clamp_sampler,
            }
            .bind(device, &self.group_layout)
        };
        self.bind_extract = make(&targets.hdr_atmo);
        self.bind_blur_h = make(&targets.bloom_a);
        self.bind_blur_v = make(&targets.bloom_b);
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
    pub fn new(
        rd: &RenderDevice,
        frame: &wgpu::Buffer,
        targets: &Targets,
        color_lut: &TextureView,
        config: Config,
    ) -> Self {
        let device = rd.device();
        let group = rd.post_layout.clone();
        let clamp_sampler = rd.clamp_sampler.clone();
        let bind = Post0 {
            frame,
            hdr: &targets.hdr_atmo,
            selection: &targets.selection,
            bloom: &targets.bloom_a,
            color_lut,
            clamp_sampler: &clamp_sampler,
        }
        .bind(device, &group);
        let pipeline = rd.composite_pipeline(config.format);
        Self {
            pipeline,
            bind,
            group_layout: group,
            clamp_sampler,
        }
    }

    pub fn rebind_targets(
        &mut self,
        device: &Device,
        frame: &wgpu::Buffer,
        targets: &Targets,
        color_lut: &TextureView,
    ) {
        self.bind = Post0 {
            frame,
            hdr: &targets.hdr_atmo,
            selection: &targets.selection,
            bloom: &targets.bloom_a,
            color_lut,
            clamp_sampler: &self.clamp_sampler,
        }
        .bind(device, &self.group_layout);
    }
}
