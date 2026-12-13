use crate::{
    ClipRegion, Config, Delta, Error, Overlay, Page, Quad,
    gpu::*,
    pipeline::{layout, sampler, shader},
};
use wgpu::{Buffer, Device, TextureView};

// Eight regular page bindings plus the permanent mask atlas. Core
// WebGPU needs neither descriptor arrays nor non-uniform indexing.
const GROUP: usize = 8;
pub(crate) const MAX_CLIPS: usize = 256;

struct Sheet {
    scale: [f32; 2],
    layers: u32,
}

pub(crate) struct Paint {
    pipeline: wgpu::RenderPipeline,
    pages: Vec<Sheet>,
    groups: Vec<wgpu::BindGroup>,
    default: crate::PageId,
    order: Vec<crate::PageId>,
    pending: Vec<crate::PageId>,
    runs: Vec<(usize, std::ops::Range<u32>)>,
    next_runs: Vec<(usize, std::ops::Range<u32>)>,
    buffer: Buffer,
    clips_buffer: Buffer,
    capacity: u32,
    pub atlas: wgpu::Texture,
    pub len: u32,
    pub clips_len: u32,
    scratch: Vec<GpuQuad>,
    clip_scratch: Vec<GpuClip>,
}

impl Overlay {
    pub(crate) fn bytes(self) -> u64 {
        u64::from(self.capacity) * size_of::<GpuQuad>() as u64
            + (MAX_CLIPS as u64) * size_of::<GpuClip>() as u64
    }

