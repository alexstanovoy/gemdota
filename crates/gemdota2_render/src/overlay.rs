use crate::{
    ClipRegion, Config, Delta, Error, Gradient, Overlay, OverlayBlend, OverlayPageId,
    OverlayShadow, PageFormat, Quad, ResidencyKey,
    device::{Limits, RenderDevice},
    gpu::*,
    material::linear,
    texture,
};
use std::f32::consts::TAU;
use wgpu::{Buffer, Device};

// Eight regular page bindings plus the permanent mask atlas. Core
// WebGPU needs neither descriptor arrays nor non-uniform indexing.
const GROUP: usize = 8;
pub(crate) const MAX_OVERLAY_DRAWS: usize = gemdota2_draw::MAX_OVERLAY_DRAWS;
pub(crate) const MAX_CLIPS: usize = gemdota2_draw::MAX_COMPLEX_CLIPS;
pub(crate) const MAX_GRADIENTS: usize = 512;
const MAX_BLUR_QUADS: usize = gemdota2_draw::MAX_BLUR_QUADS;
const MAX_BLUR_CLIPS: usize = gemdota2_draw::MAX_BLUR_CLIPS;
const MAX_BLUR_GRADIENTS: usize = gemdota2_draw::MAX_BLUR_GRADIENTS;

