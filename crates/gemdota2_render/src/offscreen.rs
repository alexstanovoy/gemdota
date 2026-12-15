//! Bounded deterministic offscreen GPU pre-passes feeding reserved dynamic
//! `OverlayPageId` slots (`BLUR`, `SCENE_PORTRAIT`, `SCENE_PARTICLE`) before
//! final Panorama overlay compositing.
use crate::{
    BlurPass, Error, InstanceId, PageId, ParticleRow, SpriteDraw, Surface, VertexFamily, View,
    cull,
    device::RenderDevice,
    gpu::*,
    overlay::Paint,
    particles::{OffscreenParticlePool, OffscreenParticleTarget, ParticlePipelines},
    pipeline::{self, SurfacePass},
    resident::Resident,
    state::State,
    texture::{self, DEPTH, HDR},
};
use gemdota2_draw::{
    BLUR_ATLAS_SIZE, MAX_BLUR_REGIONS, MAX_PARTICLE_SCENES, MAX_SCENE_PANELS,
    SCENE_PANEL_ATLAS_SIZE, SCENE_PANEL_MAX_CELL_SIDE,
};
use std::ops::Range;
use wgpu::{
    BindGroup, Buffer, BufferUsages as U, CommandEncoder, Device, Queue, RenderPipeline,
    TextureFormat, TextureUsages as Usage, TextureView,
};

const SCENE_CELL_SCRATCH_SIZE: [u32; 2] = [SCENE_PANEL_MAX_CELL_SIDE, SCENE_PANEL_MAX_CELL_SIDE];
const MAX_PORTRAIT_VISIBLE_PER_PANEL: usize = 2048;
const MAX_PORTRAIT_VISIBLE: usize = MAX_SCENE_PANELS * MAX_PORTRAIT_VISIBLE_PER_PANEL;
const SCENE_BLIT_BASE: usize = 0;
const PARTICLE_BLIT_BASE: usize = MAX_SCENE_PANELS;
const BLUR_PARAM_BASE: usize = MAX_SCENE_PANELS + MAX_PARTICLE_SCENES;
const MAX_BLUR_PARAM_SLOTS: usize = BLUR_PARAM_BASE + MAX_BLUR_REGIONS * 4 * 2;

pub type OffscreenBlur = BlurPass;

/// Cooked `PortraitBackgroundTexture` page and 4-corner bilinear tint (`PortraitBackgroundColor1..4`).
#[derive(Clone, Copy, Debug)]
pub struct OffscreenPortraitBg {
    pub page: PageId,
    pub tints: [[f32; 3]; 4],
    pub ycocg: bool,
}

/// CPU-staged particle rows and sprite draw spans bound to one `<DOTAParticleScenePanel>`.
#[derive(Clone, Debug, Default)]
pub struct OffscreenParticleBatch {
    pub rows: Vec<ParticleRow>,
    pub draws: Vec<SpriteDraw>,
}

#[derive(Clone, Debug)]
pub struct OffscreenScenePanel {
    pub atlas_rect: [u32; 4],
    pub view: View,
    pub instances: Vec<InstanceId>,
    pub static_slot_ranges: Vec<Range<u32>>,
    pub clear_color: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct OffscreenParticleScene {
    pub atlas_rect: [u32; 4],
    pub view: View,
    pub clear_color: [f32; 4],
}

#[derive(Clone, Debug, Default)]
pub struct OffscreenPlan {
    pub blur: Option<OffscreenBlur>,
    pub scene_panels: Vec<OffscreenScenePanel>,
    pub particle_scenes: Vec<OffscreenParticleScene>,
}

pub(crate) fn fixed_bytes() -> u64 {
    let scratch_area =
        u64::from(SCENE_CELL_SCRATCH_SIZE[0]) * u64::from(SCENE_CELL_SCRATCH_SIZE[1]);
    let scene_atlas_area =
        u64::from(SCENE_PANEL_ATLAS_SIZE[0]) * u64::from(SCENE_PANEL_ATLAS_SIZE[1]);
    let blur_area = u64::from(BLUR_ATLAS_SIZE[0]) * u64::from(BLUR_ATLAS_SIZE[1]);
    blur_area * 4 * 3
        + scratch_area * 16 * 2
        + scene_atlas_area * 4 * 2
        + ((MAX_SCENE_PANELS + MAX_PARTICLE_SCENES) * size_of::<GpuFrame>()) as u64
        + (MAX_PORTRAIT_VISIBLE * 8) as u64
        + (MAX_BLUR_PARAM_SLOTS * size_of::<GpuBlurParams>()) as u64
        + (MAX_SCENE_PANELS * size_of::<GpuPortraitBg>()) as u64
}

pub(crate) fn total_bytes() -> u64 {
    fixed_bytes()
}

fn create_overlay_target(
    device: &Device,
    label: &str,
    size: [u32; 2],
) -> (TextureView, TextureView) {
    let tex = texture::texture(
        device,
        label,
        size,
        TextureFormat::Rgba8UnormSrgb,
        Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING,
    );
    let view_2d = tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2),
        ..Default::default()
    });
    let view_array = tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_array_layer: 0,
        array_layer_count: Some(1),
        ..Default::default()
    });
    (view_2d, view_array)
}

