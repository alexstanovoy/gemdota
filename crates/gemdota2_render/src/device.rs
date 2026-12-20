//! Single centralized WebGPU adapter/device limits bridge (G28) and reusable
//! device-scoped shader, pipeline, sampler, and immutable texture cache (`RenderDevice`).
use crate::{
    Batching, Error, Material, Page, PageFormat, ResidencyKey, Surface, VertexFamily,
    gpu::{
        Animation0, Atmosphere0, Bloom0, Blur0, Cull0, GpuFrame, GpuMaterial, GpuPointLight,
        GpuVertex, Overlay0, Overlay1, PortraitBg0, Post0, Sky0, Surface0, Surface1, Surface2,
        Terrain0, Terrain1, Terrain2, Water0, Water1, Water2, WearableMerge0,
    },
    offscreen, overlay,
    particles::ParticlePipelines,
    pipeline, texture,
};
use std::collections::{BTreeMap, VecDeque};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type DeviceShared<T> = std::sync::Arc<T>;
#[cfg(target_arch = "wasm32")]
pub(crate) type DeviceShared<T> = std::rc::Rc<T>;

#[derive(Clone, Default)]
struct SharedCaches {
    #[cfg(not(target_arch = "wasm32"))]
    inner: std::sync::Arc<std::sync::Mutex<DeviceCaches>>,
    #[cfg(target_arch = "wasm32")]
    inner: std::rc::Rc<std::cell::RefCell<DeviceCaches>>,
}

impl SharedCaches {
    fn with<R>(&self, f: impl FnOnce(&DeviceCaches) -> R) -> Option<R> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.inner.lock().ok().map(|guard| f(&guard))
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.inner.try_borrow().ok().map(|guard| f(&guard))
        }
    }

    fn with_mut<R>(&self, f: impl FnOnce(&mut DeviceCaches) -> R) -> Option<R> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.inner.lock().ok().map(|mut guard| f(&mut guard))
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.inner
                .try_borrow_mut()
                .ok()
                .map(|mut guard| f(&mut guard))
        }
    }
}

/// Immutable device limits snapshot used for validation inside `gemdota2_render`.
#[derive(Clone, Debug)]
pub(crate) struct Limits {
    buffer_cap: u64,
    storage_cap: u64,
    max_storage_binding: u64,
    max_uniform_binding: u64,
    max_texture_2d: u32,
    max_array_layers: u32,
    max_workgroups_per_dim: u32,
    max_bind_groups: u32,
    max_bindings_per_bind_group: u32,
    max_vertex_buffers: u32,
    max_vertex_attributes: u32,
    max_vertex_stride: u32,
    max_sampled_textures: u32,
    max_samplers: u32,
    max_storage_buffers: u32,
    max_compute_workgroup_size_x: u32,
    max_compute_invocations: u32,
    max_compute_workgroup_storage: u32,
}

impl Limits {
    pub fn portable() -> Self {
        Self::from_wgpu(&wgpu::Limits::default())
    }

