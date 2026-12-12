use crate::{
    Config, Delta, Error, Overlay, Page, Quad,
    gpu::*,
    pipeline::{layout, sampler, shader},
};
use wgpu::{Buffer, Device, TextureView};

pub(crate) struct Paint {
    pub pipeline: wgpu::RenderPipeline,
    pub bind: wgpu::BindGroup,
    buffer: Buffer,
    capacity: u32,
    pub atlas: wgpu::Texture,
    pub len: u32,
    scale: [f32; 2],
    scratch: Vec<GpuQuad>,
}

impl Overlay {
    pub(crate) fn bytes(self) -> u64 {
        u64::from(self.capacity) * size_of::<GpuQuad>() as u64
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
        page: Page<'_>,
        atlas: &TextureView,
    ) -> Self {
        let module = shader(
            device,
            "overlay",
            include_str!(concat!(env!("OUT_DIR"), "/overlay.wgsl")),
        );
        let group = Overlay0::layout(device);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("paint order"),
            size: overlay.bytes(),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = Overlay0 {
            frame,
            quads: &buffer,
            atlas,
            atlas_sampler: &sampler(device, false, false),
        }
        .bind(device, &group);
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
            bind,
            buffer,
            capacity: overlay.capacity,
            atlas: atlas.texture().clone(),
            len: 0,
            scale: std::array::from_fn(|i| page.display[i] as f32 / page.size[i] as f32),
            scratch: Vec::with_capacity(overlay.capacity as usize),
        }
    }

    pub fn validate(&self, first: u32, items: &[Quad], len: u32) -> Result<u32, Error> {
        if first > len || items.len() > (self.capacity - first) as usize {
            return Err(Error::Invalid("quad range"));
        }
        for q in items {
            if q.layer >= self.atlas.depth_or_array_layers()
                || q.uv.iter().chain(&q.tint).any(|n| !n.is_finite())
            {
                return Err(Error::Invalid("atlas layer or quad parameters"));
            }
        }
        Ok(len.max(first + items.len() as u32))
    }

    pub fn update(&mut self, queue: &wgpu::Queue, delta: Delta<'_>) -> u64 {
        match delta {
            Delta::Quads { first, items } if !items.is_empty() => {
                self.scratch.clear();
                self.scratch.extend(items.iter().map(|q| {
                    let [[x, y], [a, b], [c, d], [e, f]] = q.corners;
                    GpuQuad {
                        top: [x, y, a, b],
                        bottom: [c, d, e, f],
                        clip: q.clip,
                        uv: std::array::from_fn(|i| q.uv[i] * self.scale[i % 2]),
                        tint: q.tint,
                        flags: [q.layer, u32::from(q.mask), 0, 0],
                    }
                }));
                self.len = self.len.max(first.0 + items.len() as u32);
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
