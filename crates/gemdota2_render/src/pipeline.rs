use crate::{
    Blend, Config, Material,
    gpu::*,
    texture::{self, DEPTH, HDR},
};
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

pub(crate) struct Targets {
    pub depth: TextureView,
    pub hdr: TextureView,
    pub shadow: TextureView,
    pub selection: TextureView,
    pub background: TextureView,
    pub floor: TextureView,
}

impl Targets {
    pub fn new(device: &Device, config: Config, water: bool) -> Self {
        let attachment = Usage::RENDER_ATTACHMENT;
        let sampled = attachment | Usage::TEXTURE_BINDING;
        let view = |name, size, format, usage| {
            texture::texture(device, name, size, format, usage).create_view(&Default::default())
        };
        let depth_usage = if water || cfg!(feature = "snapshot") {
            attachment | Usage::COPY_SRC
        } else {
            attachment
        };
        let extent = if water { config.size } else { [1, 1] };
        let copy = Usage::TEXTURE_BINDING | Usage::COPY_DST;
        Self {
            background: view("refraction", extent, HDR, copy),
            floor: view("bed", extent, DEPTH, copy),
            depth: view("depth", config.size, DEPTH, depth_usage),
            hdr: view("scene color", config.size, HDR, sampled | Usage::COPY_SRC),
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
            attachment | Usage::COPY_SRC
        } else {
            attachment
        };
        if water {
            let copy = Usage::TEXTURE_BINDING | Usage::COPY_DST;
            self.background = view("refraction", config.size, HDR, copy);
            self.floor = view("bed", config.size, DEPTH, copy);
        }
        self.depth = view("depth", config.size, DEPTH, depth_usage);
        self.hdr = view("scene color", config.size, HDR, sampled | Usage::COPY_SRC);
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
    pub scene_layout: BindGroupLayout,
    pub repeat_sampler: wgpu::Sampler,
    pub lighting: BindGroup,
    light_layout: BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
    compare_sampler: wgpu::Sampler,
    pub pages: Vec<BindGroup>,
    pub variants: Vec<RenderPipeline>,
    pub per_draw: Vec<usize>,
}

pub(crate) struct Bindings<'a> {
    pub frame: &'a wgpu::Buffer,
    pub slots: &'a wgpu::Buffer,
    pub bones: &'a wgpu::Buffer,
    pub parameters: &'a wgpu::Buffer,
    pub pages: &'a [TextureView],
    pub fog: &'a wgpu::Texture,
    pub targets: &'a Targets,
}

impl SurfacePass {
    pub fn new(
        device: &Device,
        inputs: Bindings<'_>,
        materials: &[Material],
        buckets: &[GpuBucket],
        fixed: bool,
    ) -> Self {
        let scene_layout = Surface0::layout(device);
        let page_layout = Surface1::layout(device);
        let light_layout = Surface2::layout(device);
        let repeat_sampler = sampler(device, true, false);
        let scene = Surface0 {
            frame: inputs.frame,
            slots: inputs.slots,
            bones: inputs.bones,
            materials: inputs.parameters,
            repeat_sampler: &repeat_sampler,
        }
        .bind(device, &scene_layout);
        let clamp_sampler = sampler(device, false, false);
        let compare_sampler = sampler(device, false, true);
        let lighting = Surface2 {
            sight: &inputs.fog.create_view(&Default::default()),
            clamp_sampler: &clamp_sampler,
            shadow: &inputs.targets.shadow,
            background: &inputs.targets.background,
            bed: &inputs.targets.floor,
            compare: &compare_sampler,
        }
        .bind(device, &light_layout);
        let pages = materials
            .iter()
            .map(|m| {
                // An absent optional input is never sampled. Alias the bound colour
                // view so the layout is common without allocating stand-in textures.
                let view = |image: Option<crate::Image>| {
                    &inputs.pages[image.unwrap_or(m.color).page.get() as usize]
                };
                // Terrain spends the hero family's unused lookup bindings on
                // layer normals to stay below the core sampled texture limit.
                let normal = |i: usize| m.terrain.and_then(|l| l[i].normal).map(|n| n.0);
                Surface1 {
                    colors: view(Some(m.color)),
                    layer_one: view(m.terrain.map(|l| l[1].color)),
                    layer_two: view(m.terrain.map(|l| l[2].color)),
                    layer_three: view(m.terrain.map(|l| l[3].color)),
                    normals: view(normal(0).or(m.normal.map(|n| n.0))),
                    mask_one: view(m.masks[0]),
                    mask_two: view(normal(1).or(m.masks[1])),
                    fresnel_warp: view(normal(2).or(m.fresnel)),
                    diffuse_warp: view(normal(3).or(m.diffuse_warp)),
                }
                .bind(device, &page_layout)
            })
            .collect();
        let module = shader(
            device,
            "surface",
            include_str!(concat!(env!("OUT_DIR"), "/surface.wgsl")),
        );
        let main = layout(
            device,
            &[Some(&scene_layout), Some(&page_layout), Some(&light_layout)],
        );
        let depth = layout(device, &[Some(&scene_layout), Some(&page_layout)]);
        let mut variants = Vec::new();
        let mut keys = Vec::new();
        let per_draw = buckets
            .iter()
            .map(|bucket| {
                let material = materials[bucket.material as usize];
                let shadow = bucket.plane_base != 0;
                let key = (shadow, material.blend, material.double_sided);
                if let Some(index) = keys.iter().position(|&other| key == other) {
                    return index;
                }
                let layout = if shadow { &depth } else { &main };
                variants.push(surface(device, &module, layout, material, shadow, fixed));
                keys.push(key);
                keys.len() - 1
            })
            .collect();
        Self {
            scene,
            scene_layout,
            repeat_sampler,
            lighting,
            light_layout,
            clamp_sampler,
            compare_sampler,
            pages,
            variants,
            per_draw,
        }
    }

