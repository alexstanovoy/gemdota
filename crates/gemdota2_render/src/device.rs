//! Single centralized WebGPU adapter/device limits bridge (G28) and reusable
//! device-scoped shader, pipeline, sampler, and immutable texture cache (`RenderDevice`).
use crate::{
    Batching, Blend, Error, Material, Page, PageFormat, ResidencyKey, Surface, VertexFamily,
    gpu::{
        Animation0, Atmosphere0, Bloom0, Blur0, Cull0, GpuFrame, GpuMaterial, GpuPointLight,
        GpuVertex, Overlay0, Overlay1, PortraitBg0, Post0, Sky0, Status0, Surface0, Surface1,
        Surface2, Terrain0, Terrain1, Terrain2, Water0, Water1, Water2, WearableMerge0,
    },
    offscreen,
    overlay::OverlayPipelines,
    particles::ParticlePipelines,
    pipeline,
    status::{self, StatusPicture},
    texture,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SurfacePipelineKey {
    shadow: bool,
    blend: u8,
    double_sided: bool,
    fixed_skin: bool,
    family: u8,
    mirrored: bool,
    overlay_bias: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShaderWarmProgress {
    pub compiled: u32,
    pub total: u32,
}

impl ShaderWarmProgress {
    #[must_use]
    pub const fn is_complete(self) -> bool {
        self.total == 0 || self.compiled >= self.total
    }
}

#[derive(Clone, Copy)]
enum PrecompileOp {
    Overlay,
    Composite,
    Blur,
    PortraitBg,
    Status,
    Sky,
    Atmosphere,
    Bloom,
    Geometry(pipeline::GeometryPipelineKey),
    Particles,
    BloomEffects,
    Cull,
    Animation,
    WearableMerge,
    ParticleEval,
}

const PRECOMPILE_OP_COUNT: usize = 8 + pipeline::REACHABLE_GEOMETRY_KEY_COUNT + 6;

const fn build_precompile_ops() -> [PrecompileOp; PRECOMPILE_OP_COUNT] {
    let mut out = [PrecompileOp::Overlay; PRECOMPILE_OP_COUNT];
    out[0] = PrecompileOp::Overlay;
    out[1] = PrecompileOp::Composite;
    out[2] = PrecompileOp::Blur;
    out[3] = PrecompileOp::PortraitBg;
    out[4] = PrecompileOp::Sky;
    out[5] = PrecompileOp::Atmosphere;
    out[6] = PrecompileOp::Bloom;
    out[7] = PrecompileOp::Status;
    let mut k = 0usize;
    while k < pipeline::REACHABLE_GEOMETRY_KEY_COUNT {
        out[8 + k] = PrecompileOp::Geometry(pipeline::REACHABLE_GEOMETRY_KEYS[k]);
        k += 1;
    }
    let tail = 8 + pipeline::REACHABLE_GEOMETRY_KEY_COUNT;
    out[tail] = PrecompileOp::Particles;
    out[tail + 1] = PrecompileOp::BloomEffects;
    out[tail + 2] = PrecompileOp::Cull;
    out[tail + 3] = PrecompileOp::Animation;
    out[tail + 4] = PrecompileOp::WearableMerge;
    out[tail + 5] = PrecompileOp::ParticleEval;
    out
}

/// Ordered boot-time shader precompilation schedule generated directly from
/// `pipeline::REACHABLE_GEOMETRY_KEYS` plus all UI, offscreen, post-process, particle, and
/// compute pipelines. Overlay and Composite run first so the boot loading screen paints on frame 1.
const PRECOMPILE_OPS: [PrecompileOp; PRECOMPILE_OP_COUNT] = build_precompile_ops();

#[derive(Default)]
struct DeviceCaches {
    precompile_format: Option<PageFormat>,
    precompile_cursor: usize,
    post_boot_compiles: Vec<String>,
    terrain_module: Option<wgpu::ShaderModule>,
    water_module: Option<wgpu::ShaderModule>,
    sky_pipeline: Option<wgpu::RenderPipeline>,
    atmosphere_pipeline: Option<wgpu::RenderPipeline>,
    bloom_pipelines: Option<(
        wgpu::RenderPipeline,
        wgpu::RenderPipeline,
        wgpu::RenderPipeline,
    )>,
    bloom_effects_pipeline: Option<wgpu::RenderPipeline>,
    blur_pipeline: Option<wgpu::RenderPipeline>,
    portrait_bg_pipeline: Option<wgpu::RenderPipeline>,
    status_pipelines: Option<[wgpu::RenderPipeline; 2]>,
    particle_pipelines: Option<DeviceShared<ParticlePipelines>>,
    surface: BTreeMap<SurfacePipelineKey, wgpu::RenderPipeline>,
    terrain: BTreeMap<(bool, bool, bool), wgpu::RenderPipeline>,
    water: BTreeMap<bool, wgpu::RenderPipeline>,
    composite: BTreeMap<u8, wgpu::RenderPipeline>,
    overlay: BTreeMap<u8, OverlayPipelines>,
    cull_pipeline: Option<wgpu::ComputePipeline>,
    animation_pipeline: Option<wgpu::ComputePipeline>,
    wearable_merge_pipeline: Option<wgpu::ComputePipeline>,
    particle_eval_pipeline: Option<wgpu::ComputePipeline>,
    particle_eval_compiles: u64,
    pipeline_compiles: u64,
    textures: BTreeMap<TextureCacheKey, (wgpu::TextureView, u64)>,
    texture_order: VecDeque<TextureCacheKey>,
    texture_bytes: u64,
    zero_scratch: Vec<u8>,
}

impl DeviceCaches {
    /// Drop the pictures of these keys, in whatever way they were uploaded.
    fn forget_textures(&mut self, keys: &BTreeSet<ResidencyKey>) {
        self.texture_order.retain(|key| !keys.contains(&key.key));
        self.textures.retain(|key, (_, bytes)| {
            let stays = !keys.contains(&key.key);
            if !stays {
                self.texture_bytes -= *bytes;
            }
            stays
        });
    }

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
    pub(crate) terrain_scene_layout: wgpu::BindGroupLayout,
    pub(crate) terrain_page_layout: wgpu::BindGroupLayout,
    pub(crate) terrain_light_layout: wgpu::BindGroupLayout,
    pub(crate) terrain_main_layout: wgpu::PipelineLayout,
    pub(crate) terrain_depth_layout: wgpu::PipelineLayout,
    pub(crate) water_scene_layout: wgpu::BindGroupLayout,
    pub(crate) water_page_layout: wgpu::BindGroupLayout,
    pub(crate) water_light_layout: wgpu::BindGroupLayout,
    pub(crate) water_main_layout: wgpu::PipelineLayout,
    pub(crate) sky_layout: wgpu::BindGroupLayout,
    pub(crate) repeat_sampler: wgpu::Sampler,
    pub(crate) clamp_sampler: wgpu::Sampler,
    pub(crate) compare_sampler: wgpu::Sampler,
    pub(crate) post_module: wgpu::ShaderModule,
    pub(crate) post_layout: wgpu::BindGroupLayout,
    pub(crate) post_pipeline_layout: wgpu::PipelineLayout,
    pub(crate) atmosphere_layout: wgpu::BindGroupLayout,
    pub(crate) bloom_layout: wgpu::BindGroupLayout,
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
    pub(crate) overlay_blur_pipelines: OverlayPipelines,
    pub(crate) blur_layout: wgpu::BindGroupLayout,
    pub(crate) portrait_bg_layout: wgpu::BindGroupLayout,
    status_layout: wgpu::BindGroupLayout,
    pub(crate) unfogged_sight: wgpu::TextureView,
    pub(crate) empty_point_lights: wgpu::Buffer,
    pub(crate) offscreen_lighting: wgpu::BindGroup,
    pub(crate) offscreen_terrain_lighting: wgpu::BindGroup,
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
        let sky_layout = Sky0::layout(&device);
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

        let atmosphere_layout = Atmosphere0::layout(&device);
        let bloom_layout = Bloom0::layout(&device);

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
        let overlay_blur_pipelines = OverlayPipelines::new(
            &device,
            &overlay_module,
            &overlay_pipeline_layout,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );

        let blur_layout = Blur0::layout(&device);
        let portrait_bg_layout = PortraitBg0::layout(&device);
        let status_layout = Status0::layout(&device);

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

        Self {
            device,
            queue,
            surface_module,
            surface_scene_layout,
            surface_page_layout,
            surface_light_layout,
            surface_main_layout,
            surface_depth_layout,
            terrain_scene_layout,
            terrain_page_layout,
            terrain_light_layout,
            terrain_main_layout,
            terrain_depth_layout,
            water_scene_layout,
            water_page_layout,
            water_light_layout,
            water_main_layout,
            sky_layout,
            repeat_sampler,
            clamp_sampler,
            compare_sampler,
            post_module,
            post_layout,
            post_pipeline_layout,
            atmosphere_layout,
            bloom_layout,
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
            overlay_blur_pipelines,
            blur_layout,
            portrait_bg_layout,
            status_layout,
            unfogged_sight,
            empty_point_lights,
            offscreen_lighting,
            offscreen_terrain_lighting,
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

    /// Total number of discrete boot-time shader precompilation steps.
    #[must_use]
    pub const fn precompile_total() -> u32 {
        PRECOMPILE_OPS.len() as u32
    }

    /// Current boot-time shader precompilation progress on this device.
    #[must_use]
    pub fn precompile_progress(&self) -> ShaderWarmProgress {
        let compiled = self
            .caches
            .with(|c| c.precompile_cursor)
            .unwrap_or(0)
            .min(PRECOMPILE_OPS.len()) as u32;
        ShaderWarmProgress {
            compiled,
            total: Self::precompile_total(),
        }
    }

    /// Compile up to `max_steps` next shader/pipeline steps in deterministic order so the host
    /// can paint live loading progress smoothly across frames before entering Main Menu.
    pub fn precompile_step(&self, format: PageFormat, max_steps: usize) -> ShaderWarmProgress {
        let total = PRECOMPILE_OPS.len();
        let mut cursor = self
            .caches
            .with_mut(|c| {
                if c.precompile_format != Some(format) {
                    c.precompile_format = Some(format);
                    c.precompile_cursor = 0;
                    c.post_boot_compiles.clear();
                }
                c.precompile_cursor
            })
            .unwrap_or(0);
        let fixed = cfg!(feature = "deterministic-render");
        let end = cursor.saturating_add(max_steps).min(total);
        while cursor < end {
            match PRECOMPILE_OPS[cursor] {
                PrecompileOp::Overlay => {
                    let _ = self.overlay_pipelines(format);
                }
                PrecompileOp::Composite => {
                    let _ = self.composite_pipeline(format);
                }
                PrecompileOp::Blur => {
                    let _ = self.blur_pipeline();
                }
                PrecompileOp::PortraitBg => {
                    let _ = self.portrait_bg_pipeline();
                }
                PrecompileOp::Status => {
                    let _ = self.status_pipelines();
                }
                PrecompileOp::Sky => {
                    let _ = self.sky_pipeline();
                }
                PrecompileOp::Atmosphere => {
                    let _ = self.atmosphere_pipeline();
                }
                PrecompileOp::Bloom => {
                    let _ = self.bloom_pipelines();
                }
                PrecompileOp::Geometry(key) => {
                    let _ = self.geometry_pipeline(key, fixed);
                }
                PrecompileOp::Particles => {
                    let _ = self.particle_pipelines();
                }
                PrecompileOp::BloomEffects => {
                    let _ = self.bloom_effects_pipeline();
                }
                PrecompileOp::Cull => {
                    let _ = self.cull_pipeline();
                }
                PrecompileOp::Animation => {
                    let _ = self.animation_pipeline();
                }
                PrecompileOp::WearableMerge => {
                    let _ = self.wearable_merge_pipeline();
                }
                PrecompileOp::ParticleEval => {
                    let _ = self.particle_eval_pipeline();
                }
            }
            cursor += 1;
        }
        self.caches.with_mut(|c| {
            c.precompile_cursor = cursor;
        });
        ShaderWarmProgress {
            compiled: cursor as u32,
            total: total as u32,
        }
    }

    /// Compile all remaining shader/pipeline steps for `format` immediately.
    pub fn precompile_all(&self, format: PageFormat) -> ShaderWarmProgress {
        self.precompile_step(format, PRECOMPILE_OPS.len())
    }

    /// Drain diagnostic labels of any pipelines compiled lazily after boot precompilation finished.
    pub fn drain_post_boot_compiles(&self) -> Vec<String> {
        self.caches
            .with_mut(|c| std::mem::take(&mut c.post_boot_compiles))
            .unwrap_or_default()
    }

    /// Release cached content-addressed texture views (e.g. between unrelated packs).
    pub fn clear_texture_cache(&self) {
        self.caches.with_mut(|caches| {
            caches.textures.clear();
            caches.texture_order.clear();
            caches.texture_bytes = 0;
        });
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

    fn cached_map<K: Ord + Copy + std::fmt::Debug, V: Clone>(
        &self,
        label: &'static str,
        map: impl Fn(&DeviceCaches) -> &BTreeMap<K, V>,
        map_mut: impl Fn(&mut DeviceCaches) -> &mut BTreeMap<K, V>,
        key: K,
        build: impl FnOnce() -> V,
    ) -> V {
        self.cached_map_counted(label, map, map_mut, key, 1, build)
    }

    fn cached_map_counted<K: Ord + Copy + std::fmt::Debug, V: Clone>(
        &self,
        label: &'static str,
        map: impl Fn(&DeviceCaches) -> &BTreeMap<K, V>,
        map_mut: impl Fn(&mut DeviceCaches) -> &mut BTreeMap<K, V>,
        key: K,
        compile_count: u64,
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
            let entry = map_mut(caches).entry(key);
            if matches!(entry, std::collections::btree_map::Entry::Vacant(_)) {
                entry.or_insert_with(|| compiled.clone());
                caches.pipeline_compiles = caches.pipeline_compiles.saturating_add(compile_count);
                if caches.precompile_cursor >= PRECOMPILE_OPS.len()
                    && caches.post_boot_compiles.len() < 32
                {
                    caches.post_boot_compiles.push(format!("{label}:{key:?}"));
                }
            }
        });
        compiled
    }

    pub(crate) fn geometry_pipeline(
        &self,
        key: pipeline::GeometryPipelineKey,
        fixed: bool,
    ) -> wgpu::RenderPipeline {
        let dummy = crate::Image {
            page: crate::PageId::new(0),
            layer: 0,
        };
        match key {
            pipeline::GeometryPipelineKey::Water { double_sided } => {
                let mut mat = Material::unlit(dummy);
                mat.surface = Surface::Water;
                mat.double_sided = double_sided;
                self.water_pipeline(mat)
            }
            pipeline::GeometryPipelineKey::Terrain {
                shadow,
                double_sided,
                mirrored,
            } => {
                let mut mat = Material::unlit(dummy);
                mat.surface = Surface::MultiBlend;
                mat.double_sided = double_sided;
                self.terrain_pipeline(mat, shadow, mirrored)
            }
            pipeline::GeometryPipelineKey::Surface {
                shadow,
                blend,
                double_sided,
                family,
                mirrored,
                overlay_bias,
            } => {
                let mut mat = Material::unlit(dummy);
                mat.surface = Surface::GlobalLit;
                mat.blend = blend;
                mat.double_sided = double_sided;
                mat.overlay_bias = overlay_bias;
                self.surface_pipeline(mat, shadow, fixed, family, mirrored)
            }
        }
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
            blend: if shadow || mirrored {
                Blend::Opaque as u8
            } else {
                material.blend as u8
            },
            double_sided: material.double_sided,
            fixed_skin: fixed && family == VertexFamily::Skinned,
            family: family as u8,
            mirrored: !shadow && mirrored,
            overlay_bias: !shadow && material.overlay_bias,
        };
        let pipe_layout = if shadow {
            &self.surface_depth_layout
        } else {
            &self.surface_main_layout
        };
        self.cached_map(
            "surface",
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

    fn cached_slot_counted<V: Clone>(
        &self,
        label: &'static str,
        get: impl Fn(&DeviceCaches) -> Option<V>,
        set: impl FnOnce(&mut DeviceCaches, V),
        compile_count: u64,
        build: impl FnOnce() -> V,
    ) -> V {
        if let Some(hit) = self.caches.with(&get).flatten() {
            return hit;
        }
        let built = build();
        self.caches.with_mut(|caches| {
            if get(caches).is_none() {
                set(caches, built.clone());
                caches.pipeline_compiles = caches.pipeline_compiles.saturating_add(compile_count);
                if (compile_count > 0 || label == "particles")
                    && caches.precompile_cursor >= PRECOMPILE_OPS.len()
                    && caches.post_boot_compiles.len() < 32
                {
                    caches.post_boot_compiles.push(label.to_owned());
                }
            }
        });
        built
    }

    fn cached_slot<V: Clone>(
        &self,
        label: &'static str,
        get: impl Fn(&DeviceCaches) -> Option<V>,
        set: impl FnOnce(&mut DeviceCaches, V),
        build: impl FnOnce() -> V,
    ) -> V {
        self.cached_slot_counted(label, get, set, 0, build)
    }

    pub(crate) fn sky_pipeline(&self) -> wgpu::RenderPipeline {
        self.cached_slot_counted(
            "sky",
            |c| c.sky_pipeline.clone(),
            |c, p| c.sky_pipeline = Some(p),
            1,
            || {
                let sky_module = pipeline::shader(
                    &self.device,
                    "sky",
                    include_str!(concat!(env!("OUT_DIR"), "/sky.wgsl")),
                );
                let sky_pipeline_layout = pipeline::layout(&self.device, &[Some(&self.sky_layout)]);
                pipeline::create_sky_pipeline(&self.device, &sky_module, &sky_pipeline_layout)
            },
        )
    }

    pub(crate) fn atmosphere_pipeline(&self) -> wgpu::RenderPipeline {
        self.cached_slot_counted(
            "atmosphere",
            |c| c.atmosphere_pipeline.clone(),
            |c, p| c.atmosphere_pipeline = Some(p),
            1,
            || {
                let module = pipeline::shader(
                    &self.device,
                    "atmosphere",
                    include_str!(concat!(env!("OUT_DIR"), "/atmosphere.wgsl")),
                );
                let layout = pipeline::layout(&self.device, &[Some(&self.atmosphere_layout)]);
                pipeline::create_fullscreen_hdr_pipeline(
                    &self.device,
                    &module,
                    &layout,
                    "atmosphere",
                    "atmosphere",
                )
            },
        )
    }

    pub(crate) fn bloom_pipelines(
        &self,
    ) -> (
        wgpu::RenderPipeline,
        wgpu::RenderPipeline,
        wgpu::RenderPipeline,
    ) {
        self.cached_slot_counted(
            "bloom",
            |c| c.bloom_pipelines.clone(),
            |c, p| c.bloom_pipelines = Some(p),
            3,
            || {
                let module = pipeline::shader(
                    &self.device,
                    "bloom",
                    include_str!(concat!(env!("OUT_DIR"), "/bloom.wgsl")),
                );
                let layout = pipeline::layout(&self.device, &[Some(&self.bloom_layout)]);
                (
                    pipeline::create_fullscreen_hdr_pipeline(
                        &self.device,
                        &module,
                        &layout,
                        "bloom-extract",
                        "extract",
                    ),
                    pipeline::create_fullscreen_hdr_pipeline(
                        &self.device,
                        &module,
                        &layout,
                        "bloom-blur-h",
                        "blur_h",
                    ),
                    pipeline::create_fullscreen_hdr_pipeline(
                        &self.device,
                        &module,
                        &layout,
                        "bloom-blur-v",
                        "blur_v",
                    ),
                )
            },
        )
    }

    /// Draws the particles that only feed the bloom.
    pub(crate) fn bloom_effects_pipeline(&self) -> wgpu::RenderPipeline {
        let particles = self.particle_pipelines();
        self.cached_slot_counted(
            "bloom_effects",
            |c| c.bloom_effects_pipeline.clone(),
            |c, p| c.bloom_effects_pipeline = Some(p),
            1,
            || particles.for_bloom(&self.device),
        )
    }

    pub(crate) fn blur_pipeline(&self) -> wgpu::RenderPipeline {
        self.cached_slot_counted(
            "blur",
            |c| c.blur_pipeline.clone(),
            |c, p| c.blur_pipeline = Some(p),
            1,
            || {
                let module = pipeline::shader(
                    &self.device,
                    "offscreen-blur",
                    include_str!(concat!(env!("OUT_DIR"), "/blur.wgsl")),
                );
                offscreen::create_blur_pipeline(&self.device, &module, &self.blur_layout)
            },
        )
    }

    pub(crate) fn portrait_bg_pipeline(&self) -> wgpu::RenderPipeline {
        self.cached_slot_counted(
            "portrait_bg",
            |c| c.portrait_bg_pipeline.clone(),
            |c, p| c.portrait_bg_pipeline = Some(p),
            1,
            || {
                let module = pipeline::shader(
                    &self.device,
                    "offscreen-portrait-bg",
                    include_str!(concat!(env!("OUT_DIR"), "/portraitbg.wgsl")),
                );
                offscreen::create_portrait_bg_pipeline(
                    &self.device,
                    &module,
                    &self.portrait_bg_layout,
                )
            },
        )
    }

    /// For the tables of colours, then for the pictures laid over bodies.
    fn status_pipelines(&self) -> [wgpu::RenderPipeline; 2] {
        self.cached_slot_counted(
            "status",
            |c| c.status_pipelines.clone(),
            |c, p| c.status_pipelines = Some(p),
            2,
            || {
                let source = include_str!(concat!(env!("OUT_DIR"), "/status.wgsl"));
                let module = pipeline::shader(&self.device, "status", source);
                let layout = pipeline::layout(&self.device, &[Some(&self.status_layout)]);
                ["warp_fragment", "detail_fragment"]
                    .map(|entry| status::create_pipeline(&self.device, &module, &layout, entry))
            },
        )
    }

    /// Draw a picture of a status effect over all of `target`. For `reading` see `status.wgsl`.
    pub(crate) fn lay_status_picture(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        of: StatusPicture,
        picture: &wgpu::TextureView,
        target: &wgpu::TextureView,
        reading: u32,
    ) {
        let [warps, details] = self.status_pipelines();
        let bind = Status0 {
            status_picture: picture,
            status_sampler: &self.clamp_sampler,
        };
        let bind = bind.bind(&self.device, &self.status_layout);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("status picture"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations::default(),
            })],
            ..Default::default()
        });
        pass.set_pipeline(match of {
            StatusPicture::Warp => &warps,
            StatusPicture::Detail => &details,
        });
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, reading..reading + 1);
    }

    pub(crate) fn particle_pipelines(&self) -> DeviceShared<ParticlePipelines> {
        self.cached_slot(
            "particles",
            |c| c.particle_pipelines.as_ref().map(DeviceShared::clone),
            |c, p| c.particle_pipelines = Some(p),
            || DeviceShared::new(ParticlePipelines::new(&self.device)),
        )
    }

    pub(crate) fn particle_pipeline_compiles(&self) -> u64 {
        self.caches
            .with(|c| c.particle_pipelines.as_ref().map_or(0, |p| p.compiles()))
            .unwrap_or(0)
    }

    fn terrain_module(&self) -> wgpu::ShaderModule {
        self.cached_slot(
            "terrain_module",
            |c| c.terrain_module.clone(),
            |c, m| c.terrain_module = Some(m),
            || {
                pipeline::shader(
                    &self.device,
                    "terrain",
                    include_str!(concat!(env!("OUT_DIR"), "/terrain.wgsl")),
                )
            },
        )
    }

    fn water_module(&self) -> wgpu::ShaderModule {
        self.cached_slot(
            "water_module",
            |c| c.water_module.clone(),
            |c, m| c.water_module = Some(m),
            || {
                pipeline::shader(
                    &self.device,
                    "water",
                    include_str!(concat!(env!("OUT_DIR"), "/water.wgsl")),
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
            "terrain",
            |c| &c.terrain,
            |c| &mut c.terrain,
            key,
            || {
                let module = self.terrain_module();
                pipeline::create_geometry_pipeline(
                    &self.device,
                    &module,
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
            "water",
            |c| &c.water,
            |c| &mut c.water,
            material.double_sided,
            || {
                let module = self.water_module();
                pipeline::create_geometry_pipeline(
                    &self.device,
                    &module,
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
            "composite",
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

    pub(crate) fn overlay_pipelines(&self, format: PageFormat) -> OverlayPipelines {
        self.cached_map_counted(
            "overlay",
            |c| &c.overlay,
            |c| &mut c.overlay,
            format as u8,
            OverlayPipelines::COUNT,
            || {
                OverlayPipelines::new(
                    &self.device,
                    &self.overlay_module,
                    &self.overlay_pipeline_layout,
                    texture::to_wgpu_format(format),
                )
            },
        )
    }

    fn cached_compute(
        &self,
        label: &'static str,
        get: impl Fn(&DeviceCaches) -> Option<wgpu::ComputePipeline>,
        set: impl FnOnce(&mut DeviceCaches, wgpu::ComputePipeline),
        build: impl FnOnce() -> wgpu::ComputePipeline,
    ) -> wgpu::ComputePipeline {
        self.cached_slot_counted(label, get, set, 1, build)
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
            "cull",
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
            "animation",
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
            "wearable_merge",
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
            "particle_eval",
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

    /// Total lazily compiled render + compute pipelines created on this device (including
    /// particle render/eval pipelines), used to assert zero in-match shader compilation hitches.
    #[must_use]
    pub fn pipeline_compiles(&self) -> u64 {
        let base = self
            .caches
            .with(|caches| caches.pipeline_compiles)
            .unwrap_or(0);
        base.saturating_add(self.particle_pipeline_compiles())
    }

    /// Keep these pictures no longer for whoever may upload them again.
    pub(crate) fn forget_textures(&self, keys: &[ResidencyKey]) {
        if !keys.is_empty() {
            let keys = keys.iter().copied().collect();
            self.caches.with_mut(|caches| caches.forget_textures(&keys));
        }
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

    pub(crate) fn zero_r8_texture(&self, target: &wgpu::Texture) {
        let w = target.width();
        let h = target.height();
        let layers = target.depth_or_array_layers().max(1);
        let needed = (w as usize) * (h as usize);
        let uploaded = self.caches.with_mut(|caches| {
            if caches.zero_scratch.len() < needed {
                caches.zero_scratch.resize(needed, 0);
            }
            for layer in 0..layers {
                let _ = texture::Patch {
                    texture: target,
                    layer,
                    origin: [0, 0],
                    size: [w, h],
                    bytes: &caches.zero_scratch[..needed],
                }
                .upload(&self.queue);
            }
        });
        if uploaded.is_none() {
            let zeros = vec![0u8; needed];
            for layer in 0..layers {
                let _ = texture::Patch {
                    texture: target,
                    layer,
                    origin: [0, 0],
                    size: [w, h],
                    bytes: &zeros,
                }
                .upload(&self.queue);
            }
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