#[derive(Clone, Copy)]
pub(crate) struct Sheet {
    pub(crate) scale: [f32; 2],
    pub(crate) layers: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaintBlend {
    Normal,
    Screen,
    Premul,
}

fn quad_paint_blend(blend: OverlayBlend, page: OverlayPageId, is_gradient: bool) -> PaintBlend {
    if !matches!(blend, OverlayBlend::Normal) {
        PaintBlend::Screen
    } else if !is_gradient
        && (page == OverlayPageId::SCENE_PARTICLE || page == OverlayPageId::SCENE_PORTRAIT)
    {
        PaintBlend::Premul
    } else {
        PaintBlend::Normal
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SlotOrder {
    page: OverlayPageId,
    mask_page: Option<OverlayPageId>,
    blend: PaintBlend,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Run {
    group: usize,
    mask_page: usize,
    blend: PaintBlend,
    start: u32,
    end: u32,
}

pub(crate) struct Paint {
    pipeline: wgpu::RenderPipeline,
    screen_pipeline: wgpu::RenderPipeline,
    premul_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    blur_screen_pipeline: wgpu::RenderPipeline,
    blur_premul_pipeline: wgpu::RenderPipeline,
    group0_layout: wgpu::BindGroupLayout,
    group1_layout: wgpu::BindGroupLayout,
    atlas_sampler: wgpu::Sampler,
    views: Vec<wgpu::TextureView>,
    pages: Vec<Sheet>,
    page_bytes: Vec<u64>,
    groups: Vec<Option<wgpu::BindGroup>>,
    blur_groups: Vec<Option<wgpu::BindGroup>>,
    mask_groups: Vec<Option<wgpu::BindGroup>>,
    default: OverlayPageId,
    order: Vec<SlotOrder>,
    pending: Vec<SlotOrder>,
    runs: Vec<Run>,
    next_runs: Vec<Run>,
    blur_runs: Vec<Run>,
    buffer: Buffer,
    clips_buffer: Buffer,
    gradients_buffer: Buffer,
    blur_frame_buffer: Buffer,
    blur_quads_buffer: Buffer,
    blur_clips_buffer: Buffer,
    blur_gradients_buffer: Buffer,
    capacity: u32,
    pub atlas: wgpu::Texture,
    pub len: u32,
    pub clips_len: u32,
    pub gradients_len: u32,
    cpu_quads: Vec<Quad>,
    scratch: Vec<GpuQuad>,
    clip_scratch: Vec<GpuClip>,
    gradient_scratch: Vec<GpuGradient>,
}

pub(crate) fn buffer_bytes(overlay: &Overlay<'_>) -> u64 {
    u64::from(overlay.capacity) * size_of::<GpuQuad>() as u64
        + (MAX_CLIPS as u64) * size_of::<GpuClip>() as u64
        + (MAX_GRADIENTS as u64) * size_of::<GpuGradient>() as u64
        + size_of::<GpuFrame>() as u64
        + (MAX_BLUR_QUADS as u64) * size_of::<GpuQuad>() as u64
        + (MAX_BLUR_CLIPS as u64) * size_of::<GpuClip>() as u64
        + (MAX_BLUR_GRADIENTS as u64) * size_of::<GpuGradient>() as u64
}

pub(crate) fn overlay_bytes(overlay: &Overlay<'_>) -> u64 {
    overlay
        .pages
        .iter()
        .fold(buffer_bytes(overlay), |acc, page| {
            acc.saturating_add(page.data.len() as u64)
        })
}

pub(crate) fn validate_overlay(
    overlay: &Overlay<'_>,
    device: &Device,
    limits: &Limits,
) -> Result<(), Error> {
    if overlay.pages.is_empty() {
        return Err(Error::OverlayPage(
            OverlayPageId::ATLAS,
            "missing overlay atlas",
        ));
    }
    for (i, page) in overlay.pages.iter().enumerate() {
        texture::validate_overlay_page(page, OverlayPageId::new(i as u32), device, limits)?;
    }
    if overlay.capacity == 0 || buffer_bytes(overlay) > limits.storage_cap() {
        return Err(Error::Limit("overlay capacity"));
    }
    Ok(())
}

pub(crate) fn create_overlay_pipeline(
    device: &Device,
    module: &wgpu::ShaderModule,
    pipe_layout: &wgpu::PipelineLayout,
    label: &'static str,
    format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        layout: Some(pipe_layout),
        label: Some(label),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("overlay_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("overlay_fragment"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) fn create_overlay_pipelines(
    device: &Device,
    module: &wgpu::ShaderModule,
    pipe_layout: &wgpu::PipelineLayout,
    format: PageFormat,
) -> (
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
) {
    let surface_format = texture::to_wgpu_format(format);
    let pipeline = create_overlay_pipeline(
        device,
        module,
        pipe_layout,
        "overlay",
        surface_format,
        wgpu::BlendState::ALPHA_BLENDING,
    );
    let screen_blend = wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrc,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent::OVER,
    };
    let screen_pipeline = create_overlay_pipeline(
        device,
        module,
        pipe_layout,
        "overlay-screen",
        surface_format,
        screen_blend,
    );
    let premul_pipeline = create_overlay_pipeline(
        device,
        module,
        pipe_layout,
        "overlay-premul",
        surface_format,
        wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
    );
    (pipeline, screen_pipeline, premul_pipeline)
}

pub(crate) fn create_overlay_blur_pipelines(
    device: &Device,
    module: &wgpu::ShaderModule,
    pipe_layout: &wgpu::PipelineLayout,
) -> (
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
) {
    let screen_blend = wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrc,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent::OVER,
    };
    // Porter-Duff source-over storing linear premultiplied RGBA into the offscreen blur source
    // target so separable Gaussian blur never creates dark halos against transparent pixels.
    let blur_premul_blend = wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::SrcAlpha,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
    };
    let blur_pipeline = create_overlay_pipeline(
        device,
        module,
        pipe_layout,
        "overlay-blur-src",
        wgpu::TextureFormat::Rgba8UnormSrgb,
        blur_premul_blend,
    );
    let blur_screen_pipeline = create_overlay_pipeline(
        device,
        module,
        pipe_layout,
        "overlay-blur-src-screen",
        wgpu::TextureFormat::Rgba8UnormSrgb,
        screen_blend,
    );
    let blur_premul_pipeline = create_overlay_pipeline(
        device,
        module,
        pipe_layout,
        "overlay-blur-src-premul",
        wgpu::TextureFormat::Rgba8UnormSrgb,
        wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
    );
    (blur_pipeline, blur_screen_pipeline, blur_premul_pipeline)
}

impl Paint {
    pub fn new(
        rd: &RenderDevice,
        config: Config,
        _frame: &Buffer,
        overlay: Overlay<'_>,
        overlay_keys: &[Option<ResidencyKey>],
    ) -> Self {
        let device = rd.device();
        let views: Vec<_> = overlay
            .pages
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mutable = i == OverlayPageId::ATLAS.get() as usize;
                let key = overlay_keys.get(i).copied().flatten();
                rd.upload_cached_overlay_page(key, p, mutable)
            })
            .collect();
        let page_bytes: Vec<u64> = overlay.pages.iter().map(|p| p.data.len() as u64).collect();
        let group0 = rd.overlay_group0_layout.clone();
        let group1 = rd.overlay_group1_layout.clone();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("paint order"),
            size: u64::from(overlay.capacity) * size_of::<GpuQuad>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let clips_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay clips"),
            size: (MAX_CLIPS as u64) * size_of::<GpuClip>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gradients_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay gradients"),
            size: (MAX_GRADIENTS as u64) * size_of::<GpuGradient>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blur_frame_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay blur frame"),
            size: size_of::<GpuFrame>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blur_quads_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay blur quads"),
            size: (MAX_BLUR_QUADS as u64) * size_of::<GpuQuad>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blur_clips_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay blur clips"),
            size: (MAX_BLUR_CLIPS as u64) * size_of::<GpuClip>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blur_gradients_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("overlay blur gradients"),
            size: (MAX_BLUR_GRADIENTS as u64) * size_of::<GpuGradient>() as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let atlas_sampler = rd.clamp_sampler.clone();
        let chunk_count = views.len().div_ceil(GROUP);
        let groups: Vec<Option<wgpu::BindGroup>> = (0..chunk_count).map(|_| None).collect();
        let blur_groups: Vec<Option<wgpu::BindGroup>> = (0..chunk_count).map(|_| None).collect();
        let mask_groups: Vec<Option<wgpu::BindGroup>> = (0..views.len()).map(|_| None).collect();
        let pages = overlay
            .pages
            .iter()
            .map(|page| Sheet {
                scale: std::array::from_fn(|i| page.display[i] as f32 / page.size[i] as f32),
                layers: page.layers,
            })
            .collect();
        let (pipeline, screen_pipeline, premul_pipeline) = rd.overlay_pipelines(config.format);
        let blur_pipeline = rd.overlay_blur_pipeline.clone();
        let blur_screen_pipeline = rd.overlay_blur_screen_pipeline.clone();
        let blur_premul_pipeline = rd.overlay_blur_premul_pipeline.clone();
        let atlas_tex = views[OverlayPageId::ATLAS.get() as usize].texture().clone();
        Self {
            pipeline,
            screen_pipeline,
            premul_pipeline,
            blur_pipeline,
            blur_screen_pipeline,
            blur_premul_pipeline,
            group0_layout: group0,
            group1_layout: group1,
            atlas_sampler,
            views,
            pages,
            page_bytes,
            groups,
            blur_groups,
            mask_groups,
            default: OverlayPageId::ATLAS,
            order: Vec::with_capacity(overlay.capacity as usize),
            pending: Vec::with_capacity(overlay.capacity as usize),
            runs: Vec::with_capacity(MAX_OVERLAY_DRAWS),
            next_runs: Vec::with_capacity(MAX_OVERLAY_DRAWS),
            blur_runs: Vec::with_capacity(64),
            buffer,
            clips_buffer,
            gradients_buffer,
            blur_frame_buffer,
            blur_quads_buffer,
            blur_clips_buffer,
            blur_gradients_buffer,
            capacity: overlay.capacity,
            atlas: atlas_tex,
            len: 0,
            clips_len: 0,
            gradients_len: 0,
            cpu_quads: Vec::with_capacity(overlay.capacity as usize),
            scratch: Vec::with_capacity(overlay.capacity as usize),
            clip_scratch: Vec::with_capacity(MAX_CLIPS),
            gradient_scratch: Vec::with_capacity(MAX_GRADIENTS),
        }
    }