    pub fn rebind_targets(&mut self, device: &Device, fog: &wgpu::Texture, targets: &Targets) {
        self.lighting = Surface2 {
            sight: &fog.create_view(&Default::default()),
            clamp_sampler: &self.clamp_sampler,
            shadow: &targets.shadow,
            background: &targets.background,
            bed: &targets.floor,
            compare: &self.compare_sampler,
        }
        .bind(device, &self.light_layout);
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
            alpha: wgpu::BlendComponent::OVER,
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

const _: () = {
    assert!(std::mem::offset_of!(GpuVertex, blend) == VERTEX[3].offset as usize);
    assert!(std::mem::offset_of!(GpuVertex, uv) == VERTEX[6].offset as usize);
    assert!(std::mem::offset_of!(GpuVertex, joints) == VERTEX[4].offset as usize);
    assert!(std::mem::offset_of!(GpuVertex, weights) == VERTEX[5].offset as usize);
};

fn surface(
    device: &Device,
    module: &ShaderModule,
    layout: &wgpu::PipelineLayout,
    material: Material,
    shadow: bool,
    fixed: bool,
) -> RenderPipeline {
    let mut attributes = VERTEX;
    attributes[7].offset = std::mem::offset_of!(GpuVertex, paint) as u64;
    attributes[8].offset = std::mem::offset_of!(GpuVertex, softness) as u64;
    let buffers = [
        Some(wgpu::VertexBufferLayout {
            array_stride: size_of::<GpuVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attributes,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: 8,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![7 => Uint32x2],
        }),
    ];
    let blend = if material.blend == Blend::Opaque {
        Blend::Alpha
    } else {
        material.blend
    };
    let targets = [Some(color(HDR, blend)), Some(mask(true))];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if shadow { "caster" } else { "world" }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(if shadow {
                "shadow_vertex"
            } else {
                "world_vertex"
            }),
            buffers: &buffers,
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[("fixed_skin", f64::from(fixed))],
                ..Default::default()
            },
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(if shadow {
                "shadow_fragment"
            } else {
                "world_fragment"
            }),
            compilation_options: Default::default(),
            targets: if shadow { &[] } else { &targets },
        }),
        primitive: wgpu::PrimitiveState {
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
                    constant: 1,
                    slope_scale: 1.,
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

pub(crate) struct Composite {
    pub pipeline: RenderPipeline,
    pub bind: BindGroup,
    group_layout: BindGroupLayout,
}

impl Composite {
    pub fn new(device: &Device, frame: &wgpu::Buffer, targets: &Targets, config: Config) -> Self {
        let module = shader(
            device,
            "composite",
            include_str!(concat!(env!("OUT_DIR"), "/post.wgsl")),
        );
        let group = Post0::layout(device);
        let bind = Post0 {
            frame,
            hdr: &targets.hdr,
            selection: &targets.selection,
        }
        .bind(device, &group);
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            layout: Some(&layout(device, &[Some(&group)])),
            label: Some("composite"),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("composite"),
                compilation_options: Default::default(),
                targets: &[Some(color(
                    texture::to_wgpu_format(config.format),
                    Blend::Opaque,
                ))],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            bind,
            group_layout: group,
        }
    }

    pub fn rebind_targets(&mut self, device: &Device, frame: &wgpu::Buffer, targets: &Targets) {
        self.bind = Post0 {
            frame,
            hdr: &targets.hdr,
            selection: &targets.selection,
        }
        .bind(device, &self.group_layout);
    }
}