    pub fn from_wgpu(limits: &wgpu::Limits) -> Self {
        let buffer_cap = limits.max_buffer_size;
        let max_storage_binding = limits.max_storage_buffer_binding_size;
        Self {
            buffer_cap,
            storage_cap: max_storage_binding.min(buffer_cap),
            max_storage_binding,
            max_uniform_binding: limits.max_uniform_buffer_binding_size,
            max_texture_2d: limits.max_texture_dimension_2d,
            max_array_layers: limits.max_texture_array_layers,
            max_workgroups_per_dim: limits.max_compute_workgroups_per_dimension,
            max_bind_groups: limits.max_bind_groups,
            max_bindings_per_bind_group: limits.max_bindings_per_bind_group,
            max_vertex_buffers: limits.max_vertex_buffers,
            max_vertex_attributes: limits.max_vertex_attributes,
            max_vertex_stride: limits.max_vertex_buffer_array_stride,
            max_sampled_textures: limits.max_sampled_textures_per_shader_stage,
            max_samplers: limits.max_samplers_per_shader_stage,
            max_storage_buffers: limits.max_storage_buffers_per_shader_stage,
            max_compute_workgroup_size_x: limits.max_compute_workgroup_size_x,
            max_compute_invocations: limits.max_compute_invocations_per_workgroup,
            max_compute_workgroup_storage: limits.max_compute_workgroup_storage_size,
        }
    }

    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.buffer_cap = self.buffer_cap.min(max_bytes);
        self.storage_cap = self.max_storage_binding.min(self.buffer_cap);
        self
    }

    pub const fn buffer_cap(&self) -> u64 {
        self.buffer_cap
    }

    pub const fn storage_cap(&self) -> u64 {
        self.storage_cap
    }

    pub const fn max_storage_binding(&self) -> u64 {
        self.max_storage_binding
    }

    pub const fn max_texture_2d(&self) -> u32 {
        self.max_texture_2d
    }

    pub const fn max_array_layers(&self) -> u32 {
        self.max_array_layers
    }

    pub const fn max_workgroups_per_dim(&self) -> u32 {
        self.max_workgroups_per_dim
    }

    pub fn validate_pipelines(&self, batching: Batching) -> Result<(), Error> {
        if self.max_bind_groups < 3
            || self.max_bindings_per_bind_group < 13
            || self.max_vertex_buffers < 2
            || self.max_vertex_attributes < 10
            || (self.max_vertex_stride as usize) < size_of::<GpuVertex>()
            || self.max_sampled_textures < 15
            || self.max_samplers < 3
            || self.max_storage_buffers < 4
            || self.max_uniform_binding < size_of::<GpuFrame>() as u64
            || self.max_storage_binding < size_of::<GpuMaterial>() as u64
            || self.buffer_cap < size_of::<GpuFrame>() as u64
        {
            return Err(Error::Limit("WebGPU surface pipeline limits"));
        }
        if batching == Batching::Indirect
            && (self.max_compute_workgroup_size_x < 64
                || self.max_compute_invocations < 64
                || self.max_compute_workgroup_storage < 260
                || self.max_storage_buffers < 4)
        {
            return Err(Error::Limit(
                "indirect compaction workgroup or storage bindings",
            ));
        }
        Ok(())
    }
}

const MAX_CACHED_TEXTURES: usize = 8192;
const MAX_CACHED_TEXTURE_BYTES: u64 = 512 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TextureCacheKey {
    key: ResidencyKey,
    domain: u8,
    format: u8,
    size: [u32; 2],
    layers: u32,
    mips: u32,
}