    pub fn page_entry(&self, index: usize) -> Option<(Sheet, wgpu::TextureView)> {
        Some((*self.pages.get(index)?, self.views.get(index)?.clone()))
    }

    /// Replace the mutable R8 glyph atlas texture (slot 0) and any sparse placeholder slots
    /// referencing the old atlas, invalidating bind groups so subsequent draws sample the new atlas.
    /// Returns the previous GPU byte charge held by slot 0.
    pub fn replace_glyph_atlas(&mut self, view: wgpu::TextureView, bytes: u64) -> u64 {
        let old_atlas = self.atlas.clone();
        let new_atlas = view.texture().clone();
        let prev_bytes = self.page_bytes[OverlayPageId::ATLAS.get() as usize];
        self.atlas = new_atlas;
        self.page_bytes[OverlayPageId::ATLAS.get() as usize] = bytes;
        self.pages[OverlayPageId::ATLAS.get() as usize] = Sheet {
            scale: [1.0, 1.0],
            layers: 1,
        };
        for slot in &mut self.views {
            if slot.texture() == &old_atlas {
                *slot = view.clone();
            }
        }
        self.groups.fill(None);
        self.blur_groups.fill(None);
        self.mask_groups.fill(None);
        prev_bytes
    }

    /// Mirror an already-uploaded static overlay `TextureView` into this surface without
    /// duplicating GPU memory or double-counting `page_bytes`.
    pub fn add_shared_page_view(&mut self, sheet: Sheet, view: wgpu::TextureView) -> OverlayPageId {
        self.push_page_view(sheet, 0, view)
    }

    /// Place or replace a static overlay page at an exact sparse `index`, extending intermediate
    /// untouched slots with lightweight atlas placeholders and deferring bind-group creation until
    /// a drawn run actually references that chunk/mask. Returns previous GPU bytes held at `index`.
    pub fn set_page_at(
        &mut self,
        index: usize,
        sheet: Sheet,
        bytes: u64,
        view: wgpu::TextureView,
    ) -> u64 {
        let atlas = self.views[OverlayPageId::ATLAS.get() as usize].clone();
        while self.views.len() <= index {
            self.pages.push(Sheet {
                scale: [1.0, 1.0],
                layers: 1,
            });
            self.page_bytes.push(0);
            self.mask_groups.push(None);
            self.views.push(atlas.clone());
        }
        let prev_bytes = self.page_bytes[index];
        self.pages[index] = sheet;
        self.page_bytes[index] = bytes;
        self.mask_groups[index] = None;
        self.views[index] = view;
        let needed_groups = self.views.len().div_ceil(GROUP);
        if self.groups.len() < needed_groups {
            self.groups.resize_with(needed_groups, || None);
            self.blur_groups.resize_with(needed_groups, || None);
        }
        let chunk_index = index / GROUP;
        self.groups[chunk_index] = None;
        self.blur_groups[chunk_index] = None;
        prev_bytes
    }

    fn push_page_view(
        &mut self,
        sheet: Sheet,
        bytes: u64,
        view: wgpu::TextureView,
    ) -> OverlayPageId {
        let id = OverlayPageId::new(self.pages.len() as u32);
        self.pages.push(sheet);
        self.page_bytes.push(bytes);
        self.mask_groups.push(None);
        self.views.push(view);

        let needed_groups = self.views.len().div_ceil(GROUP);
        if self.groups.len() < needed_groups {
            self.groups.resize_with(needed_groups, || None);
            self.blur_groups.resize_with(needed_groups, || None);
        }
        let chunk_index = (self.views.len() - 1) / GROUP;
        self.groups[chunk_index] = None;
        self.blur_groups[chunk_index] = None;
        id
    }

    fn ensure_main_group(&mut self, device: &Device, frame: &Buffer, chunk_index: usize) {
        if self.groups[chunk_index].is_some() {
            return;
        }
        let chunk_start = chunk_index * GROUP;
        let chunk = &self.views[chunk_start..];
        let atlas = &self.views[OverlayPageId::ATLAS.get() as usize];
        let at = |i| chunk.get(i).unwrap_or(atlas);
        self.groups[chunk_index] = Some(
            Overlay0 {
                frame,
                quads: &self.buffer,
                atlas,
                atlas_sampler: &self.atlas_sampler,
                page0: at(0),
                page1: at(1),
                page2: at(2),
                page3: at(3),
                page4: at(4),
                page5: at(5),
                page6: at(6),
                page7: at(7),
                clips: &self.clips_buffer,
                gradients: &self.gradients_buffer,
            }
            .bind(device, &self.group0_layout),
        );
    }