    pub(crate) fn validate(self, pages: &[Page<'_>], limits: &wgpu::Limits) -> Result<(), Error> {
        if self.atlas.0 as usize >= pages.len() {
            return Err(Error::Page(self.atlas, "missing overlay atlas"));
        }
        if self.capacity == 0
            || self.bytes()
                > limits
                    .max_storage_buffer_binding_size
                    .min(limits.max_buffer_size)
        {
            return Err(Error::Limit("overlay capacity"));
        }
        Ok(())
    }
}

impl Paint {
    pub fn new(
        device: &Device,
        config: Config,
        frame: &Buffer,
        overlay: Overlay,
        pages: &[Page<'_>],
        views: &[TextureView],
    ) -> Self {
        let module = shader(
            device,
            "overlay",
            include_str!(concat!(env!("OUT_DIR"), "/overlay.wgsl")),
        );
        let group = Overlay0::layout(device);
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
        let atlas_sampler = sampler(device, false, false);
        let atlas = &views[overlay.atlas.0 as usize];
        let groups = views
            .chunks(GROUP)
            .map(|v| {
                let at = |i| v.get(i).unwrap_or(atlas);
                Overlay0 {
                    frame,
                    quads: &buffer,
                    atlas,
                    atlas_sampler: &atlas_sampler,
                    page0: at(0),
                    page1: at(1),
                    page2: at(2),
                    page3: at(3),
                    page4: at(4),
                    page5: at(5),
                    page6: at(6),
                    page7: at(7),
                    clips: &clips_buffer,
                }
                .bind(device, &group)
            })
            .collect();
        let pages = pages
            .iter()
            .map(|page| Sheet {
                scale: std::array::from_fn(|i| page.display[i] as f32 / page.size[i] as f32),
                layers: page.layers,
            })
            .collect();
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            layout: Some(&layout(device, &[Some(&group)])),
            label: Some("overlay"),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("overlay_vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("overlay_fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            pages,
            groups,
            default: overlay.atlas,
            order: Vec::with_capacity(overlay.capacity as usize),
            pending: Vec::with_capacity(overlay.capacity as usize),
            runs: Vec::with_capacity(crate::geometry::MAX_DRAWS),
            next_runs: Vec::with_capacity(crate::geometry::MAX_DRAWS),
            buffer,
            clips_buffer,
            capacity: overlay.capacity,
            atlas: views[overlay.atlas.0 as usize].texture().clone(),
            len: 0,
            clips_len: 0,
            scratch: Vec::with_capacity(overlay.capacity as usize),
            clip_scratch: Vec::with_capacity(MAX_CLIPS),
        }
    }

    pub fn validate_clips(&self, items: &[ClipRegion]) -> Result<u32, Error> {
        if items.len() > MAX_CLIPS {
            return Err(Error::Limit("overlay clips"));
        }
        for (i, clip) in items.iter().enumerate() {
            if clip.radius < 0 || clip.parent > i as u32 {
                return Err(Error::Invalid("overlay clip node"));
            }
        }
        Ok(items.len() as u32)
    }

    pub fn validate(&self, first: u32, items: &[Quad], len: u32, clips: u32) -> Result<u32, Error> {
        if first > len || items.len() > (self.capacity - first) as usize {
            return Err(Error::Invalid("quad range"));
        }
        for q in items {
            let page = q.page.unwrap_or(self.default);
            let sheet = self
                .pages
                .get(page.0 as usize)
                .ok_or(Error::Page(page, "missing overlay image"))?;
            if q.layer >= sheet.layers
                || q.ycocg && q.mask
                || q.radius < 0
                || q.clip_node > clips
                || q.progress.is_some_and(|v| !(0.0..=1.0).contains(&v))
                || q.filters.iter().any(|v| !v.is_finite())
                || q.uv.iter().chain(&q.tint).any(|n| !n.is_finite())
            {
                return Err(Error::Invalid("atlas layer or quad parameters"));
            }
        }
        Ok(len.max(first + items.len() as u32))
    }

    pub fn draws(&self) -> usize {
        self.runs.len()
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
        for delta in changes {
            match delta {
                Delta::Quads { first, items } => {
                    let end = first.0 as usize + items.len();
                    self.pending
                        .resize(end.max(self.pending.len()), self.default);
                    for (id, q) in self.pending[first.0 as usize..end].iter_mut().zip(items) {
                        *id = q.page.unwrap_or(self.default);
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
        let mut current = None;
        let mut first = 0;
        // The atlas is bound in every group. Labels and solids between
        // two images from the same group therefore stay in one draw.
        for (i, &page) in self.pending.iter().enumerate() {
            if page == self.default {
                continue;
            }
            let group = page.0 as usize / GROUP;
            if let Some(prev) = current
                && prev != group
            {
                if self.next_runs.len() >= available {
                    return Err(Error::Limit("overlay draws"));
                }
                self.next_runs.push((prev, first..i as u32));
                first = i as u32;
            }
            current = Some(group);
        }
        if !self.pending.is_empty() {
            if self.next_runs.len() >= available {
                return Err(Error::Limit("overlay draws"));
            }
            self.next_runs
                .push((current.unwrap_or(0), first..self.pending.len() as u32));
        }
        std::mem::swap(&mut self.runs, &mut self.next_runs);
        std::mem::swap(&mut self.order, &mut self.pending);
        Ok(())
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) -> u32 {
        pass.set_pipeline(&self.pipeline);
        for (page, range) in &self.runs {
            pass.set_bind_group(0, &self.groups[*page], &[]);
            pass.draw(0..6, range.clone());
        }
        self.runs.len() as u32
    }

    pub fn update(&mut self, queue: &wgpu::Queue, delta: Delta<'_>) -> u64 {
        match delta {
            Delta::Clips(items) => {
                self.clips_len = items.len() as u32;
                if items.is_empty() {
                    return 0;
                }
                self.clip_scratch.clear();
                self.clip_scratch.extend(items.iter().map(|c| {
                    let [tl, tr, _, bl] = c.corners;
                    let axes = u32::from(c.axes[0]) | (u32::from(c.axes[1]) << 1);
                    GpuClip {
                        origin_radius: [tl[0] as f32, tl[1] as f32, c.radius as f32, 0.0],
                        edges: [
                            (tr[0] - tl[0]) as f32,
                            (tr[1] - tl[1]) as f32,
                            (bl[0] - tl[0]) as f32,
                            (bl[1] - tl[1]) as f32,
                        ],
                        flags: [c.parent, axes, 0, 0],
                    }
                }));
                let data = bytemuck::cast_slice(&self.clip_scratch);
                queue.write_buffer(&self.clips_buffer, 0, data);
                data.len() as u64
            }
            Delta::Quads { first, items } if !items.is_empty() => {
                self.scratch.clear();
                self.len = self.len.max(first.0 + items.len() as u32);
                self.scratch.extend(items.iter().map(|q| {
                    let id = q.page.unwrap_or(self.default);
                    let sheet = &self.pages[id.0 as usize];
                    let [[x, y], [a, b], [c, d], [e, f]] = q.corners;
                    let mode = u32::from(q.mask) | (u32::from(q.ycocg) << 1);
                    GpuQuad {
                        filters: crate::cull::with_w(q.filters, q.progress.unwrap_or(-1.)),
                        top: [x, y, a, b],
                        bottom: [c, d, e, f],
                        clip: q.clip,
                        uv: std::array::from_fn(|i| q.uv[i] * sheet.scale[i % 2]),
                        tint: q.tint,
                        flags: [
                            q.layer,
                            mode | (q.clip_node << 8),
                            q.radius as u32,
                            if id == self.default {
                                0
                            } else {
                                1 + id.0 % GROUP as u32
                            },
                        ],
                    }
                }));
                let data = bytemuck::cast_slice(&self.scratch);
                queue.write_buffer(
                    &self.buffer,
                    u64::from(first.0) * size_of::<GpuQuad>() as u64,
                    data,
                );
                data.len() as u64
            }
            Delta::TruncateQuads(len) => {
                self.len = len;
                0
            }
            _ => 0,
        }
    }
}

impl From<gemdota2_gpu_types::glyph::GlyphQuad> for Quad {
    fn from(glyph: gemdota2_gpu_types::glyph::GlyphQuad) -> Self {
        use std::sync::LazyLock;
        static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
            std::array::from_fn(|i| {
                let s = i as f32 / 255.;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    libm::powf((s + 0.055) / 1.055, 2.4)
                }
            })
        });
        let [w, h] = glyph.region.page().map(f32::from);
        let [x, y] = glyph.region.origin().map(|v| v as f32);
        let [dx, dy] = glyph.region.size().map(|v| v as f32);
        let [r, g, b, a] = glyph.srgb;
        Self {
            page: None,
            filters: [1.; 3],
            radius: 0,
            progress: None,
            corners: glyph.corners,
            clip: glyph.clip,
            layer: glyph.region.layer(),
            uv: [x / w, y / h, (x + dx) / w, (y + dy) / h],
            tint: [
                LINEAR[r as usize],
                LINEAR[g as usize],
                LINEAR[b as usize],
                f32::from(a) / 255.,
            ],
            mask: true,
            ycocg: false,
            clip_node: 0,
        }
    }
}

impl<'a> From<gemdota2_gpu_types::glyph::MaskWrite<'a>> for Delta<'a> {
    fn from(write: gemdota2_gpu_types::glyph::MaskWrite<'a>) -> Self {
        Self::Atlas {
            layer: write.region.layer(),
            origin: write.region.origin(),
            size: write.region.size(),
            bytes: write.bytes,
        }
    }
}
