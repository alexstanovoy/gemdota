//! Bounded deterministic offscreen GPU pre-passes feeding reserved dynamic
//! `OverlayPageId` slots (`BLUR`, `SCENE_PORTRAIT`, `SCENE_PARTICLE`) before
//! final Panorama overlay compositing.
use crate::{
    BlurPass, Error, InstanceId, View, cull,
    gpu::*,
    overlay::Paint,
    pipeline::{self, SurfacePass},
    state::State,
    texture::{self, DEPTH, HDR},
};
use gemdota2_draw::{BLUR_ATLAS_SIZE, MAX_BLUR_REGIONS};
use wgpu::{
    BindGroup, Buffer, BufferUsages as U, CommandEncoder, Device, Queue, RenderPipeline,
    TextureFormat, TextureUsages as Usage, TextureView,
};

pub(crate) const OFFSCREEN_SCENE_SIZE: [u32; 2] = [256, 256];
const MAX_PORTRAIT_VISIBLE: usize = 256;
// Slot 0 = portrait blit, slot 1 = particle blit, slots 2.. = per-region H+V blur passes.
const MAX_BLUR_PARAM_SLOTS: usize = 2 + MAX_BLUR_REGIONS * 4 * 2;

pub type OffscreenBlur = BlurPass;

#[derive(Clone, Debug)]
pub struct OffscreenScenePanel {
    pub view: View,
    pub instances: Vec<InstanceId>,
    pub clear_color: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct OffscreenParticleScene {
    pub view: View,
    pub clear_color: [f32; 4],
}

#[derive(Clone, Debug, Default)]
pub struct OffscreenPlan {
    pub blur: Option<OffscreenBlur>,
    pub scene_panel: Option<OffscreenScenePanel>,
    pub particle_scene: Option<OffscreenParticleScene>,
}

pub(crate) fn fixed_bytes() -> u64 {
    let scene_area = u64::from(OFFSCREEN_SCENE_SIZE[0]) * u64::from(OFFSCREEN_SCENE_SIZE[1]);
    let blur_area = u64::from(BLUR_ATLAS_SIZE[0]) * u64::from(BLUR_ATLAS_SIZE[1]);
    blur_area * 4 * 3
        + scene_area * 20 * 2
        + 2 * size_of::<GpuFrame>() as u64
        + (MAX_PORTRAIT_VISIBLE * 8) as u64
        + (MAX_BLUR_PARAM_SLOTS * size_of::<GpuBlurParams>()) as u64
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
    params_table: Buffer,
    blur_src_2d: TextureView,
    blur_tmp_2d: TextureView,
    blur_out_2d: TextureView,
    blur_h_src_bind: BindGroup,
    blur_h_out_bind: BindGroup,
    blur_v_bind: BindGroup,
    portrait_frame: Buffer,
    portrait_scene: BindGroup,
    portrait_visible: Buffer,
    portrait_hdr: TextureView,
    portrait_selection: TextureView,
    portrait_depth: TextureView,
    portrait_out_2d: TextureView,
    portrait_blit_bind: BindGroup,
    particle_frame: Buffer,
    particle_hdr: TextureView,
    particle_selection: TextureView,
    particle_depth: TextureView,
    particle_out_2d: TextureView,
    particle_blit_bind: BindGroup,
    visible_scratch: Vec<[u32; 2]>,
    draws_scratch: Vec<(usize, u32)>,
    params_scratch: Vec<GpuBlurParams>,
}

pub(crate) struct DynamicViews {
    pub blur: TextureView,
    pub portrait: TextureView,
    pub particle: TextureView,
}

pub(crate) struct ScenePanelContext<'a> {
    pub state: &'a State,
    pub vertices: &'a Buffer,
    pub indices: &'a Buffer,
    pub surface: &'a SurfacePass,
    pub buckets: &'a [GpuBucket],
    pub draws_table: &'a [GpuDraw],
    pub shadows: usize,
    pub water: Option<usize>,
}

impl Offscreen {
    pub fn new(
        device: &Device,
        slots: &Buffer,
        bones: &Buffer,
        parameters: &Buffer,
        surface: &SurfacePass,
    ) -> (Self, DynamicViews) {
        let blur_layout = Blur0::layout(device);
        let module = pipeline::shader(
            device,
            "offscreen-blur",
            include_str!(concat!(env!("OUT_DIR"), "/blur.wgsl")),
        );
        let blur_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("offscreen-blur"),
            layout: Some(&pipeline::layout(device, &[Some(&blur_layout)])),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("blur_vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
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
        });