impl TextureCacheKey {
    fn from_page(key: ResidencyKey, domain: u8, page: &Page<'_>) -> Self {
        Self {
            key,
            domain,
            format: page.format as u8,
            size: page.size,
            layers: page.layers,
            mips: page.mips,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct SurfacePipelineKey {
    shadow: bool,
    blend: u8,
    double_sided: bool,
    fixed_skin: bool,
    family: u8,
    mirrored: bool,
    overlay_bias: bool,
}

#[derive(Default)]
struct DeviceCaches {
    surface: BTreeMap<SurfacePipelineKey, wgpu::RenderPipeline>,
    terrain: BTreeMap<(bool, bool, bool), wgpu::RenderPipeline>,
    water: BTreeMap<bool, wgpu::RenderPipeline>,
    composite: BTreeMap<u8, wgpu::RenderPipeline>,
    overlay: BTreeMap<
        u8,
        (
            wgpu::RenderPipeline,
            wgpu::RenderPipeline,
            wgpu::RenderPipeline,
        ),
    >,
    cull_pipeline: Option<wgpu::ComputePipeline>,
    animation_pipeline: Option<wgpu::ComputePipeline>,
    wearable_merge_pipeline: Option<wgpu::ComputePipeline>,
    particle_eval_pipeline: Option<wgpu::ComputePipeline>,
    particle_eval_compiles: u64,
    textures: BTreeMap<TextureCacheKey, (wgpu::TextureView, u64)>,
    texture_order: VecDeque<TextureCacheKey>,
    texture_bytes: u64,
    #[cfg(feature = "snapshot")]
    zero_scratch: Vec<u8>,
}

impl DeviceCaches {
    fn insert_texture(&mut self, key: TextureCacheKey, view: wgpu::TextureView, bytes: u64) {
        if self.textures.contains_key(&key) {
            return;
        }
        while (self.textures.len() >= MAX_CACHED_TEXTURES
            || self.texture_bytes.saturating_add(bytes) > MAX_CACHED_TEXTURE_BYTES)
            && let Some(evicted_key) = self.texture_order.pop_front()
        {
            if let Some((_, evicted_bytes)) = self.textures.remove(&evicted_key) {
                self.texture_bytes = self.texture_bytes.saturating_sub(evicted_bytes);
            }
        }
        if bytes <= MAX_CACHED_TEXTURE_BYTES {
            self.textures.insert(key, (view, bytes));
            self.texture_order.push_back(key);
            self.texture_bytes = self.texture_bytes.saturating_add(bytes);
        }
    }
}

/// Device-scoped immutable shader, layout, sampler, pipeline, and content-addressed
/// texture residency cache shared across `Renderer` instances on one `wgpu::Device`.
#[derive(Clone)]
pub struct RenderDevice {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub(crate) surface_module: wgpu::ShaderModule,
    pub(crate) surface_scene_layout: wgpu::BindGroupLayout,
    pub(crate) surface_page_layout: wgpu::BindGroupLayout,
    pub(crate) surface_light_layout: wgpu::BindGroupLayout,
    pub(crate) surface_main_layout: wgpu::PipelineLayout,
    pub(crate) surface_depth_layout: wgpu::PipelineLayout,
    pub(crate) terrain_module: wgpu::ShaderModule,
    pub(crate) terrain_scene_layout: wgpu::BindGroupLayout,
    pub(crate) terrain_page_layout: wgpu::BindGroupLayout,
    pub(crate) terrain_light_layout: wgpu::BindGroupLayout,
    pub(crate) terrain_main_layout: wgpu::PipelineLayout,
    pub(crate) terrain_depth_layout: wgpu::PipelineLayout,
    pub(crate) water_module: wgpu::ShaderModule,
    pub(crate) water_scene_layout: wgpu::BindGroupLayout,
    pub(crate) water_page_layout: wgpu::BindGroupLayout,
    pub(crate) water_light_layout: wgpu::BindGroupLayout,
    pub(crate) water_main_layout: wgpu::PipelineLayout,
    pub(crate) sky_layout: wgpu::BindGroupLayout,
    pub(crate) sky_pipeline: wgpu::RenderPipeline,
    pub(crate) repeat_sampler: wgpu::Sampler,
    pub(crate) clamp_sampler: wgpu::Sampler,
    pub(crate) compare_sampler: wgpu::Sampler,
    pub(crate) post_module: wgpu::ShaderModule,
    pub(crate) post_layout: wgpu::BindGroupLayout,
    pub(crate) post_pipeline_layout: wgpu::PipelineLayout,
    pub(crate) atmosphere_layout: wgpu::BindGroupLayout,
    pub(crate) atmosphere_pipeline: wgpu::RenderPipeline,
    pub(crate) bloom_layout: wgpu::BindGroupLayout,
    pub(crate) bloom_extract_pipeline: wgpu::RenderPipeline,
    pub(crate) bloom_blur_h_pipeline: wgpu::RenderPipeline,
    pub(crate) bloom_blur_v_pipeline: wgpu::RenderPipeline,
    pub(crate) white_2d_array: wgpu::TextureView,
    pub(crate) white_cube: wgpu::TextureView,
    pub(crate) identity_lut: wgpu::TextureView,
    pub(crate) cull_layout: wgpu::BindGroupLayout,
    pub(crate) animation_layout: wgpu::BindGroupLayout,
    pub(crate) wearable_merge_layout: wgpu::BindGroupLayout,
    pub(crate) overlay_module: wgpu::ShaderModule,
    pub(crate) overlay_group0_layout: wgpu::BindGroupLayout,
    pub(crate) overlay_group1_layout: wgpu::BindGroupLayout,
    pub(crate) overlay_pipeline_layout: wgpu::PipelineLayout,
    pub(crate) overlay_blur_pipeline: wgpu::RenderPipeline,
    pub(crate) overlay_blur_screen_pipeline: wgpu::RenderPipeline,
    pub(crate) overlay_blur_premul_pipeline: wgpu::RenderPipeline,
    pub(crate) blur_layout: wgpu::BindGroupLayout,
    pub(crate) blur_pipeline: wgpu::RenderPipeline,
    pub(crate) portrait_bg_layout: wgpu::BindGroupLayout,
    pub(crate) portrait_bg_pipeline: wgpu::RenderPipeline,
    pub(crate) unfogged_sight: wgpu::TextureView,
    pub(crate) empty_point_lights: wgpu::Buffer,
    pub(crate) offscreen_lighting: wgpu::BindGroup,
    pub(crate) offscreen_terrain_lighting: wgpu::BindGroup,
    pub(crate) particle_pipelines: DeviceShared<ParticlePipelines>,
    caches: SharedCaches,
}

impl RenderDevice {
    /// Compile shared WGSL modules, layouts, samplers, and static pipelines once for `device`.
    #[must_use]
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let surface_module = pipeline::shader(
            &device,
            "surface",
            include_str!(concat!(env!("OUT_DIR"), "/surface.wgsl")),
        );
        let surface_scene_layout = Surface0::layout(&device);
        let surface_page_layout = Surface1::layout(&device);
        let surface_light_layout = Surface2::layout(&device);
        let surface_main_layout = pipeline::layout(
            &device,
            &[
                Some(&surface_scene_layout),
                Some(&surface_page_layout),
                Some(&surface_light_layout),
            ],
        );
        let surface_depth_layout = pipeline::layout(
            &device,
            &[Some(&surface_scene_layout), Some(&surface_page_layout)],
        );
        let terrain_module = pipeline::shader(
            &device,
            "terrain",
            include_str!(concat!(env!("OUT_DIR"), "/terrain.wgsl")),
        );
        let terrain_scene_layout = Terrain0::layout(&device);
        let terrain_page_layout = Terrain1::layout(&device);
        let terrain_light_layout = Terrain2::layout(&device);
        let terrain_main_layout = pipeline::layout(
            &device,
            &[
                Some(&terrain_scene_layout),
                Some(&terrain_page_layout),
                Some(&terrain_light_layout),
            ],
        );
        let terrain_depth_layout = pipeline::layout(
            &device,
            &[Some(&terrain_scene_layout), Some(&terrain_page_layout)],
        );
        let water_module = pipeline::shader(
            &device,
            "water",
            include_str!(concat!(env!("OUT_DIR"), "/water.wgsl")),
        );
        let water_scene_layout = Water0::layout(&device);
        let water_page_layout = Water1::layout(&device);
        let water_light_layout = Water2::layout(&device);
        let water_main_layout = pipeline::layout(
            &device,
            &[
                Some(&water_scene_layout),
                Some(&water_page_layout),
                Some(&water_light_layout),
            ],
        );
        let sky_module = pipeline::shader(
            &device,
            "sky",
            include_str!(concat!(env!("OUT_DIR"), "/sky.wgsl")),
        );
        let sky_layout = Sky0::layout(&device);
        let sky_pipeline_layout = pipeline::layout(&device, &[Some(&sky_layout)]);
        let sky_pipeline =
            pipeline::create_sky_pipeline(&device, &sky_module, &sky_pipeline_layout);
        let repeat_sampler = pipeline::sampler(&device, true, false);
        let clamp_sampler = pipeline::sampler(&device, false, false);
        let compare_sampler = pipeline::sampler(&device, false, true);

        let post_module = pipeline::shader(
            &device,
            "composite",
            include_str!(concat!(env!("OUT_DIR"), "/post.wgsl")),
        );
        let post_layout = Post0::layout(&device);
        let post_pipeline_layout = pipeline::layout(&device, &[Some(&post_layout)]);

        let atmosphere_module = pipeline::shader(
            &device,
            "atmosphere",
            include_str!(concat!(env!("OUT_DIR"), "/atmosphere.wgsl")),
        );
        let atmosphere_layout = Atmosphere0::layout(&device);
        let atmosphere_pipeline_layout = pipeline::layout(&device, &[Some(&atmosphere_layout)]);
        let atmosphere_pipeline = pipeline::create_fullscreen_hdr_pipeline(
            &device,
            &atmosphere_module,
            &atmosphere_pipeline_layout,
            "atmosphere",
            "atmosphere",
        );

        let bloom_module = pipeline::shader(
            &device,
            "bloom",
            include_str!(concat!(env!("OUT_DIR"), "/bloom.wgsl")),
        );
        let bloom_layout = Bloom0::layout(&device);
        let bloom_pipeline_layout = pipeline::layout(&device, &[Some(&bloom_layout)]);
        let bloom_extract_pipeline = pipeline::create_fullscreen_hdr_pipeline(
            &device,
            &bloom_module,
            &bloom_pipeline_layout,
            "bloom-extract",
            "extract",
        );
        let bloom_blur_h_pipeline = pipeline::create_fullscreen_hdr_pipeline(
            &device,
            &bloom_module,
            &bloom_pipeline_layout,
            "bloom-blur-h",
            "blur_h",
        );
        let bloom_blur_v_pipeline = pipeline::create_fullscreen_hdr_pipeline(
            &device,
            &bloom_module,
            &bloom_pipeline_layout,
            "bloom-blur-v",
            "blur_v",
        );

        let white_2d_array_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fallback-white-2d-array"),
            size: texture::extent([1, 1], 1),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            white_2d_array_tex.as_image_copy(),
            &[255u8; 4],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            texture::extent([1, 1], 1),
        );
        let white_2d_array = white_2d_array_tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let white_cube_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fallback-white-cube"),
            size: texture::extent([1, 1], 6),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            white_cube_tex.as_image_copy(),
            &[255u8; 4 * 6],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            texture::extent([1, 1], 6),
        );
        let white_cube = white_cube_tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..Default::default()
        });
        let identity_lut = upload_lut_3d(&device, &queue, &identity_lut_bytes());

        let cull_layout = Cull0::layout(&device);
        let animation_layout = Animation0::layout(&device);
        let wearable_merge_layout = WearableMerge0::layout(&device);

        let overlay_module = pipeline::shader(
            &device,
            "overlay",
            include_str!(concat!(env!("OUT_DIR"), "/overlay.wgsl")),
        );
        let overlay_group0_layout = Overlay0::layout(&device);
        let overlay_group1_layout = Overlay1::layout(&device);
        let overlay_pipeline_layout = pipeline::layout(
            &device,
            &[Some(&overlay_group0_layout), Some(&overlay_group1_layout)],
        );
        let (overlay_blur_pipeline, overlay_blur_screen_pipeline, overlay_blur_premul_pipeline) =
            overlay::create_overlay_blur_pipelines(
                &device,
                &overlay_module,
                &overlay_pipeline_layout,
            );

        let blur_module = pipeline::shader(
            &device,
            "offscreen-blur",
            include_str!(concat!(env!("OUT_DIR"), "/blur.wgsl")),
        );
        let blur_layout = Blur0::layout(&device);
        let blur_pipeline = offscreen::create_blur_pipeline(&device, &blur_module, &blur_layout);

        let portrait_bg_module = pipeline::shader(
            &device,
            "offscreen-portrait-bg",
            include_str!(concat!(env!("OUT_DIR"), "/portraitbg.wgsl")),
        );
        let portrait_bg_layout = PortraitBg0::layout(&device);
        let portrait_bg_pipeline = offscreen::create_portrait_bg_pipeline(
            &device,
            &portrait_bg_module,
            &portrait_bg_layout,
        );

        let unfogged_tex = texture::texture(
            &device,
            "ui-unfogged-sight",
            [1, 1],
            wgpu::TextureFormat::R8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        queue.write_texture(
            unfogged_tex.as_image_copy(),
            &[255u8],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(1),
                rows_per_image: Some(1),
            },
            texture::extent([1, 1], 1),
        );
        let unfogged_sight = unfogged_tex.create_view(&Default::default());
        let dummy_depth = texture::texture(
            &device,
            "offscreen-dummy-depth",
            [1, 1],
            texture::DEPTH,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let empty_point_lights = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen-empty-point-lights"),
            size: size_of::<GpuPointLight>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let offscreen_lighting = Surface2 {
            sight: &unfogged_sight,
            clamp_sampler: &clamp_sampler,
            shadow: &dummy_depth,
            compare: &compare_sampler,
            clouds: &white_2d_array,
        }
        .bind(&device, &surface_light_layout);
        let offscreen_terrain_lighting = Terrain2 {
            shadow: &dummy_depth,
            clouds: &white_2d_array,
            compare: &compare_sampler,
        }
        .bind(&device, &terrain_light_layout);
        let particle_pipelines = DeviceShared::new(ParticlePipelines::new(&device));

        Self {
            device,
            queue,
            surface_module,
            surface_scene_layout,
            surface_page_layout,
            surface_light_layout,
            surface_main_layout,
            surface_depth_layout,
            terrain_module,
            terrain_scene_layout,
            terrain_page_layout,
            terrain_light_layout,
            terrain_main_layout,
            terrain_depth_layout,
            water_module,
            water_scene_layout,
            water_page_layout,
            water_light_layout,
            water_main_layout,
            sky_layout,
            sky_pipeline,
            repeat_sampler,
            clamp_sampler,
            compare_sampler,
            post_module,
            post_layout,
            post_pipeline_layout,
            atmosphere_layout,
            atmosphere_pipeline,
            bloom_layout,
            bloom_extract_pipeline,
            bloom_blur_h_pipeline,
            bloom_blur_v_pipeline,
            white_2d_array,
            white_cube,
            identity_lut,
            cull_layout,
            animation_layout,
            wearable_merge_layout,
            overlay_module,
            overlay_group0_layout,
            overlay_group1_layout,
            overlay_pipeline_layout,
            overlay_blur_pipeline,
            overlay_blur_screen_pipeline,
            overlay_blur_premul_pipeline,
            blur_layout,
            blur_pipeline,
            portrait_bg_layout,
            portrait_bg_pipeline,
            unfogged_sight,
            empty_point_lights,
            offscreen_lighting,
            offscreen_terrain_lighting,
            particle_pipelines,
            caches: SharedCaches::default(),
        }
    }

    #[must_use]
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    #[must_use]
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub(crate) fn create_color_lut_3d(&self, bytes: &[u8]) -> Result<wgpu::TextureView, Error> {
        if bytes.len() != gemdota2_assets::COLOR_LUT_BYTES {
            return Err(Error::Invalid("color LUT byte length"));
        }
        Ok(upload_lut_3d(&self.device, &self.queue, bytes))
    }

    /// Release cached content-addressed texture views (e.g. between unrelated packs).
    pub fn clear_texture_cache(&self) {
        self.caches.with_mut(|caches| {
            caches.textures.clear();
            caches.texture_order.clear();
            caches.texture_bytes = 0;
        });
    }

    /// True if `RenderDevice` already holds a cached immutable GPU texture view for `key`.
    #[must_use]
    pub fn has_cached_texture(&self, key: ResidencyKey) -> bool {
        let probe = TextureCacheKey {
            key,
            domain: 0,
            format: 0,
            size: [0, 0],
            layers: 0,
            mips: 0,
        };
        self.caches
            .with(|caches| {
                caches
                    .textures
                    .range(probe..)
                    .next()
                    .is_some_and(|(k, _)| k.key == key)
            })
            .unwrap_or(false)
    }

    pub(crate) fn cached_overlay_texture(
        &self,
        key: ResidencyKey,
        format: PageFormat,
        size: [u32; 2],
        layers: u32,
        mips: u32,
    ) -> Option<(wgpu::TextureView, u64)> {
        let cache_key = TextureCacheKey {
            key,
            domain: 1,
            format: format as u8,
            size,
            layers,
            mips,
        };
        self.caches
            .with(|caches| caches.textures.get(&cache_key).cloned())
            .flatten()
    }

    fn cached_map<K: Ord + Copy, V: Clone>(
        &self,
        map: impl Fn(&DeviceCaches) -> &BTreeMap<K, V>,
        map_mut: impl Fn(&mut DeviceCaches) -> &mut BTreeMap<K, V>,
        key: K,
        build: impl FnOnce() -> V,
    ) -> V {
        if let Some(hit) = self
            .caches
            .with(|caches| map(caches).get(&key).cloned())
            .flatten()
        {
            return hit;
        }
        let compiled = build();
        self.caches.with_mut(|caches| {
            map_mut(caches)
                .entry(key)
                .or_insert_with(|| compiled.clone());
        });
        compiled
    }

    pub(crate) fn surface_pipeline(
        &self,
        material: Material,
        shadow: bool,
        fixed: bool,
        family: VertexFamily,
        mirrored: bool,
    ) -> wgpu::RenderPipeline {
        if material.surface == Surface::Water {
            return self.water_pipeline(material);
        }
        if material.surface == Surface::MultiBlend {
            return self.terrain_pipeline(material, shadow, mirrored);
        }
        let key = SurfacePipelineKey {
            shadow,
            blend: material.blend as u8,
            double_sided: material.double_sided,
            fixed_skin: fixed && family == VertexFamily::Skinned,
            family: family as u8,
            mirrored,
            overlay_bias: !shadow && material.overlay_bias,
        };
        let pipe_layout = if shadow {
            &self.surface_depth_layout
        } else {
            &self.surface_main_layout
        };
        self.cached_map(
            |c| &c.surface,
            |c| &mut c.surface,
            key,
            || {
                pipeline::create_geometry_pipeline(
                    &self.device,
                    &self.surface_module,
                    pipe_layout,
                    pipeline::SurfacePipelineSpec {
                        material,
                        shadow,
                        fixed,
                        family,
                        mirrored,
                    },
                )
            },
        )
    }

    pub(crate) fn terrain_pipeline(
        &self,
        material: Material,
        shadow: bool,
        mirrored: bool,
    ) -> wgpu::RenderPipeline {
        let key = (shadow, material.double_sided, mirrored);
        let pipe_layout = if shadow {
            &self.terrain_depth_layout
        } else {
            &self.terrain_main_layout
        };
        self.cached_map(
            |c| &c.terrain,
            |c| &mut c.terrain,
            key,
            || {
                pipeline::create_geometry_pipeline(
                    &self.device,
                    &self.terrain_module,
                    pipe_layout,
                    pipeline::SurfacePipelineSpec {
                        material,
                        shadow,
                        fixed: false,
                        family: VertexFamily::Terrain,
                        mirrored,
                    },
                )
            },
        )
    }

    pub(crate) fn water_pipeline(&self, material: Material) -> wgpu::RenderPipeline {
        self.cached_map(
            |c| &c.water,
            |c| &mut c.water,
            material.double_sided,
            || {
                pipeline::create_geometry_pipeline(
                    &self.device,
                    &self.water_module,
                    &self.water_main_layout,
                    pipeline::SurfacePipelineSpec {
                        material,
                        shadow: false,
                        fixed: false,
                        family: VertexFamily::Static,
                        mirrored: false,
                    },
                )
            },
        )
    }

    pub(crate) fn composite_pipeline(&self, format: PageFormat) -> wgpu::RenderPipeline {
        self.cached_map(
            |c| &c.composite,
            |c| &mut c.composite,
            format as u8,
            || {
                pipeline::create_composite_pipeline(
                    &self.device,
                    &self.post_module,
                    &self.post_pipeline_layout,
                    format,
                )
            },
        )
    }

    pub(crate) fn overlay_pipelines(
        &self,
        format: PageFormat,
    ) -> (
        wgpu::RenderPipeline,
        wgpu::RenderPipeline,
        wgpu::RenderPipeline,
    ) {
        self.cached_map(
            |c| &c.overlay,
            |c| &mut c.overlay,
            format as u8,
            || {
                overlay::create_overlay_pipelines(
                    &self.device,
                    &self.overlay_module,
                    &self.overlay_pipeline_layout,
                    format,
                )
            },
        )
    }

    fn cached_compute(
        &self,
        get: impl Fn(&DeviceCaches) -> Option<wgpu::ComputePipeline>,
        set: impl FnOnce(&mut DeviceCaches, wgpu::ComputePipeline),
        build: impl FnOnce() -> wgpu::ComputePipeline,
    ) -> wgpu::ComputePipeline {
        if let Some(p) = self.caches.with(&get).flatten() {
            return p;
        }
        let compiled = build();
        self.caches.with_mut(|caches| {
            if get(caches).is_none() {
                set(caches, compiled.clone());
            }
        });
        compiled
    }

    fn build_compute(
        &self,
        shader_name: &'static str,
        wgsl: &'static str,
        label: &str,
        layout: &wgpu::BindGroupLayout,
        entry_point: &str,
    ) -> wgpu::ComputePipeline {
        let module = pipeline::shader(&self.device, shader_name, wgsl);
        self.device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline::layout(&self.device, &[Some(layout)])),
                module: &module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
    }

    pub(crate) fn cull_pipeline(&self) -> wgpu::ComputePipeline {
        self.cached_compute(
            |c| c.cull_pipeline.clone(),
            |c, p| c.cull_pipeline = Some(p),
            || {
                self.build_compute(
                    "cull",
                    include_str!(concat!(env!("OUT_DIR"), "/cull.wgsl")),
                    "compact",
                    &self.cull_layout,
                    "cull",
                )
            },
        )
    }

    pub(crate) fn animation_pipeline(&self) -> wgpu::ComputePipeline {
        self.cached_compute(
            |c| c.animation_pipeline.clone(),
            |c, p| c.animation_pipeline = Some(p),
            || {
                self.build_compute(
                    "animation",
                    include_str!(concat!(env!("OUT_DIR"), "/animation.wgsl")),
                    "sample authored pose",
                    &self.animation_layout,
                    "animate",
                )
            },
        )
    }

    pub(crate) fn wearable_merge_pipeline(&self) -> wgpu::ComputePipeline {
        self.cached_compute(
            |c| c.wearable_merge_pipeline.clone(),
            |c, p| c.wearable_merge_pipeline = Some(p),
            || {
                self.build_compute(
                    "wearable-merge",
                    include_str!(concat!(env!("OUT_DIR"), "/wearablemerge.wgsl")),
                    "wearable bone merge",
                    &self.wearable_merge_layout,
                    "merge_wearables",
                )
            },
        )
    }

    pub(crate) fn particle_eval_pipeline(&self) -> wgpu::ComputePipeline {
        self.cached_compute(
            |c| c.particle_eval_pipeline.clone(),
            |c, p| {
                c.particle_eval_pipeline = Some(p);
                c.particle_eval_compiles = c.particle_eval_compiles.saturating_add(1);
            },
            || gemdota2_particles::gpu::compute::create_pipeline(&self.device),
        )
    }

    #[must_use]
    pub fn particle_eval_pipeline_compiles(&self) -> u64 {
        self.caches
            .with(|caches| caches.particle_eval_compiles)
            .unwrap_or(0)
    }

    pub(crate) fn upload_cached_world_page(
        &self,
        key: Option<ResidencyKey>,
        page: &Page<'_>,
    ) -> wgpu::TextureView {
        if let Some(k) = key {
            let cache_key = TextureCacheKey::from_page(k, 0, page);
            if let Some((view, _)) = self
                .caches
                .with(|caches| caches.textures.get(&cache_key).cloned())
                .flatten()
            {
                return view;
            }
            let view = texture::upload_page(page, &self.device, &self.queue);
            let bytes = page.data.len() as u64;
            self.caches.with_mut(|caches| {
                caches.insert_texture(cache_key, view.clone(), bytes);
            });
            view
        } else {
            texture::upload_page(page, &self.device, &self.queue)
        }
    }

    pub(crate) fn upload_cached_cube_page(
        &self,
        key: Option<ResidencyKey>,
        page: &Page<'_>,
    ) -> wgpu::TextureView {
        if let Some(k) = key {
            let cache_key = TextureCacheKey::from_page(k, 2, page);
            if let Some((view, _)) = self
                .caches
                .with(|caches| caches.textures.get(&cache_key).cloned())
                .flatten()
            {
                return view;
            }
            let view = texture::upload_cube_page(page, &self.device, &self.queue);
            let bytes = page.data.len() as u64;
            self.caches.with_mut(|caches| {
                caches.insert_texture(cache_key, view.clone(), bytes);
            });
            view
        } else {
            texture::upload_cube_page(page, &self.device, &self.queue)
        }
    }

    pub(crate) fn upload_cached_overlay_page(
        &self,
        key: Option<ResidencyKey>,
        page: &Page<'_>,
        mutable: bool,
    ) -> wgpu::TextureView {
        if mutable {
            return texture::upload_overlay_page(page, &self.device, &self.queue, true);
        }
        if let Some(k) = key {
            let cache_key = TextureCacheKey::from_page(k, 1, page);
            if let Some((view, _)) = self
                .caches
                .with(|caches| caches.textures.get(&cache_key).cloned())
                .flatten()
            {
                return view;
            }
            let view = texture::upload_overlay_page(page, &self.device, &self.queue, false);
            let bytes = page.data.len() as u64;
            self.caches.with_mut(|caches| {
                caches.insert_texture(cache_key, view.clone(), bytes);
            });
            view
        } else {
            texture::upload_overlay_page(page, &self.device, &self.queue, false)
        }
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn zero_r8_texture(&self, target: &wgpu::Texture) {
        let w = target.width();
        let h = target.height();
        let needed = (w as usize) * (h as usize);
        let uploaded = self.caches.with_mut(|caches| {
            if caches.zero_scratch.len() < needed {
                caches.zero_scratch.resize(needed, 0);
            }
            let _ = texture::Patch {
                texture: target,
                layer: 0,
                origin: [0, 0],
                size: [w, h],
                bytes: &caches.zero_scratch[..needed],
            }
            .upload(&self.queue);
        });
        if uploaded.is_none() {
            let zeros = vec![0u8; needed];
            let _ = texture::Patch {
                texture: target,
                layer: 0,
                origin: [0, 0],
                size: [w, h],
                bytes: &zeros,
            }
            .upload(&self.queue);
        }
    }
}

fn identity_lut_bytes() -> Vec<u8> {
    let side = gemdota2_assets::COLOR_LUT_SIZE as usize;
    let mut out = Vec::with_capacity(gemdota2_assets::COLOR_LUT_BYTES);
    for b in 0..side {
        for g in 0..side {
            for r in 0..side {
                out.push((r * 17) as u8);
                out.push((g * 17) as u8);
                out.push((b * 17) as u8);
                out.push(255);
            }
        }
    }
    out
}

fn upload_lut_3d(device: &wgpu::Device, queue: &wgpu::Queue, bytes: &[u8]) -> wgpu::TextureView {
    let side = gemdota2_assets::COLOR_LUT_SIZE;
    let size = wgpu::Extent3d {
        width: side,
        height: side,
        depth_or_array_layers: side,
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("color-correction-lut-3d"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        tex.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(side * 4),
            rows_per_image: Some(side),
        },
        size,
    );
    tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D3),
        ..Default::default()
    })
}