    fn ensure_blur_group(&mut self, device: &Device, chunk_index: usize) {
        if self.blur_groups[chunk_index].is_some() {
            return;
        }
        let chunk_start = chunk_index * GROUP;
        let chunk = &self.views[chunk_start..];
        let atlas = &self.views[OverlayPageId::ATLAS.get() as usize];
        let at = |i| chunk.get(i).unwrap_or(atlas);
        self.blur_groups[chunk_index] = Some(
            Overlay0 {
                frame: &self.blur_frame_buffer,
                quads: &self.blur_quads_buffer,
                atlas,
                atlas_sampler: &self.atlas_sampler,
                page0: at(0),
                page1: at(1),
                page2: at(2),
                page3: at(3),
                page4: at(4),
                page5: at(5),
                page6: at(6),
                page7: at(7),
                clips: &self.blur_clips_buffer,
                gradients: &self.blur_gradients_buffer,
            }
            .bind(device, &self.group0_layout),
        );
    }

    fn ensure_mask_group(&mut self, device: &Device, mask_page: usize) {
        if self.mask_groups[mask_page].is_some() {
            return;
        }
        self.mask_groups[mask_page] = Some(
            Overlay1 {
                mask_page: &self.views[mask_page],
            }
            .bind(device, &self.group1_layout),
        );
    }

    /// Lazily create bind groups only for the exact chunk & mask indices drawn by `self.runs`.
    pub fn prepare_draw_bind_groups(&mut self, device: &Device, frame: &Buffer) {
        for idx in 0..self.runs.len() {
            let group = self.runs[idx].group;
            let mask_page = self.runs[idx].mask_page;
            self.ensure_main_group(device, frame, group);
            self.ensure_mask_group(device, mask_page);
        }
    }

    /// Truncate append-only static pages back to `base_pages` (preserving glyph atlas & dynamic
    /// slots) and return the number of GPU bytes freed (defense in depth).
    pub fn truncate_pages(&mut self, base_pages: usize) -> u64 {
        if self.views.len() <= base_pages || base_pages == 0 {
            return 0;
        }
        let removed_bytes: u64 = self.page_bytes.drain(base_pages..).sum();
        self.views.truncate(base_pages);
        self.pages.truncate(base_pages);
        self.mask_groups.truncate(base_pages);
        let group_count = base_pages.div_ceil(GROUP);
        self.groups.truncate(group_count);
        self.blur_groups.truncate(group_count);
        if !base_pages.is_multiple_of(GROUP) {
            self.groups[group_count - 1] = None;
            self.blur_groups[group_count - 1] = None;
        }
        removed_bytes
    }