        let linear_sampler = pipeline::sampler(device, false, false);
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
            linear_sampler: &linear_sampler,
        }
        .bind(device, &blur_layout);
        let blur_h_out_bind = Blur0 {
            params_table: &params_table,
            source_tex: &blur_out_2d,
            linear_sampler: &linear_sampler,
        }
        .bind(device, &blur_layout);
        let blur_v_bind = Blur0 {
            params_table: &params_table,
            source_tex: &blur_tmp_2d,
            linear_sampler: &linear_sampler,
        }
        .bind(device, &blur_layout);

        let sampled = Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING;
        let portrait_frame = uniform_buffer(device, "portrait-view", size_of::<GpuFrame>() as u64);
        let portrait_scene = Surface0 {
            frame: &portrait_frame,
            slots,
            bones,
            materials: parameters,
            repeat_sampler: &surface.repeat_sampler,
        }
        .bind(device, &surface.scene_layout);
        let portrait_visible = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("portrait-visible"),
            size: (MAX_PORTRAIT_VISIBLE * 8) as u64,
            usage: U::VERTEX | U::COPY_DST,
            mapped_at_creation: false,
        });
        let portrait_hdr =
            texture::texture(device, "portrait-hdr", OFFSCREEN_SCENE_SIZE, HDR, sampled)
                .create_view(&Default::default());
        let portrait_selection = texture::texture(
            device,
            "portrait-selection",
            OFFSCREEN_SCENE_SIZE,
            TextureFormat::Rgba8Unorm,
            Usage::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let portrait_depth = texture::texture(
            device,
            "portrait-depth",
            OFFSCREEN_SCENE_SIZE,
            DEPTH,
            Usage::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let (portrait_out_2d, portrait_out_array) =
            create_overlay_target(device, "offscreen-portrait-out", OFFSCREEN_SCENE_SIZE);
        let portrait_blit_bind = Blur0 {
            params_table: &params_table,
            source_tex: &portrait_hdr,
            linear_sampler: &linear_sampler,
        }
        .bind(device, &blur_layout);

        let particle_frame =
            uniform_buffer(device, "ui-particle-view", size_of::<GpuFrame>() as u64);
        let particle_hdr = texture::texture(
            device,
            "ui-particle-hdr",
            OFFSCREEN_SCENE_SIZE,
            HDR,
            sampled,
        )
        .create_view(&Default::default());
        let particle_selection = texture::texture(
            device,
            "ui-particle-selection",
            OFFSCREEN_SCENE_SIZE,
            TextureFormat::Rgba8Unorm,
            Usage::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let particle_depth = texture::texture(
            device,
            "ui-particle-depth",
            OFFSCREEN_SCENE_SIZE,
            DEPTH,
            Usage::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default());
        let (particle_out_2d, particle_out_array) =
            create_overlay_target(device, "offscreen-particle-out", OFFSCREEN_SCENE_SIZE);
        let particle_blit_bind = Blur0 {
            params_table: &params_table,
            source_tex: &particle_hdr,
            linear_sampler: &linear_sampler,
        }
        .bind(device, &blur_layout);

        let offscreen = Self {
            blur_pipeline,
            params_table,
            blur_src_2d,
            blur_tmp_2d,
            blur_out_2d,
            blur_h_src_bind,
            blur_h_out_bind,
            blur_v_bind,
            portrait_frame,
            portrait_scene,
            portrait_visible,
            portrait_hdr,
            portrait_selection,
            portrait_depth,
            portrait_out_2d,
            portrait_blit_bind,
            particle_frame,
            particle_hdr,
            particle_selection,
            particle_depth,
            particle_out_2d,
            particle_blit_bind,
            visible_scratch: Vec::with_capacity(64),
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

    fn run_fullscreen_slot(
        &self,
        encoder: &mut CommandEncoder,
        label: &'static str,
        target: &TextureView,
        bind: &BindGroup,
        slot: u32,
    ) -> u32 {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
        pass.set_pipeline(&self.blur_pipeline);
        pass.set_bind_group(0, bind, &[]);
        let v0 = slot * 3;
        pass.draw(v0..v0 + 3, 0..1);
        1
    }

    fn clear_blur_output(&self, encoder: &mut CommandEncoder) {
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("offscreen-blur-clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.blur_out_2d,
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
            self.clear_blur_output(encoder);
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
                let slot_h = 2 + self.params_scratch.len() as u32;
                if slot_h as usize + 1 >= MAX_BLUR_PARAM_SLOTS {
                    break;
                }
                self.params_scratch.push(GpuBlurParams {
                    direction_radius: [inv_w, 0.0, region.sigma_texels[0].clamp(0.0, 16.0), 0.0],
                    uv_bounds,
                    exposure_flags: [1.0, 1.0, 0.0, 0.0],
                });
                let slot_v = 2 + self.params_scratch.len() as u32;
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
            self.clear_blur_output(encoder);
            return (draws, uploaded);
        }
        let params_bytes = bytemuck::cast_slice(&self.params_scratch);
        queue.write_buffer(
            &self.params_table,
            (2 * size_of::<GpuBlurParams>()) as u64,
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

    pub fn execute_scene_panel(
        &mut self,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        panel: &OffscreenScenePanel,
        ctx: &ScenePanelContext<'_>,
    ) -> Result<(u32, u64), Error> {
        let frame = cull::view_uniform(panel.view, OFFSCREEN_SCENE_SIZE, false)?;
        queue.write_buffer(&self.portrait_frame, 0, bytemuck::bytes_of(&frame));
        let mut uploaded = size_of::<GpuFrame>() as u64;

        self.visible_scratch.clear();
        self.draws_scratch.clear();
        let mut slot_indices = Vec::with_capacity(panel.instances.len());
        for &id in &panel.instances {
            if let Some(slot_idx) = ctx.state.slot_index(id) {
                slot_indices.push(slot_idx);
            }
        }
        for (i, bucket) in ctx.buckets.iter().enumerate().skip(ctx.shadows) {
            if ctx.water == Some(i) || bucket.near_squared != 0 {
                continue;
            }
            for &slot_idx in &slot_indices {
                if slot_idx >= bucket.first && slot_idx < bucket.first + bucket.count {
                    if self.visible_scratch.len() >= MAX_PORTRAIT_VISIBLE {
                        break;
                    }
                    let offset = self.visible_scratch.len() as u32;
                    self.visible_scratch.push([slot_idx, bucket.material]);
                    self.draws_scratch.push((i, offset));
                }
            }
        }
        if !self.visible_scratch.is_empty() {
            let bytes = bytemuck::cast_slice(&self.visible_scratch);
            queue.write_buffer(&self.portrait_visible, 0, bytes);
            uploaded += bytes.len() as u64;
        }

        let clear = wgpu::Color {
            r: f64::from(panel.clear_color[0]),
            g: f64::from(panel.clear_color[1]),
            b: f64::from(panel.clear_color[2]),
            a: f64::from(panel.clear_color[3]),
        };
        let mut calls = 0u32;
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
            pass.set_vertex_buffer(0, ctx.vertices.slice(..));
            pass.set_index_buffer(ctx.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_bind_group(0, &self.portrait_scene, &[]);
            pass.set_bind_group(2, &ctx.surface.lighting, &[]);
            let mut active_pipe = None;
            let mut active_mat = None;
            for &(bucket_idx, vis_off) in &self.draws_scratch {
                let bucket = ctx.buckets[bucket_idx];
                let draw = ctx.draws_table[bucket_idx];
                let variant = ctx.surface.per_draw[bucket_idx];
                if active_pipe != Some(variant) {
                    pass.set_pipeline(&ctx.surface.variants[variant]);
                    active_pipe = Some(variant);
                }
                if active_mat != Some(bucket.material) {
                    pass.set_bind_group(1, &ctx.surface.pages[bucket.material as usize], &[]);
                    active_mat = Some(bucket.material);
                }
                pass.set_vertex_buffer(1, self.portrait_visible.slice(u64::from(vis_off) * 8..));
                pass.draw_indexed(
                    draw.first_index..draw.first_index + draw.index_count,
                    0,
                    0..1,
                );
                calls += 1;
            }
        }
        let blit = GpuBlurParams {
            direction_radius: [0.0; 4],
            uv_bounds: [0.0, 0.0, 1.0, 1.0],
            exposure_flags: [panel.view.exposure.max(0.0), 0.0, 1.0, 0.0],
        };
        queue.write_buffer(&self.params_table, 0, bytemuck::bytes_of(&blit));
        uploaded += size_of::<GpuBlurParams>() as u64;
        calls += self.run_fullscreen_slot(
            encoder,
            "offscreen-portrait-blit",
            &self.portrait_out_2d,
            &self.portrait_blit_bind,
            0,
        );
        Ok((calls, uploaded))
    }

    pub fn execute_particle_scene(
        &self,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        scene: &OffscreenParticleScene,
    ) -> Result<(u32, u64), Error> {
        let frame = cull::view_uniform(scene.view, OFFSCREEN_SCENE_SIZE, false)?;
        queue.write_buffer(&self.particle_frame, 0, bytemuck::bytes_of(&frame));
        let clear = wgpu::Color {
            r: f64::from(scene.clear_color[0]),
            g: f64::from(scene.clear_color[1]),
            b: f64::from(scene.clear_color[2]),
            a: f64::from(scene.clear_color[3]),
        };
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
        }
        let blit = GpuBlurParams {
            direction_radius: [0.0; 4],
            uv_bounds: [0.0, 0.0, 1.0, 1.0],
            exposure_flags: [scene.view.exposure.max(0.0), 0.0, 0.0, 0.0],
        };
        queue.write_buffer(
            &self.params_table,
            size_of::<GpuBlurParams>() as u64,
            bytemuck::bytes_of(&blit),
        );
        let calls = self.run_fullscreen_slot(
            encoder,
            "offscreen-particle-blit",
            &self.particle_out_2d,
            &self.particle_blit_bind,
            1,
        );
        Ok((
            calls,
            size_of::<GpuFrame>() as u64 + size_of::<GpuBlurParams>() as u64,
        ))
    }
}