fn uniform_buffer(device: &Device, label: &str, size: u64) -> Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: U::UNIFORM | U::COPY_DST,
        mapped_at_creation: false,
    })
}

pub(crate) struct Offscreen {
    blur_pipeline: RenderPipeline,
    portrait_bg_pipeline: RenderPipeline,
    portrait_bg_layout: wgpu::BindGroupLayout,
    linear_sampler: wgpu::Sampler,
    portrait_bg_uniforms: Vec<Buffer>,
    portrait_bg_binds: Vec<Option<(PageId, BindGroup)>>,
    params_table: Buffer,
    blur_src_2d: TextureView,
    blur_tmp_2d: TextureView,
    blur_out_2d: TextureView,
    blur_h_src_bind: BindGroup,
    blur_h_out_bind: BindGroup,
    blur_v_bind: BindGroup,
    portrait_frames: Vec<Buffer>,
    portrait_scenes: Vec<BindGroup>,
    portrait_terrain_scenes: Vec<BindGroup>,
    portrait_visible: Buffer,
    portrait_hdr: TextureView,
    portrait_selection: TextureView,
    portrait_depth: TextureView,
    portrait_out_2d: TextureView,
    portrait_blit_bind: BindGroup,
    particle_frames: Vec<Buffer>,
    particle_pools: Vec<OffscreenParticlePool>,
    particle_hdr: TextureView,
    particle_selection: TextureView,
    particle_depth: TextureView,
    particle_out_2d: TextureView,
    particle_blit_bind: BindGroup,
    visible_scratch: Vec<[u32; 2]>,
    draws_scratch: Vec<(usize, u32, u32)>,
    params_scratch: Vec<GpuBlurParams>,
}

pub(crate) struct DynamicViews {
    pub blur: TextureView,
    pub portrait: TextureView,
    pub particle: TextureView,
}

pub(crate) struct ScenePanelContext<'a> {
    pub device: &'a Device,
    pub state: &'a State,
    pub resident: &'a Resident,
    pub surface: &'a SurfacePass,
    pub offscreen_lighting: &'a BindGroup,
    pub offscreen_terrain_lighting: &'a BindGroup,
    pub time_secs: f32,
}

pub(crate) struct ParticleSceneContext<'a> {
    pub device: &'a Device,
    pub queue: &'a Queue,
    pub pipelines: &'a ParticlePipelines,
    pub fog_view: &'a TextureView,
    pub page_views: &'a [TextureView],
    pub time_secs: f32,
    pub max_additional_bytes: u64,
}