    #[cfg(feature = "snapshot")]
    pub fn reset_for_capture(
        &mut self,
        rd: &RenderDevice,
        encoder: &mut wgpu::CommandEncoder,
        _frame: &Buffer,
        base_pages: usize,
    ) -> u64 {
        self.len = 0;
        self.clips_len = 0;
        self.gradients_len = 0;
        self.cpu_quads.clear();
        self.order.clear();
        self.pending.clear();
        self.runs.clear();
        self.next_runs.clear();
        self.blur_runs.clear();
        encoder.clear_buffer(&self.buffer, 0, None);
        encoder.clear_buffer(&self.clips_buffer, 0, None);
        encoder.clear_buffer(&self.gradients_buffer, 0, None);
        encoder.clear_buffer(&self.blur_frame_buffer, 0, None);
        encoder.clear_buffer(&self.blur_quads_buffer, 0, None);
        encoder.clear_buffer(&self.blur_clips_buffer, 0, None);
        encoder.clear_buffer(&self.blur_gradients_buffer, 0, None);
        rd.zero_r8_texture(&self.atlas);

        self.truncate_pages(base_pages)
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Bind a renderer-owned dynamic offscreen texture view (`D2Array`, 1 layer)
    /// into one reserved dynamic overlay slot (`1..OVERLAY_STATIC_PAGE_BASE`).
    pub fn set_dynamic_page(&mut self, page: OverlayPageId, view: wgpu::TextureView) {
        let idx = page.get() as usize;
        if idx == 0 || idx >= self.views.len() {
            return;
        }
        self.pages[idx] = Sheet {
            scale: [1.0, 1.0],
            layers: 1,
        };
        self.mask_groups[idx] = None;
        self.views[idx] = view;

        let chunk_index = idx / GROUP;
        self.groups[chunk_index] = None;
        self.blur_groups[chunk_index] = None;
    }

    pub fn validate_clips(&self, items: &[ClipRegion]) -> Result<u32, Error> {
        if items.len() > MAX_CLIPS {
            return Err(Error::Limit("overlay clips"));
        }
        for (i, clip) in items.iter().enumerate() {
            if clip.radius < 0 || clip.radii.iter().any(|&r| r < 0) || clip.parent > i as u32 {
                return Err(Error::Invalid("overlay clip node"));
            }
        }
        Ok(items.len() as u32)
    }

    pub fn validate_gradients(&self, items: &[Gradient]) -> Result<u32, Error> {
        if items.len() > MAX_GRADIENTS {
            return Err(Error::Limit("overlay gradients"));
        }
        for g in items {
            if g.stop_count == 0
                || usize::from(g.stop_count) > g.stops.len()
                || g.points.iter().chain(&g.radii).any(|v| !v.is_finite())
                || g.stops[..usize::from(g.stop_count)]
                    .iter()
                    .any(|s| !s.offset.is_finite() || s.srgb.iter().any(|c| !c.is_finite()))
            {
                return Err(Error::Invalid("overlay gradient"));
            }
        }
        Ok(items.len() as u32)
    }

    pub fn validate(
        &self,
        first: u32,
        items: &[Quad],
        len: u32,
        clips: u32,
        gradients: u32,
    ) -> Result<u32, Error> {
        if first > len || items.len() > (self.capacity - first) as usize {
            return Err(Error::Invalid("quad range"));
        }
        for q in items {
            let page = q.page.unwrap_or(self.default);
            let sheet = self
                .pages
                .get(page.get() as usize)
                .ok_or(Error::OverlayPage(page, "missing overlay image"))?;
            if let Some(m) = q.opacity_mask {
                let msheet = self
                    .pages
                    .get(m.page.get() as usize)
                    .ok_or(Error::OverlayPage(m.page, "missing overlay mask image"))?;
                if m.layer >= msheet.layers
                    || !m.strength.is_finite()
                    || m.uv.iter().any(|n| !n.is_finite())
                {
                    return Err(Error::Invalid("overlay mask parameters"));
                }
            }
            if q.gradient.is_some_and(|idx| idx >= gradients)
                || q.opacity_brush > gradients
                || (q.gradient.is_none() && q.layer >= sheet.layers)
                || q.ycocg && q.mask
                || q.radius < 0
                || q.radii.iter().any(|&r| r < 0)
                || (q.border.iter().any(|&b| b < 0)
                    && !matches!(
                        q.shadow_mode,
                        OverlayShadow::OuterFill | OverlayShadow::OuterHollow
                    ))
                || q.shadow_blur < 0
                || q.clip_node > clips
                || !q.hue.is_finite()
                || q.progress.is_some_and(|v| !(0.0..=1.0).contains(&v))
                || q.radial_clip.is_some_and(|r| {
                    !r.center[0].is_finite()
                        || !r.center[1].is_finite()
                        || !r.start.is_finite()
                        || !r.sweep.is_finite()
                })
                || q.filters.iter().any(|v| !v.is_finite())
                || q.uv.iter().chain(&q.tint).any(|n| !n.is_finite())
            {
                return Err(Error::Invalid("atlas layer or quad parameters"));
            }
        }
        Ok(len.max(first + items.len() as u32))
    }

    // Validate the final order, including any truncation, before publishing
    // a single atlas byte, quad or instance generation from this batch.
    pub fn schedule<'a>(
        &mut self,
        changes: impl Iterator<Item = Delta<'a>> + Clone,
        available: usize,
    ) -> Result<(), Error> {
        if !changes
            .clone()
            .any(|c| matches!(c, Delta::Quads { .. } | Delta::TruncateQuads(_)))
        {
            return Ok(());
        }
        self.pending.clone_from(&self.order);
        let default_slot = SlotOrder {
            page: self.default,
            mask_page: None,
            blend: PaintBlend::Normal,
        };
        for delta in changes {
            match delta {
                Delta::Quads { first, items } => {
                    let end = first.get() as usize + items.len();
                    self.pending
                        .resize(end.max(self.pending.len()), default_slot);
                    for (slot, q) in self.pending[first.get() as usize..end]
                        .iter_mut()
                        .zip(items)
                    {
                        let page = if q.gradient.is_some() {
                            self.default
                        } else {
                            q.page.unwrap_or(self.default)
                        };
                        *slot = SlotOrder {
                            page,
                            mask_page: q.opacity_mask.map(|m| m.page),
                            blend: quad_paint_blend(q.blend, page, q.gradient.is_some()),
                        };
                    }
                }
                Delta::TruncateQuads(n) => self.pending.truncate(n as usize),
                _ => {}
            }
        }
        if self.pending == self.order {
            return Ok(());
        }
        self.next_runs.clear();
        let mut current_group: Option<usize> = None;
        let mut current_mask: Option<usize> = None;
        let mut current_blend: Option<PaintBlend> = None;
        let mut first = 0u32;
        for (i, slot) in self.pending.iter().enumerate() {
            let group = if slot.page == self.default {
                None
            } else {
                Some(slot.page.get() as usize / GROUP)
            };
            let mask = slot.mask_page.map(|p| p.get() as usize);
            let group_conflict =
                group.is_some() && current_group.is_some() && group != current_group;
            let mask_conflict = mask.is_some() && current_mask.is_some() && mask != current_mask;
            let blend_conflict = current_blend.is_some_and(|b| b != slot.blend);
            if group_conflict || mask_conflict || blend_conflict {
                if self.next_runs.len() >= available {
                    return Err(Error::DrawBudget("overlay runs"));
                }
                self.next_runs.push(Run {
                    group: current_group.unwrap_or(0),
                    mask_page: current_mask.unwrap_or(self.default.get() as usize),
                    blend: current_blend.unwrap_or(PaintBlend::Normal),
                    start: first,
                    end: i as u32,
                });
                first = i as u32;
                current_group = group;
                current_mask = mask;
                current_blend = Some(slot.blend);
            } else {
                if group.is_some() {
                    current_group = group;
                }
                if mask.is_some() {
                    current_mask = mask;
                }
                current_blend.get_or_insert(slot.blend);
            }
        }
        if !self.pending.is_empty() {
            if self.next_runs.len() >= available {
                return Err(Error::DrawBudget("overlay runs"));
            }
            self.next_runs.push(Run {
                group: current_group.unwrap_or(0),
                mask_page: current_mask.unwrap_or(self.default.get() as usize),
                blend: current_blend.unwrap_or(PaintBlend::Normal),
                start: first,
                end: self.pending.len() as u32,
            });
        }
        std::mem::swap(&mut self.runs, &mut self.next_runs);
        std::mem::swap(&mut self.order, &mut self.pending);
        Ok(())
    }

    pub(crate) fn max_storage_binding_bytes(&self) -> u64 {
        [
            self.buffer.size(),
            self.clips_buffer.size(),
            self.gradients_buffer.size(),
            self.blur_quads_buffer.size(),
            self.blur_clips_buffer.size(),
            self.blur_gradients_buffer.size(),
        ]
        .into_iter()
        .max()
        .unwrap_or(0)
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) -> u32 {
        let mut active_blend: Option<PaintBlend> = None;
        for run in &self.runs {
            if active_blend != Some(run.blend) {
                pass.set_pipeline(match run.blend {
                    PaintBlend::Normal => &self.pipeline,
                    PaintBlend::Screen => &self.screen_pipeline,
                    PaintBlend::Premul => &self.premul_pipeline,
                });
                active_blend = Some(run.blend);
            }
            pass.set_bind_group(
                0,
                self.groups[run.group]
                    .as_ref()
                    .expect("overlay draw bind group prepared"),
                &[],
            );
            pass.set_bind_group(
                1,
                self.mask_groups[run.mask_page]
                    .as_ref()
                    .expect("overlay mask bind group prepared"),
                &[],
            );
            pass.draw(0..6, run.start..run.end);
        }
        self.runs.len() as u32
    }

    /// Render every active blurred panel's own source quads into the offscreen `blur_src` atlas
    /// in premultiplied linear RGBA before separable Gaussian H+V blurring.
    pub fn draw_blur_source(
        &mut self,
        device: &Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        blur: &crate::BlurPass,
    ) -> (u32, u64) {
        let mut uploaded = 0u64;
        let frame = GpuFrame {
            viewport: [blur.atlas_size[0] as f32, blur.atlas_size[1] as f32],
            encode_srgb: 0,
            ..GpuFrame::default()
        };
        let frame_bytes = bytemuck::bytes_of(&frame);
        queue.write_buffer(&self.blur_frame_buffer, 0, frame_bytes);
        uploaded += frame_bytes.len() as u64;

        let clips = &blur.clips[..blur.clips.len().min(MAX_BLUR_CLIPS)];
        if !clips.is_empty() {
            self.clip_scratch.clear();
            self.clip_scratch.extend(clips.iter().map(encode_clip));
            let data = bytemuck::cast_slice(&self.clip_scratch);
            queue.write_buffer(&self.blur_clips_buffer, 0, data);
            uploaded += data.len() as u64;
        }
        let grads = &blur.gradients[..blur.gradients.len().min(MAX_BLUR_GRADIENTS)];
        if !grads.is_empty() {
            self.gradient_scratch.clear();
            self.gradient_scratch
                .extend(grads.iter().map(encode_gradient));
            let data = bytemuck::cast_slice(&self.gradient_scratch);
            queue.write_buffer(&self.blur_gradients_buffer, 0, data);
            uploaded += data.len() as u64;
        }

        let quads = &blur.quads[..blur.quads.len().min(MAX_BLUR_QUADS)];
        let brush_rects = compute_glyph_brush_rects(quads);
        self.scratch.clear();
        self.blur_runs.clear();
        let mut current_group: Option<usize> = None;
        let mut current_mask: Option<usize> = None;
        let mut current_blend: Option<PaintBlend> = None;
        let mut first = 0u32;
        for (q_idx, q) in quads.iter().enumerate() {
            let page = if q.gradient.is_some() {
                self.default
            } else {
                let candidate = q.page.unwrap_or(self.default);
                if (candidate.get() as usize) < self.pages.len() {
                    candidate
                } else {
                    self.default
                }
            };
            let mask_page = q
                .opacity_mask
                .filter(|m| (m.page.get() as usize) < self.pages.len())
                .map(|m| m.page.get() as usize);
            let blend = quad_paint_blend(q.blend, page, q.gradient.is_some());
            let group = if page == self.default {
                None
            } else {
                Some(page.get() as usize / GROUP)
            };
            let idx = self.scratch.len() as u32;
            let group_conflict =
                group.is_some() && current_group.is_some() && group != current_group;
            let mask_conflict =
                mask_page.is_some() && current_mask.is_some() && mask_page != current_mask;
            let blend_conflict = current_blend.is_some_and(|b| b != blend);
            if idx > first && (group_conflict || mask_conflict || blend_conflict) {
                self.blur_runs.push(Run {
                    group: current_group.unwrap_or(0),
                    mask_page: current_mask.unwrap_or(self.default.get() as usize),
                    blend: current_blend.unwrap_or(PaintBlend::Normal),
                    start: first,
                    end: idx,
                });
                first = idx;
                current_group = group;
                current_mask = mask_page;
                current_blend = Some(blend);
            } else {
                if group.is_some() {
                    current_group = group;
                }
                if mask_page.is_some() {
                    current_mask = mask_page;
                }
                current_blend.get_or_insert(blend);
            }
            self.scratch.push(encode_quad(
                &self.pages,
                self.default,
                q,
                brush_rects[q_idx],
            ));
        }
        if !self.scratch.is_empty() {
            self.blur_runs.push(Run {
                group: current_group.unwrap_or(0),
                mask_page: current_mask.unwrap_or(self.default.get() as usize),
                blend: current_blend.unwrap_or(PaintBlend::Normal),
                start: first,
                end: self.scratch.len() as u32,
            });
            let data = bytemuck::cast_slice(&self.scratch);
            queue.write_buffer(&self.blur_quads_buffer, 0, data);
            uploaded += data.len() as u64;
        }

        for idx in 0..self.blur_runs.len() {
            let group = self.blur_runs[idx].group;
            let mask_page = self.blur_runs[idx].mask_page;
            self.ensure_blur_group(device, group);
            self.ensure_mask_group(device, mask_page);
        }

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("offscreen-blur-source"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        let mut active_blend: Option<PaintBlend> = None;
        for run in &self.blur_runs {
            if active_blend != Some(run.blend) {
                pass.set_pipeline(match run.blend {
                    PaintBlend::Normal => &self.blur_pipeline,
                    PaintBlend::Screen => &self.blur_screen_pipeline,
                    PaintBlend::Premul => &self.blur_premul_pipeline,
                });
                active_blend = Some(run.blend);
            }
            pass.set_bind_group(
                0,
                self.blur_groups[run.group]
                    .as_ref()
                    .expect("overlay blur bind group prepared"),
                &[],
            );
            pass.set_bind_group(
                1,
                self.mask_groups[run.mask_page]
                    .as_ref()
                    .expect("overlay mask bind group prepared"),
                &[],
            );
            pass.draw(0..6, run.start..run.end);
        }
        (self.blur_runs.len() as u32, uploaded)
    }

    pub fn update(&mut self, queue: &wgpu::Queue, delta: Delta<'_>) -> u64 {
        match delta {
            Delta::Clips(items) => {
                self.clips_len = items.len() as u32;
                if items.is_empty() {
                    return 0;
                }
                self.clip_scratch.clear();
                self.clip_scratch.extend(items.iter().map(encode_clip));
                let data = bytemuck::cast_slice(&self.clip_scratch);
                queue.write_buffer(&self.clips_buffer, 0, data);
                data.len() as u64
            }
            Delta::Gradients(items) => {
                self.gradients_len = items.len() as u32;
                if items.is_empty() {
                    return 0;
                }
                self.gradient_scratch.clear();
                self.gradient_scratch
                    .extend(items.iter().map(encode_gradient));
                let data = bytemuck::cast_slice(&self.gradient_scratch);
                queue.write_buffer(&self.gradients_buffer, 0, data);
                data.len() as u64
            }
            Delta::Quads { first, items } if !items.is_empty() => {
                let start = first.get() as usize;
                let end = start + items.len();
                if end > self.cpu_quads.len() {
                    self.cpu_quads.resize(end, items[0]);
                }
                self.cpu_quads[start..end].copy_from_slice(items);
                self.len = self.len.max(end as u32);
                let mut upload_start = start;
                let mut upload_end = end;
                if upload_start > 0
                    && is_brush_glyph(&self.cpu_quads[upload_start])
                    && same_glyph_brush_run(
                        &self.cpu_quads[upload_start - 1],
                        &self.cpu_quads[upload_start],
                    )
                {
                    let anchor = &self.cpu_quads[upload_start];
                    while upload_start > 0
                        && same_glyph_brush_run(&self.cpu_quads[upload_start - 1], anchor)
                    {
                        upload_start -= 1;
                    }
                }
                if upload_end < self.cpu_quads.len()
                    && is_brush_glyph(&self.cpu_quads[upload_end - 1])
                    && same_glyph_brush_run(
                        &self.cpu_quads[upload_end - 1],
                        &self.cpu_quads[upload_end],
                    )
                {
                    let anchor = &self.cpu_quads[upload_end - 1];
                    while upload_end < self.cpu_quads.len()
                        && same_glyph_brush_run(anchor, &self.cpu_quads[upload_end])
                    {
                        upload_end += 1;
                    }
                }
                let slice = &self.cpu_quads[upload_start..upload_end];
                let brush_rects = compute_glyph_brush_rects(slice);
                self.scratch.clear();
                let (pages, default) = (&self.pages, self.default);
                self.scratch.extend(
                    slice
                        .iter()
                        .zip(&brush_rects)
                        .map(|(q, &rect)| encode_quad(pages, default, q, rect)),
                );
                let data = bytemuck::cast_slice(&self.scratch);
                queue.write_buffer(
                    &self.buffer,
                    (upload_start * size_of::<GpuQuad>()) as u64,
                    data,
                );
                data.len() as u64
            }
            Delta::TruncateQuads(len) => {
                self.len = len;
                self.cpu_quads.truncate(len as usize);
                0
            }
            _ => 0,
        }
    }
}

fn is_brush_glyph(q: &Quad) -> bool {
    q.mask && q.page.is_none() && q.gradient.is_none() && q.opacity_brush != 0
}

fn same_glyph_brush_run(a: &Quad, b: &Quad) -> bool {
    is_brush_glyph(a)
        && is_brush_glyph(b)
        && a.opacity_brush == b.opacity_brush
        && a.clip == b.clip
        && a.clip_node == b.clip_node
}

/// Compute union Q26.6 bounding rectangles across contiguous text glyph runs sharing one
/// `opacity_brush` gradient so `color: gradient(...)` spans the whole label instead of per glyph.
fn compute_glyph_brush_rects(quads: &[Quad]) -> Vec<[f32; 4]> {
    let mut rects = vec![[0.0_f32; 4]; quads.len()];
    let mut i = 0usize;
    while i < quads.len() {
        if !is_brush_glyph(&quads[i]) {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < quads.len() && same_glyph_brush_run(&quads[i], &quads[end]) {
            end += 1;
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for q in &quads[i..end] {
            for [cx, cy] in q.corners {
                min_x = min_x.min(cx);
                min_y = min_y.min(cy);
                max_x = max_x.max(cx);
                max_y = max_y.max(cy);
            }
        }
        let rect = if max_x > min_x && max_y > min_y {
            [min_x as f32, min_y as f32, max_x as f32, max_y as f32]
        } else {
            [0.0; 4]
        };
        rects[i..end].fill(rect);
        i = end;
    }
    rects
}

fn encode_quad(pages: &[Sheet], default: OverlayPageId, q: &Quad, brush_rect: [f32; 4]) -> GpuQuad {
    let id = if q.gradient.is_some() {
        default
    } else {
        let candidate = q.page.unwrap_or(default);
        if (candidate.get() as usize) < pages.len() {
            candidate
        } else {
            default
        }
    };
    let sheet = &pages[id.get() as usize];
    let [[x, y], [a, b], [c, d], [e, f]] = q.corners;
    let mode = if q.gradient.is_some() {
        3u32
    } else {
        u32::from(q.mask) | (u32::from(q.ycocg) << 1)
    };
    let shadow_bits = match q.shadow_mode {
        OverlayShadow::None => 0u32,
        OverlayShadow::OuterFill => 1u32,
        OverlayShadow::OuterHollow => 2u32,
        OverlayShadow::Inset => 3u32,
    };
    let screen_bit = u32::from(!matches!(q.blend, OverlayBlend::Normal));
    let flags_y = mode
        | (shadow_bits << 4)
        | (u32::from(q.silhouette) << 6)
        | (screen_bit << 7)
        | ((q.clip_node & 1023) << 8)
        | (q.opacity_brush << 18);
    let radii = if q.radii != [0; 4] {
        q.radii.map(|r| r as f32)
    } else {
        [q.radius as f32; 4]
    };
    let radial_clip = if let Some(rc) = q.radial_clip {
        let sweep = if rc.sweep.abs() >= TAU {
            100.0
        } else {
            rc.sweep
        };
        [rc.center[0], rc.center[1], rc.start, sweep]
    } else if let Some(p) = q.progress {
        if p >= 1.0 {
            [0.5, 0.5, 0.0, 100.0]
        } else {
            [0.5, 0.5, 0.0, p * TAU]
        }
    } else {
        [0.5, 0.5, 0.0, 100.0]
    };
    let premul_bit = u32::from(matches!(
        quad_paint_blend(q.blend, id, q.gradient.is_some()),
        PaintBlend::Premul
    ));
    let (mask_uv, mask_flags, mask_strength) = if let Some(m) = q
        .opacity_mask
        .filter(|m| (m.page.get() as usize) < pages.len())
    {
        let msheet = &pages[m.page.get() as usize];
        let muv = std::array::from_fn(|i| m.uv[i] * msheet.scale[i % 2]);
        let z = (m.layer & 65535) | (1 << 16) | (u32::from(m.ycocg) << 17) | (premul_bit << 18);
        (muv, z, m.strength)
    } else {
        ([0.0; 4], premul_bit << 18, 0.0)
    };
    GpuQuad {
        filters: crate::cull::with_w(q.filters, q.hue),
        top: [x, y, a, b],
        bottom: [c, d, e, f],
        clip: q.clip,
        uv: std::array::from_fn(|i| q.uv[i] * sheet.scale[i % 2]),
        tint: q.tint,
        radii,
        border: q.border.map(|b| b as f32),
        radial_clip,
        mask_uv,
        shadow_mask: [q.shadow_blur as f32, mask_strength, 0.0, 0.0],
        brush_rect,
        flags: [
            q.gradient.unwrap_or(q.layer),
            flags_y,
            mask_flags,
            if id == default {
                0
            } else {
                1 + id.get() % GROUP as u32
            },
        ],
    }
}

fn encode_clip(c: &ClipRegion) -> GpuClip {
    let [tl, tr, _, bl] = c.corners;
    let axes = u32::from(c.axes[0]) | (u32::from(c.axes[1]) << 1);
    let radii = if c.radii != [0; 4] {
        c.radii.map(|r| r as f32)
    } else {
        [c.radius as f32; 4]
    };
    GpuClip {
        origin_radius: [tl[0] as f32, tl[1] as f32, radii[0], 0.0],
        edges: [
            (tr[0] - tl[0]) as f32,
            (tr[1] - tl[1]) as f32,
            (bl[0] - tl[0]) as f32,
            (bl[1] - tl[1]) as f32,
        ],
        radii,
        flags: [c.parent, axes, 0, 0],
    }
}

fn encode_gradient(g: &Gradient) -> GpuGradient {
    // The game mixes the stops of a gradient as light.
    let stops = g.stops.map(|stop| {
        let [r, g, b, a] = stop.srgb;
        [linear(r), linear(g), linear(b), a]
    });
    let offsets = [
        [
            g.stops[0].offset,
            g.stops[1].offset,
            g.stops[2].offset,
            g.stops[3].offset,
        ],
        [
            g.stops[4].offset,
            g.stops[5].offset,
            g.stops[6].offset,
            g.stops[7].offset,
        ],
    ];
    GpuGradient {
        points: g.points,
        params: [
            g.radii[0],
            g.radii[1],
            if g.radial { 1.0 } else { 0.0 },
            f32::from(g.stop_count),
        ],
        stops,
        offsets,
    }
}