pub(crate) fn create_portrait_bg_pipeline(
    device: &Device,
    module: &wgpu::ShaderModule,
    bg_layout: &wgpu::BindGroupLayout,
) -> RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("offscreen-portrait-bg"),
        layout: Some(&pipeline::layout(device, &[Some(bg_layout)])),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("bg_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("bg_fragment"),
            compilation_options: Default::default(),
            targets: &[
                Some(wgpu::ColorTargetState {
                    format: HDR,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                }),
                Some(wgpu::ColorTargetState {
                    format: TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                }),
            ],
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

pub(crate) fn create_blur_pipeline(
    device: &Device,
    module: &wgpu::ShaderModule,
    blur_layout: &wgpu::BindGroupLayout,
) -> RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("offscreen-blur"),
        layout: Some(&pipeline::layout(device, &[Some(blur_layout)])),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("blur_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("blur_fragment"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: TextureFormat::Rgba8UnormSrgb,
                blend: None,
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

impl Offscreen {
    /// Rebind scene-panel `Surface0`/`Terrain0` groups after `Resident` grows `slots`, `bones`, or `parameters`.
    pub fn rebind_scene(
        &mut self,
        rd: &RenderDevice,
        slots: &Buffer,
        bones: &Buffer,
        parameters: &Buffer,
        surface: &SurfacePass,
    ) {
        let device = rd.device();
        self.portrait_scenes.clear();
        self.portrait_terrain_scenes.clear();
        for frame_buf in &self.portrait_frames {
            self.portrait_scenes.push(
                Surface0 {
                    frame: frame_buf,
                    slots,
                    bones,
                    materials: parameters,
                    point_lights: &rd.empty_point_lights,
                    repeat_sampler: &surface.repeat_sampler,
                }
                .bind(device, &surface.scene_layout),
            );
            self.portrait_terrain_scenes.push(
                Terrain0 {
                    frame: frame_buf,
                    slots,
                    bones,
                    materials: parameters,
                    point_lights: &rd.empty_point_lights,
                    repeat_sampler: &surface.repeat_sampler,
                }
                .bind(device, &surface.terrain_scene_layout),
            );
        }
    }

    pub fn new(
        rd: &RenderDevice,
        slots: &Buffer,
        bones: &Buffer,
        parameters: &Buffer,
        surface: &SurfacePass,
    ) -> (Self, DynamicViews) {
        let device = rd.device();
        let blur_layout = &rd.blur_layout;
        let blur_pipeline = rd.blur_pipeline.clone();
        let portrait_bg_pipeline = rd.portrait_bg_pipeline.clone();
        let portrait_bg_layout = rd.portrait_bg_layout.clone();
        let linear_sampler = &rd.clamp_sampler;
        let portrait_bg_uniforms: Vec<Buffer> = (0..MAX_SCENE_PANELS)
            .map(|_| uniform_buffer(device, "portrait-bg", size_of::<GpuPortraitBg>() as u64))
            .collect();
        let params_table = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("offscreen-blur-params"),
            size: (MAX_BLUR_PARAM_SLOTS * size_of::<GpuBlurParams>()) as u64,
            usage: U::STORAGE | U::COPY_DST,
            mapped_at_creation: false,
        });

        let (blur_src_2d, _) = create_overlay_target(device, "offscreen-blur-src", BLUR_ATLAS_SIZE);
        let (blur_tmp_2d, _) = create_overlay_target(device, "offscreen-blur-tmp", BLUR_ATLAS_SIZE);
        let (blur_out_2d, blur_out_array) =
            create_overlay_target(device, "offscreen-blur-out", BLUR_ATLAS_SIZE);
        let blur_h_src_bind = Blur0 {
            params_table: &params_table,
            source_tex: &blur_src_2d,
            linear_sampler,
        }
        .bind(device, blur_layout);
        let blur_h_out_bind = Blur0 {
            params_table: &params_table,
            source_tex: &blur_out_2d,
            linear_sampler,
        }
        .bind(device, blur_layout);
        let blur_v_bind = Blur0 {
            params_table: &params_table,
            source_tex: &blur_tmp_2d,
            linear_sampler,
        }
        .bind(device, blur_layout);

        let sampled = Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING;
        let mut portrait_frames = Vec::with_capacity(MAX_SCENE_PANELS);
        let mut portrait_scenes = Vec::with_capacity(MAX_SCENE_PANELS);
        let mut portrait_terrain_scenes = Vec::with_capacity(MAX_SCENE_PANELS);
        for _ in 0..MAX_SCENE_PANELS {
            let frame_buf = uniform_buffer(device, "portrait-view", size_of::<GpuFrame>() as u64);
            let scene_bind = Surface0 {
                frame: &frame_buf,
                slots,
                bones,
                materials: parameters,
                point_lights: &rd.empty_point_lights,
                repeat_sampler: &surface.repeat_sampler,
            }
            .bind(device, &surface.scene_layout);
            let terrain_bind = Terrain0 {
                frame: &frame_buf,
                slots,
                bones,
                materials: parameters,
                point_lights: &rd.empty_point_lights,
                repeat_sampler: &surface.repeat_sampler,
            }
            .bind(device, &surface.terrain_scene_layout);
            portrait_frames.push(frame_buf);
            portrait_scenes.push(scene_bind);
            portrait_terrain_scenes.push(terrain_bind);
        }
        let portrait_visible = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("portrait-visible"),
            size: (MAX_PORTRAIT_VISIBLE * 8) as u64,
            usage: U::VERTEX | U::COPY_DST,
            mapped_at_creation: false,
        });
        let portrait_hdr = texture::texture(
            device,
            "portrait-hdr",
            SCENE_CELL_SCRATCH_SIZE,
            HDR,
            sampled,
        )
        .create_view(&Default::default());
        let portrait_selection = texture::texture(
            device,
            "portrait-selection",
            SCENE_CELL_SCRATCH_SIZE,
            TextureFormat::Rgba8Unorm,
            Usage::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let portrait_depth = texture::texture(
            device,
            "portrait-depth",
            SCENE_CELL_SCRATCH_SIZE,
            DEPTH,
            Usage::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let (portrait_out_2d, portrait_out_array) =
            create_overlay_target(device, "offscreen-portrait-out", SCENE_PANEL_ATLAS_SIZE);
        let portrait_blit_bind = Blur0 {
            params_table: &params_table,
            source_tex: &portrait_hdr,
            linear_sampler,
        }
        .bind(device, blur_layout);

        let particle_frames: Vec<Buffer> = (0..MAX_PARTICLE_SCENES)
            .map(|_| uniform_buffer(device, "ui-particle-view", size_of::<GpuFrame>() as u64))
            .collect();
        let particle_hdr = texture::texture(
            device,
            "ui-particle-hdr",
            SCENE_CELL_SCRATCH_SIZE,
            HDR,
            sampled,
        )
        .create_view(&Default::default());
        let particle_selection = texture::texture(
            device,
            "ui-particle-selection",
            SCENE_CELL_SCRATCH_SIZE,
            TextureFormat::Rgba8Unorm,
            Usage::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let particle_depth = texture::texture(
            device,
            "ui-particle-depth",
            SCENE_CELL_SCRATCH_SIZE,
            DEPTH,
            Usage::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let (particle_out_2d, particle_out_array) =
            create_overlay_target(device, "offscreen-particle-out", SCENE_PANEL_ATLAS_SIZE);
        let particle_blit_bind = Blur0 {
            params_table: &params_table,
            source_tex: &particle_hdr,
            linear_sampler,
        }
        .bind(device, blur_layout);

        let offscreen = Self {
            blur_pipeline,
            portrait_bg_pipeline,
            portrait_bg_layout,
            linear_sampler: linear_sampler.clone(),
            portrait_bg_uniforms,
            portrait_bg_binds: (0..MAX_SCENE_PANELS).map(|_| None).collect(),
            params_table,
            blur_src_2d,
            blur_tmp_2d,
            blur_out_2d,
            blur_h_src_bind,
            blur_h_out_bind,
            blur_v_bind,
            portrait_frames,
            portrait_scenes,
            portrait_terrain_scenes,
            portrait_visible,
            portrait_hdr,
            portrait_selection,
            portrait_depth,
            portrait_out_2d,
            portrait_blit_bind,
            particle_frames,
            particle_pools: (0..MAX_PARTICLE_SCENES)
                .map(|_| OffscreenParticlePool::default())
                .collect(),
            particle_hdr,
            particle_selection,
            particle_depth,
            particle_out_2d,
            particle_blit_bind,
            visible_scratch: Vec::with_capacity(MAX_PORTRAIT_VISIBLE_PER_PANEL),
            draws_scratch: Vec::with_capacity(64),
            params_scratch: Vec::with_capacity(MAX_BLUR_PARAM_SLOTS),
        };
        let views = DynamicViews {
            blur: blur_out_array,
            portrait: portrait_out_array,
            particle: particle_out_array,
        };
        (offscreen, views)
    }

    #[cfg(feature = "snapshot")]
    pub fn clear_for_capture(&mut self, encoder: &mut CommandEncoder) {
        encoder.clear_buffer(&self.params_table, 0, None);
        encoder.clear_buffer(&self.portrait_visible, 0, None);
        Self::clear_target(encoder, "offscreen-blur-reset", &self.blur_out_2d);
        Self::clear_target(encoder, "offscreen-portrait-reset", &self.portrait_out_2d);
        Self::clear_target(encoder, "offscreen-particle-reset", &self.particle_out_2d);
        for pool in &mut self.particle_pools {
            pool.clear_active();
        }
    }

    fn blit_region_slot(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        bind: &BindGroup,
        blit: RegionBlit,
    ) -> u32 {
        let load = if blit.clear_first {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        } else {
            wgpu::LoadOp::Load
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(blit.label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        let [rx, ry, rw, rh] = blit.atlas_rect;
        pass.set_viewport(rx as f32, ry as f32, rw as f32, rh as f32, 0.0, 1.0);
        pass.set_scissor_rect(rx, ry, rw, rh);
        pass.set_pipeline(&self.blur_pipeline);
        pass.set_bind_group(0, bind, &[]);
        let v0 = blit.slot * 3;
        pass.draw(v0..v0 + 3, 0..1);
        1
    }

    fn clear_target(encoder: &mut CommandEncoder, label: &'static str, target: &TextureView) {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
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
    }

    pub fn execute_blur(
        &mut self,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        paint: &mut Paint,
        blur: &OffscreenBlur,
    ) -> (u32, u64) {
        if blur.regions.is_empty() || blur.quads.is_empty() {
            Self::clear_target(encoder, "offscreen-blur-clear", &self.blur_out_2d);
            return (0, 0);
        }
        let (mut draws, mut uploaded) =
            paint.draw_blur_source(queue, encoder, &self.blur_src_2d, blur);
        let [atlas_w, atlas_h] = BLUR_ATLAS_SIZE;
        let inv_w = 1.0 / atlas_w as f32;
        let inv_h = 1.0 / atlas_h as f32;
        let max_passes = blur
            .regions
            .iter()
            .map(|r| r.passes.clamp(1, 4))
            .max()
            .unwrap_or(1);

        self.params_scratch.clear();
        let mut schedule: Vec<(u8, bool, u32, [u32; 4])> = Vec::new();
        for pass_idx in 0..max_passes {
            for region in blur.regions.iter().take(MAX_BLUR_REGIONS) {
                let total_passes = region.passes.clamp(1, 4);
                if pass_idx >= total_passes {
                    continue;
                }
                let [rx, ry, rw, rh] = region.atlas_rect;
                if rw == 0 || rh == 0 || rx + rw > atlas_w || ry + rh > atlas_h {
                    continue;
                }
                let uv_bounds = [
                    (rx as f32 + 0.5) * inv_w,
                    (ry as f32 + 0.5) * inv_h,
                    ((rx + rw) as f32 - 0.5) * inv_w,
                    ((ry + rh) as f32 - 0.5) * inv_h,
                ];
                let slot_h = BLUR_PARAM_BASE as u32 + self.params_scratch.len() as u32;
                if slot_h as usize + 1 >= MAX_BLUR_PARAM_SLOTS {
                    break;
                }
                self.params_scratch.push(GpuBlurParams {
                    direction_radius: [inv_w, 0.0, region.sigma_texels[0].clamp(0.0, 16.0), 0.0],
                    uv_bounds,
                    exposure_flags: [1.0, 1.0, 0.0, 0.0],
                });
                let slot_v = BLUR_PARAM_BASE as u32 + self.params_scratch.len() as u32;
                let final_pass = pass_idx + 1 == total_passes;
                self.params_scratch.push(GpuBlurParams {
                    direction_radius: [0.0, inv_h, region.sigma_texels[1].clamp(0.0, 16.0), 0.0],
                    uv_bounds,
                    exposure_flags: [1.0, 1.0, 0.0, if final_pass { 1.0 } else { 0.0 }],
                });
                schedule.push((pass_idx, false, slot_h, region.atlas_rect));
                schedule.push((pass_idx, true, slot_v, region.atlas_rect));
            }
        }
        if self.params_scratch.is_empty() {
            Self::clear_target(encoder, "offscreen-blur-clear", &self.blur_out_2d);
            return (draws, uploaded);
        }
        let params_bytes = bytemuck::cast_slice(&self.params_scratch);
        queue.write_buffer(
            &self.params_table,
            (BLUR_PARAM_BASE * size_of::<GpuBlurParams>()) as u64,
            params_bytes,
        );
        uploaded += params_bytes.len() as u64;

        for pass_idx in 0..max_passes {
            let load = if pass_idx == 0 {
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
            } else {
                wgpu::LoadOp::Load
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("offscreen-blur-h"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.blur_tmp_2d,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.blur_pipeline);
                let bind = if pass_idx == 0 {
                    &self.blur_h_src_bind
                } else {
                    &self.blur_h_out_bind
                };
                pass.set_bind_group(0, bind, &[]);
                for &(p, is_v, slot, [rx, ry, rw, rh]) in &schedule {
                    if p == pass_idx && !is_v {
                        pass.set_scissor_rect(rx, ry, rw, rh);
                        let v0 = slot * 3;
                        pass.draw(v0..v0 + 3, 0..1);
                        draws += 1;
                    }
                }
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("offscreen-blur-v"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.blur_out_2d,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.blur_pipeline);
                pass.set_bind_group(0, &self.blur_v_bind, &[]);
                for &(p, is_v, slot, [rx, ry, rw, rh]) in &schedule {
                    if p == pass_idx && is_v {
                        pass.set_scissor_rect(rx, ry, rw, rh);
                        let v0 = slot * 3;
                        pass.draw(v0..v0 + 3, 0..1);
                        draws += 1;
                    }
                }
            }
        }
        (draws, uploaded)
    }

    pub fn execute_scene_panels(
        &mut self,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        panels: &[OffscreenScenePanel],
        backgrounds: &[Option<OffscreenPortraitBg>],
        ctx: &ScenePanelContext<'_>,
    ) -> Result<(u32, u64), Error> {
        let [atlas_w, atlas_h] = SCENE_PANEL_ATLAS_SIZE;
        let [scratch_w, scratch_h] = SCENE_CELL_SCRATCH_SIZE;
        self.visible_scratch.clear();
        self.draws_scratch.clear();
        let mut scheduled: Vec<(usize, [u32; 4], std::ops::Range<usize>)> =
            Vec::with_capacity(panels.len().min(MAX_SCENE_PANELS));
        let mut blit_params: Vec<GpuBlurParams> =
            Vec::with_capacity(panels.len().min(MAX_SCENE_PANELS));
        let mut uploaded = 0u64;

        for (idx, panel) in panels.iter().take(MAX_SCENE_PANELS).enumerate() {
            let [rx, ry, rw, rh] = panel.atlas_rect;
            if rw == 0
                || rh == 0
                || rw > scratch_w
                || rh > scratch_h
                || rx.saturating_add(rw) > atlas_w
                || ry.saturating_add(rh) > atlas_h
            {
                continue;
            }
            let mut frame = cull::view_uniform(panel.view, [rw, rh], false)?;
            frame.time[0] = ctx.time_secs;
            queue.write_buffer(&self.portrait_frames[idx], 0, bytemuck::bytes_of(&frame));
            uploaded += size_of::<GpuFrame>() as u64;

            let draw_start = self.draws_scratch.len();
            let mut slot_indices = Vec::with_capacity(panel.instances.len());
            for &id in &panel.instances {
                if let Some(slot_idx) = ctx.state.slot_index(id) {
                    slot_indices.push(slot_idx);
                }
            }
            let mut panel_vis = 0usize;
            for (i, bucket) in ctx
                .resident
                .buckets
                .iter()
                .enumerate()
                .skip(ctx.resident.shadows)
            {
                if ctx.resident.materials.materials[bucket.material as usize].surface
                    == Surface::Water
                    || bucket.near_squared != 0
                {
                    continue;
                }
                let bucket_end = bucket.first + bucket.count;
                let vis_start = self.visible_scratch.len() as u32;
                for &slot_idx in &slot_indices {
                    if slot_idx >= bucket.first && slot_idx < bucket_end {
                        if panel_vis >= MAX_PORTRAIT_VISIBLE_PER_PANEL
                            || self.visible_scratch.len() >= MAX_PORTRAIT_VISIBLE
                        {
                            break;
                        }
                        self.visible_scratch.push([slot_idx, bucket.material]);
                        panel_vis += 1;
                    }
                }
                for range in &panel.static_slot_ranges {
                    let lo = bucket.first.max(range.start);
                    let hi = bucket_end.min(range.end);
                    for slot_idx in lo..hi {
                        if panel_vis >= MAX_PORTRAIT_VISIBLE_PER_PANEL
                            || self.visible_scratch.len() >= MAX_PORTRAIT_VISIBLE
                        {
                            break;
                        }
                        self.visible_scratch.push([slot_idx, bucket.material]);
                        panel_vis += 1;
                    }
                }
                let count = self.visible_scratch.len() as u32 - vis_start;
                if count > 0 {
                    self.draws_scratch.push((i, vis_start, count));
                }
            }
            let draw_end = self.draws_scratch.len();
            let opaque_flag = if panel.clear_color[3] >= 0.99 {
                1.0
            } else {
                0.0
            };
            blit_params.push(GpuBlurParams {
                direction_radius: [0.0; 4],
                uv_bounds: [
                    0.0,
                    0.0,
                    rw as f32 / scratch_w as f32,
                    rh as f32 / scratch_h as f32,
                ],
                exposure_flags: [panel.view.exposure.max(0.0), 0.0, opaque_flag, 0.0],
            });
            scheduled.push((idx, panel.atlas_rect, draw_start..draw_end));
        }

        if scheduled.is_empty() {
            Self::clear_target(encoder, "offscreen-portrait-clear", &self.portrait_out_2d);
            return Ok((0, uploaded));
        }

        if !self.visible_scratch.is_empty() {
            let bytes = bytemuck::cast_slice(&self.visible_scratch);
            queue.write_buffer(&self.portrait_visible, 0, bytes);
            uploaded += bytes.len() as u64;
        }
        let blit_bytes = bytemuck::cast_slice(&blit_params);
        queue.write_buffer(
            &self.params_table,
            (SCENE_BLIT_BASE * size_of::<GpuBlurParams>()) as u64,
            blit_bytes,
        );
        uploaded += blit_bytes.len() as u64;

        let mut calls = 0u32;
        for (slot_i, &(panel_idx, atlas_rect, ref draw_range)) in scheduled.iter().enumerate() {
            let panel = &panels[panel_idx];
            let [_, _, rw, rh] = atlas_rect;
            let clear = wgpu::Color {
                r: f64::from(panel.clear_color[0]),
                g: f64::from(panel.clear_color[1]),
                b: f64::from(panel.clear_color[2]),
                a: f64::from(panel.clear_color[3]),
            };
            let has_bg = if let Some(bg) = backgrounds.get(panel_idx).copied().flatten() {
                let page_idx = bg.page.get() as usize;
                if let (Some(view), Some(meta)) = (
                    ctx.resident.page_views.get(page_idx),
                    ctx.resident.page_metas.get(page_idx),
                ) {
                    let uniform = GpuPortraitBg {
                        tint_tl: [bg.tints[0][0], bg.tints[0][1], bg.tints[0][2], 1.0],
                        tint_tr: [bg.tints[1][0], bg.tints[1][1], bg.tints[1][2], 1.0],
                        tint_br: [bg.tints[2][0], bg.tints[2][1], bg.tints[2][2], 1.0],
                        tint_bl: [bg.tints[3][0], bg.tints[3][1], bg.tints[3][2], 1.0],
                        flags: [
                            if bg.ycocg { 1.0 } else { 0.0 },
                            meta.display[0] as f32 / meta.size[0].max(1) as f32,
                            meta.display[1] as f32 / meta.size[1].max(1) as f32,
                            0.0,
                        ],
                    };
                    let bytes = bytemuck::bytes_of(&uniform);
                    queue.write_buffer(&self.portrait_bg_uniforms[panel_idx], 0, bytes);
                    uploaded += bytes.len() as u64;
                    let cached_matches = self.portrait_bg_binds[panel_idx]
                        .as_ref()
                        .is_some_and(|(page, _)| *page == bg.page);
                    if !cached_matches {
                        let bind = PortraitBg0 {
                            bg: &self.portrait_bg_uniforms[panel_idx],
                            bg_tex: view,
                            bg_sampler: &self.linear_sampler,
                        }
                        .bind(ctx.device, &self.portrait_bg_layout);
                        self.portrait_bg_binds[panel_idx] = Some((bg.page, bind));
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("offscreen-scene-panel"),
                    color_attachments: &[
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.portrait_hdr,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(clear),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.portrait_selection,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Discard,
                            },
                        }),
                    ],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.portrait_depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_viewport(0.0, 0.0, rw as f32, rh as f32, 0.0, 1.0);
                pass.set_scissor_rect(0, 0, rw, rh);
                if has_bg && let Some((_, bg_bind)) = &self.portrait_bg_binds[panel_idx] {
                    pass.set_pipeline(&self.portrait_bg_pipeline);
                    pass.set_bind_group(0, bg_bind, &[]);
                    pass.draw(0..3, 0..1);
                    calls += 1;
                }
                let mut active_terrain: Option<bool> = None;
                let mut active_chunk: Option<(VertexFamily, u16)> = None;
                let mut active_pipe = None;
                let mut active_mat = None;
                for &(bucket_idx, vis_off, inst_count) in &self.draws_scratch[draw_range.clone()] {
                    let entry = ctx.resident.entries[bucket_idx];
                    let bucket = ctx.resident.buckets[bucket_idx];
                    let draw = ctx.resident.draws[bucket_idx];
                    let is_terrain = ctx.resident.materials.materials[bucket.material as usize]
                        .surface
                        == Surface::MultiBlend;
                    if active_terrain != Some(is_terrain) {
                        if is_terrain {
                            pass.set_bind_group(0, &self.portrait_terrain_scenes[panel_idx], &[]);
                            pass.set_bind_group(2, ctx.offscreen_terrain_lighting, &[]);
                        } else {
                            pass.set_bind_group(0, &self.portrait_scenes[panel_idx], &[]);
                            pass.set_bind_group(2, ctx.offscreen_lighting, &[]);
                        }
                        active_terrain = Some(is_terrain);
                    }
                    let chunk_key = (entry.vertex_family, entry.chunk_index);
                    if active_chunk != Some(chunk_key) {
                        let (vb, ib) = ctx
                            .resident
                            .buffers_for(entry.vertex_family, entry.chunk_index);
                        pass.set_vertex_buffer(0, vb.slice(..));
                        pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                        active_chunk = Some(chunk_key);
                    }
                    let variant = ctx.surface.per_draw[bucket_idx];
                    if active_pipe != Some(variant) {
                        pass.set_pipeline(&ctx.surface.variants[variant]);
                        active_pipe = Some(variant);
                    }
                    if active_mat != Some(bucket.material) {
                        pass.set_bind_group(
                            1,
                            &ctx.resident.materials.bind_groups[bucket.material as usize],
                            &[],
                        );
                        active_mat = Some(bucket.material);
                    }
                    pass.set_vertex_buffer(
                        1,
                        self.portrait_visible.slice(u64::from(vis_off) * 8..),
                    );
                    pass.draw_indexed(
                        draw.first_index..draw.first_index + draw.index_count,
                        0,
                        0..inst_count,
                    );
                    calls += 1;
                }
            }
            calls += self.blit_region_slot(
                encoder,
                &self.portrait_out_2d,
                &self.portrait_blit_bind,
                RegionBlit {
                    label: "offscreen-portrait-blit",
                    slot: (SCENE_BLIT_BASE + slot_i) as u32,
                    atlas_rect,
                    clear_first: slot_i == 0,
                },
            );
        }
        Ok((calls, uploaded))
    }

    pub fn execute_particle_scenes(
        &mut self,
        encoder: &mut CommandEncoder,
        scenes: &[OffscreenParticleScene],
        batches: &[OffscreenParticleBatch],
        ctx: &ParticleSceneContext<'_>,
    ) -> Result<(u32, u64, u32, u64, u64), Error> {
        let [atlas_w, atlas_h] = SCENE_PANEL_ATLAS_SIZE;
        let [scratch_w, scratch_h] = SCENE_CELL_SCRATCH_SIZE;
        let mut scheduled: Vec<(usize, [u32; 4])> =
            Vec::with_capacity(scenes.len().min(MAX_PARTICLE_SCENES));
        let mut blit_params: Vec<GpuBlurParams> =
            Vec::with_capacity(scenes.len().min(MAX_PARTICLE_SCENES));
        let mut uploaded = 0u64;

        for (idx, scene) in scenes.iter().take(MAX_PARTICLE_SCENES).enumerate() {
            let [rx, ry, rw, rh] = scene.atlas_rect;
            if rw == 0
                || rh == 0
                || rw > scratch_w
                || rh > scratch_h
                || rx.saturating_add(rw) > atlas_w
                || ry.saturating_add(rh) > atlas_h
            {
                continue;
            }
            let mut frame = cull::view_uniform(scene.view, [rw, rh], false)?;
            frame.time[0] = ctx.time_secs;
            ctx.queue
                .write_buffer(&self.particle_frames[idx], 0, bytemuck::bytes_of(&frame));
            uploaded += size_of::<GpuFrame>() as u64;
            blit_params.push(GpuBlurParams {
                direction_radius: [0.0; 4],
                uv_bounds: [
                    0.0,
                    0.0,
                    rw as f32 / scratch_w as f32,
                    rh as f32 / scratch_h as f32,
                ],
                exposure_flags: [scene.view.exposure.max(0.0), 0.0, 0.0, 0.0],
            });
            scheduled.push((idx, scene.atlas_rect));
        }

        if scheduled.is_empty() {
            Self::clear_target(encoder, "offscreen-particle-clear", &self.particle_out_2d);
            return Ok((0, uploaded, 0, 0, 0));
        }

        let blit_bytes = bytemuck::cast_slice(&blit_params);
        ctx.queue.write_buffer(
            &self.params_table,
            (PARTICLE_BLIT_BASE * size_of::<GpuBlurParams>()) as u64,
            blit_bytes,
        );
        uploaded += blit_bytes.len() as u64;

        let mut calls = 0u32;
        let mut dispatches = 0u32;
        let mut added_pool_bytes = 0u64;
        let mut dropped_panels = 0u64;
        for (slot_i, &(scene_idx, atlas_rect)) in scheduled.iter().enumerate() {
            let scene = &scenes[scene_idx];
            let [_, _, rw, rh] = atlas_rect;
            let clear = wgpu::Color {
                r: f64::from(scene.clear_color[0]),
                g: f64::from(scene.clear_color[1]),
                b: f64::from(scene.clear_color[2]),
                a: f64::from(scene.clear_color[3]),
            };
            let pool = &mut self.particle_pools[scene_idx];
            if let Some(batch) = batches.get(scene_idx) {
                let remaining = ctx.max_additional_bytes.saturating_sub(added_pool_bytes);
                match ctx.pipelines.prepare_offscreen_pooled(
                    pool,
                    OffscreenParticleTarget {
                        device: ctx.device,
                        queue: ctx.queue,
                        frame: &self.particle_frames[scene_idx],
                        fog: ctx.fog_view,
                        page_views: ctx.page_views,
                    },
                    &batch.rows,
                    &batch.draws,
                    remaining,
                ) {
                    Ok((up, added)) => {
                        uploaded += up;
                        added_pool_bytes = added_pool_bytes.saturating_add(added);
                    }
                    Err(Error::Limit(_)) => {
                        pool.clear_active();
                        dropped_panels = dropped_panels.saturating_add(1);
                    }
                    Err(err) => return Err(err),
                }
            } else {
                pool.clear_active();
            }
            if pool.dispatch(ctx.pipelines, encoder) {
                dispatches += 1;
            }
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("offscreen-particle-scene"),
                    color_attachments: &[
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.particle_hdr,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(clear),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.particle_selection,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Discard,
                            },
                        }),
                    ],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.particle_depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_viewport(0.0, 0.0, rw as f32, rh as f32, 0.0, 1.0);
                pass.set_scissor_rect(0, 0, rw, rh);
                calls += pool.draw(ctx.pipelines, &mut pass);
            }
            calls += self.blit_region_slot(
                encoder,
                &self.particle_out_2d,
                &self.particle_blit_bind,
                RegionBlit {
                    label: "offscreen-particle-blit",
                    slot: (PARTICLE_BLIT_BASE + slot_i) as u32,
                    atlas_rect,
                    clear_first: slot_i == 0,
                },
            );
        }
        Ok((
            calls,
            uploaded,
            dispatches,
            added_pool_bytes,
            dropped_panels,
        ))
    }

    pub(crate) fn max_storage_binding_bytes(&self) -> u64 {
        self.particle_pools
            .iter()
            .map(OffscreenParticlePool::max_storage_binding_bytes)
            .fold(self.portrait_visible.size(), u64::max)
    }
}

struct RegionBlit {
    label: &'static str,
    slot: u32,
    atlas_rect: [u32; 4],
    clear_first: bool,
}
