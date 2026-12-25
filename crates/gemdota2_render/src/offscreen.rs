//! Bounded deterministic offscreen GPU pre-passes feeding reserved dynamic
//! `OverlayPageId` slots (`BLUR`, `SCENE_PORTRAIT`, `SCENE_PARTICLE`) before
//! final Panorama overlay compositing.
use crate::{
    BlurPass, Error, InstanceId, PageId, ParticleRow, SpriteDraw, Surface, View, cull,
    device::RenderDevice,
    gpu::*,
    material::linear,
    overlay::Paint,
    particles::{ParticlePipelines, SpritePool, SpriteScene, WHOLE},
    pipeline::{self, SurfacePass},
    resident::Resident,
    state::State,
    status::StatusPicture,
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
const MAX_BLUR_PARAM_SLOTS: usize = BLUR_PARAM_BASE + MAX_BLUR_REGIONS * 2;

pub type OffscreenBlur = BlurPass;

/// The page of a texture of a backdrop. The first shows `uv * scale + offset` of it where the panel
/// has `uv`, and the second one where the first has `uv`.
#[derive(Clone, Copy, Debug)]
pub struct OffscreenBackdropLayer {
    pub page: PageId,
    pub ycocg: bool,
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

/// Cooked `PortraitBackgroundTexture` and its tints, `PortraitBackgroundColor1..4` as authored:
/// in sRGB, for the bottom left, top left, top right and bottom right corner.
#[derive(Clone, Copy, Debug)]
pub struct OffscreenPortraitBg {
    pub layer: OffscreenBackdropLayer,
    /// What the first is multiplied by.
    pub second: Option<OffscreenBackdropLayer>,
    pub tints: [[f32; 3]; 4],
    /// How many times as bright as its texture and its tints it is.
    pub intensity: f32,
}

impl OffscreenPortraitBg {
    /// Both pages, the first one twice if there is no second.
    fn pages(&self) -> [PageId; 2] {
        let second = self.second.as_ref().unwrap_or(&self.layer);
        [self.layer.page, second.page]
    }

    /// `uv_max` tells how much of each of [`Self::pages`] its texture fills.
    fn uniform(&self, uv_max: [[f32; 2]; 2], exposure: f32) -> GpuPortraitBg {
        let place = |layer: OffscreenBackdropLayer| {
            let ([scale_u, scale_v], [u, v]) = (layer.scale, layer.offset);
            [scale_u, scale_v, u, v]
        };
        let light = |tint: [f32; 3]| {
            let [r, g, b] = tint.map(linear);
            [r, g, b, 1.0]
        };
        let [bottom_left, top_left, top_right, bottom_right] = self.tints.map(light);
        GpuPortraitBg {
            tint_tl: top_left,
            tint_tr: top_right,
            tint_br: bottom_right,
            tint_bl: bottom_left,
            flags: [
                f32::from(u8::from(self.layer.ycocg)),
                uv_max[0][0],
                uv_max[0][1],
                exposure / self.intensity.max(1e-6),
            ],
            second: [
                f32::from(u8::from(self.second.is_some_and(|layer| layer.ycocg))),
                uv_max[1][0],
                uv_max[1][1],
                f32::from(u8::from(self.second.is_some())),
            ],
            first_uv: place(self.layer),
            second_uv: self.second.map_or([0.0; 4], place),
        }
    }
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
    /// Whether the hard steps along the edges of its bodies are smoothed.
    pub smooth_edges: bool,
    /// What plays on its bodies.
    pub effect: OffscreenParticleBatch,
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
    /// Size of the atlas of the scene panels, the usual one if none is given.
    pub scene_atlas_size: Option<[u32; 2]>,
    pub scene_panels: Vec<OffscreenScenePanel>,
    pub particle_scenes: Vec<OffscreenParticleScene>,
}

fn area([width, height]: [u32; 2]) -> u64 {
    u64::from(width) * u64::from(height)
}

/// What the scene panels are drawn into: scratch targets as large as the largest of them, shared
/// with the particle scenes, and the atlas they are copied to.
struct SceneTargets {
    scratch_size: [u32; 2],
    atlas_size: [u32; 2],
    hdr: TextureView,
    selection: TextureView,
    bloom: TextureView,
    depth: TextureView,
    blit_bind: BindGroup,
    atlas: TextureView,
}

impl SceneTargets {
    /// Also returns the atlas as the overlay samples it.
    fn new(
        rd: &RenderDevice,
        params_table: &Buffer,
        scratch_size: [u32; 2],
        atlas_size: [u32; 2],
    ) -> (Self, TextureView) {
        let device = rd.device();
        let scratch = |label, format, usage| {
            texture::texture(device, label, scratch_size, format, usage)
                .create_view(&Default::default())
        };
        let drawn = Usage::RENDER_ATTACHMENT;
        let hdr = scratch("offscreen-scratch-hdr", HDR, drawn | Usage::TEXTURE_BINDING);
        let (atlas, sampled_atlas) =
            create_overlay_target(device, "offscreen-portrait-out", atlas_size);
        let targets = Self {
            scratch_size,
            atlas_size,
            selection: scratch(
                "offscreen-scratch-selection",
                TextureFormat::Rgba8Unorm,
                drawn,
            ),
            bloom: scratch("offscreen-scratch-bloom", HDR, drawn),
            depth: scratch(
                "offscreen-scratch-depth",
                DEPTH,
                drawn | Usage::TEXTURE_BINDING,
            ),
            blit_bind: Blur0 {
                params_table,
                source_tex: &hdr,
                linear_sampler: &rd.clamp_sampler,
            }
            .bind(device, &rd.blur_layout),
            hdr,
            atlas,
        };
        (targets, sampled_atlas)
    }

    /// Goes on with the scratch targets as they are, whose depth can be read meanwhile.
    fn over_bodies<'a>(&self, encoder: &'a mut CommandEncoder) -> wgpu::RenderPass<'a> {
        let targets = [&self.hdr, &self.selection, &self.bloom].map(|view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })
        });
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("offscreen-scene-panel-effects"),
            color_attachments: &targets,
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: None,
                stencil_ops: None,
            }),
            ..Default::default()
        })
    }

    fn bytes(scratch_size: [u32; 2], atlas_size: [u32; 2]) -> u64 {
        // hdr (Rgba16Float 8B) + selection (Rgba8Unorm 4B) + bloom (Rgba16Float 8B) + depth
        // (Depth32Float 4B), and an Rgba8UnormSrgb atlas.
        area(scratch_size) * 24 + area(atlas_size) * 4
    }
}

/// The atlas that blurred layers are drawn in, one to blur it across, and one to blur it down.
struct BlurTargets {
    size: [u32; 2],
    source: TextureView,
    across: TextureView,
    out: TextureView,
    source_bind: BindGroup,
    across_bind: BindGroup,
}

impl BlurTargets {
    /// Also returns the blurred atlas as the overlay samples it.
    fn new(rd: &RenderDevice, params_table: &Buffer, size: [u32; 2]) -> (Self, TextureView) {
        let target = |label| create_overlay_target(rd.device(), label, size);
        let bind = |source_tex: &TextureView| {
            Blur0 {
                params_table,
                source_tex,
                linear_sampler: &rd.clamp_sampler,
            }
            .bind(rd.device(), &rd.blur_layout)
        };
        let (source, _) = target("offscreen-blur-src");
        let (across, _) = target("offscreen-blur-tmp");
        let (out, sampled_out) = target("offscreen-blur-out");
        let targets = Self {
            size,
            source_bind: bind(&source),
            across_bind: bind(&across),
            source,
            across,
            out,
        };
        (targets, sampled_out)
    }

    fn bytes(size: [u32; 2]) -> u64 {
        area(size) * 4 * 3
    }
}

pub(crate) fn fixed_bytes() -> u64 {
    BlurTargets::bytes(BLUR_ATLAS_SIZE)
        + SceneTargets::bytes(SCENE_CELL_SCRATCH_SIZE, SCENE_PANEL_ATLAS_SIZE)
        // The atlas of the particle scenes.
        + area(SCENE_PANEL_ATLAS_SIZE) * 4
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
    render_device: RenderDevice,
    portrait_bg_layout: wgpu::BindGroupLayout,
    linear_sampler: wgpu::Sampler,
    portrait_bg_uniforms: Vec<Buffer>,
    /// By the pictures they show, for a page may have another by the next frame.
    portrait_bg_binds: Vec<Option<([TextureView; 2], BindGroup)>>,
    params_table: Buffer,
    blur: BlurTargets,
    portrait_frames: Vec<Buffer>,
    portrait_scenes: Vec<BindGroup>,
    portrait_terrain_scenes: Vec<BindGroup>,
    portrait_visible: Buffer,
    targets: SceneTargets,
    particle_frames: Vec<Buffer>,
    particle_pools: Vec<SpritePool>,
    /// Of what plays on the bodies of the scene panels.
    effect_pools: Vec<SpritePool>,
    particle_out_2d: TextureView,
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
    /// None where nothing plays on any body.
    pub effects: Option<ParticleSceneContext<'a>>,
}

/// What the effects of a pass took.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EffectCost {
    pub dispatches: u32,
    pub uploaded: u64,
    /// By how much their pools have grown.
    pub added_bytes: u64,
    /// How many of them found no room.
    pub dropped: u64,
}

impl EffectCost {
    /// Fills `pool` with an effect seen as `frame` says, or leaves it empty if there is no room.
    /// `depth` is that of what may stand before it.
    fn stage(
        &mut self,
        pool: &mut SpritePool,
        (frame, depth): (&Buffer, Option<&TextureView>),
        batch: Option<&OffscreenParticleBatch>,
        encoder: &mut CommandEncoder,
        ctx: &ParticleSceneContext<'_>,
    ) -> Result<(), Error> {
        if let Some(batch) = batch {
            let scene = SpriteScene {
                device: ctx.device,
                queue: ctx.queue,
                frame,
                fog: ctx.fog_view,
                depth,
                scene: None,
                behind: None,
                resident: ctx.resident,
            };
            let room = ctx.max_additional_bytes.saturating_sub(self.added_bytes);
            let staged =
                ctx.pipelines
                    .prepare_offscreen(pool, &scene, &batch.rows, &batch.draws, room);
            match staged {
                Ok((uploaded, added)) => {
                    self.uploaded += uploaded;
                    self.added_bytes = self.added_bytes.saturating_add(added);
                }
                Err(Error::Limit(_)) => {
                    pool.rest();
                    self.dropped = self.dropped.saturating_add(1);
                }
                Err(err) => return Err(err),
            }
        } else {
            pool.rest();
        }
        let moved = pool.dispatch(ctx.pipelines, ctx.queue, encoder, WHOLE, None);
        self.dispatches += u32::from(moved) + u32::from(pool.gauge(ctx.pipelines, encoder));
        Ok(())
    }
}

pub(crate) struct ParticleSceneContext<'a> {
    pub device: &'a Device,
    pub queue: &'a Queue,
    pub pipelines: &'a ParticlePipelines,
    pub fog_view: &'a TextureView,
    pub resident: &'a Resident,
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
                Some(wgpu::ColorTargetState {
                    format: HDR,
                    blend: None,
                    write_mask: wgpu::ColorWrites::empty(),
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
                    status_looks: &surface.status.looks,
                    status_warps: surface.status.view(StatusPicture::Warp),
                    status_details: surface.status.view(StatusPicture::Detail),
                }
                .bind(device, &surface.scene_layout),
            );
            self.portrait_terrain_scenes.push(
                Terrain0 {
                    frame: frame_buf,
                    slots,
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

        let (blur, blur_out_array) = BlurTargets::new(rd, &params_table, BLUR_ATLAS_SIZE);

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
                status_looks: &surface.status.looks,
                status_warps: surface.status.view(StatusPicture::Warp),
                status_details: surface.status.view(StatusPicture::Detail),
            }
            .bind(device, &surface.scene_layout);
            let terrain_bind = Terrain0 {
                frame: &frame_buf,
                slots,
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
        let (targets, portrait_out_array) = SceneTargets::new(
            rd,
            &params_table,
            SCENE_CELL_SCRATCH_SIZE,
            SCENE_PANEL_ATLAS_SIZE,
        );

        let particle_frames: Vec<Buffer> = (0..MAX_PARTICLE_SCENES)
            .map(|_| uniform_buffer(device, "ui-particle-view", size_of::<GpuFrame>() as u64))
            .collect();
        let (particle_out_2d, particle_out_array) =
            create_overlay_target(device, "offscreen-particle-out", SCENE_PANEL_ATLAS_SIZE);

        let offscreen = Self {
            render_device: rd.clone(),
            portrait_bg_layout,
            linear_sampler: linear_sampler.clone(),
            portrait_bg_uniforms,
            portrait_bg_binds: (0..MAX_SCENE_PANELS).map(|_| None).collect(),
            params_table,
            blur,
            portrait_frames,
            portrait_scenes,
            portrait_terrain_scenes,
            portrait_visible,
            targets,
            particle_frames,
            particle_pools: (0..MAX_PARTICLE_SCENES)
                .map(|_| SpritePool::default())
                .collect(),
            effect_pools: (0..MAX_SCENE_PANELS)
                .map(|_| SpritePool::default())
                .collect(),
            particle_out_2d,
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

    /// Give the scene panels of `plan` targets of their size, and the usual ones once none is
    /// large. Returns the new atlas for the overlay to sample, and how many bytes more or less
    /// are held.
    pub fn fit_scene_targets(&mut self, plan: &OffscreenPlan) -> Option<(TextureView, i64)> {
        let atlas_size = plan.scene_atlas_size.unwrap_or(SCENE_PANEL_ATLAS_SIZE);
        let cells = plan.scene_panels.iter().map(|panel| &panel.atlas_rect[2..]);
        let scratch_size = cells.fold(SCENE_CELL_SCRATCH_SIZE, |size, cell| {
            [size[0].max(cell[0]), size[1].max(cell[1])]
        });
        let held = (self.targets.scratch_size, self.targets.atlas_size);
        if held == (scratch_size, atlas_size) {
            return None;
        }
        let bytes = SceneTargets::bytes(scratch_size, atlas_size);
        let change = bytes as i64 - SceneTargets::bytes(held.0, held.1) as i64;
        let (targets, atlas) = SceneTargets::new(
            &self.render_device,
            &self.params_table,
            scratch_size,
            atlas_size,
        );
        self.targets = targets;
        Some((atlas, change))
    }

    /// Makes the blurred atlas as large as the plan needs it. Returns it with the change in bytes if
    /// it is another one.
    pub fn fit_blur_targets(&mut self, plan: &OffscreenPlan) -> Option<(TextureView, i64)> {
        let size = plan
            .blur
            .as_ref()
            .map_or(BLUR_ATLAS_SIZE, |blur| blur.atlas_size);
        if self.blur.size == size {
            return None;
        }
        let change = BlurTargets::bytes(size) as i64 - BlurTargets::bytes(self.blur.size) as i64;
        let (targets, atlas) = BlurTargets::new(&self.render_device, &self.params_table, size);
        self.blur = targets;
        Some((atlas, change))
    }

    #[cfg(feature = "snapshot")]
    pub fn clear_for_capture(&mut self, encoder: &mut CommandEncoder) {
        encoder.clear_buffer(&self.params_table, 0, None);
        encoder.clear_buffer(&self.portrait_visible, 0, None);
        Self::clear_target(encoder, "offscreen-blur-reset", &self.blur.out);
        Self::clear_target(encoder, "offscreen-portrait-reset", &self.targets.atlas);
        Self::clear_target(encoder, "offscreen-particle-reset", &self.particle_out_2d);
        for pool in self.particle_pools.iter_mut().chain(&mut self.effect_pools) {
            pool.rest();
            pool.forget_styles();
        }
    }

    /// How many sets of pages the pools of its particle scenes hold on to.
    #[cfg(feature = "snapshot")]
    pub(crate) fn held_sheets(&self) -> usize {
        let pools = self.particle_pools.iter().chain(&self.effect_pools);
        pools.map(crate::particles::SpritePool::held_sheets).sum()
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
        let blur_pipeline = self.render_device.blur_pipeline();
        pass.set_pipeline(&blur_pipeline);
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
        device: &wgpu::Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        paint: &mut Paint,
        blur: &OffscreenBlur,
    ) -> (u32, u64) {
        if blur.regions.is_empty() || blur.quads.is_empty() {
            Self::clear_target(encoder, "offscreen-blur-clear", &self.blur.out);
            return (0, 0);
        }
        let (mut draws, mut uploaded) =
            paint.draw_blur_source(device, queue, encoder, &self.blur.source, blur);
        let [atlas_w, atlas_h] = self.blur.size;
        let inv_w = 1.0 / atlas_w as f32;
        let inv_h = 1.0 / atlas_h as f32;

        self.params_scratch.clear();
        let mut rects = Vec::with_capacity(MAX_BLUR_REGIONS);
        for region in blur.regions.iter().take(MAX_BLUR_REGIONS) {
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
            let sigma = region.sigma_texels.clamp(0.0, 16.0);
            for direction in [[inv_w, 0.0], [0.0, inv_h]] {
                self.params_scratch.push(GpuBlurParams {
                    direction_radius: [direction[0], direction[1], sigma, 0.0],
                    uv_bounds,
                    exposure_flags: [1.0, 1.0, 0.0, 0.0],
                });
            }
            rects.push(region.atlas_rect);
        }
        if self.params_scratch.is_empty() {
            Self::clear_target(encoder, "offscreen-blur-clear", &self.blur.out);
            return (draws, uploaded);
        }
        let params_bytes = bytemuck::cast_slice(&self.params_scratch);
        queue.write_buffer(
            &self.params_table,
            (BLUR_PARAM_BASE * size_of::<GpuBlurParams>()) as u64,
            params_bytes,
        );
        uploaded += params_bytes.len() as u64;

        let ways = [
            (
                "offscreen-blur-h",
                &self.blur.source_bind,
                &self.blur.across,
            ),
            ("offscreen-blur-v", &self.blur.across_bind, &self.blur.out),
        ];
        for (way, (label, source, view)) in ways.into_iter().enumerate() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let blur_pipeline = self.render_device.blur_pipeline();
            pass.set_pipeline(&blur_pipeline);
            pass.set_bind_group(0, source, &[]);
            for (index, &[x, y, width, height]) in rects.iter().enumerate() {
                pass.set_scissor_rect(x, y, width, height);
                let first = 3 * (BLUR_PARAM_BASE + 2 * index + way) as u32;
                pass.draw(first..first + 3, 0..1);
                draws += 1;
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
    ) -> Result<(u32, EffectCost), Error> {
        let [atlas_w, atlas_h] = self.targets.atlas_size;
        let [scratch_w, scratch_h] = self.targets.scratch_size;
        self.visible_scratch.clear();
        self.draws_scratch.clear();
        let mut scheduled: Vec<(usize, [u32; 4], std::ops::Range<usize>)> =
            Vec::with_capacity(panels.len().min(MAX_SCENE_PANELS));
        let mut blit_params: Vec<GpuBlurParams> =
            Vec::with_capacity(panels.len().min(MAX_SCENE_PANELS));
        let mut cost = EffectCost::default();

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
            let mut frame = cull::view_uniform(panel.view, [rw, rh])?;
            frame.time[0] = ctx.time_secs;
            queue.write_buffer(&self.portrait_frames[idx], 0, bytemuck::bytes_of(&frame));
            cost.uploaded += size_of::<GpuFrame>() as u64;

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
                direction_radius: [
                    1.0 / scratch_w as f32,
                    1.0 / scratch_h as f32,
                    0.0,
                    f32::from(panel.smooth_edges),
                ],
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
            Self::clear_target(encoder, "offscreen-portrait-clear", &self.targets.atlas);
            return Ok((0, cost));
        }

        if !self.visible_scratch.is_empty() {
            let bytes = bytemuck::cast_slice(&self.visible_scratch);
            queue.write_buffer(&self.portrait_visible, 0, bytes);
            cost.uploaded += bytes.len() as u64;
        }
        let blit_bytes = bytemuck::cast_slice(&blit_params);
        queue.write_buffer(
            &self.params_table,
            (SCENE_BLIT_BASE * size_of::<GpuBlurParams>()) as u64,
            blit_bytes,
        );
        cost.uploaded += blit_bytes.len() as u64;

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
                let pages = bg.pages();
                let resident = pages.map(|page| {
                    let index = page.get() as usize;
                    let view = ctx.resident.page_views.get(index);
                    view.zip(ctx.resident.page_metas.get(index))
                });
                if let [Some((view, meta)), Some((second_view, second_meta))] = resident {
                    let uv_max = [meta, second_meta].map(|meta| {
                        [0, 1].map(|axis| meta.display[axis] as f32 / meta.size[axis].max(1) as f32)
                    });
                    let uniform = bg.uniform(uv_max, panel.view.exposure);
                    let bytes = bytemuck::bytes_of(&uniform);
                    queue.write_buffer(&self.portrait_bg_uniforms[panel_idx], 0, bytes);
                    cost.uploaded += bytes.len() as u64;
                    let cached_matches = self.portrait_bg_binds[panel_idx]
                        .as_ref()
                        .is_some_and(|(bound, _)| bound.each_ref() == [view, second_view]);
                    if !cached_matches {
                        let bind = PortraitBg0 {
                            bg: &self.portrait_bg_uniforms[panel_idx],
                            bg_tex: view,
                            bg_sampler: &self.linear_sampler,
                            bg_tex2: second_view,
                        }
                        .bind(ctx.device, &self.portrait_bg_layout);
                        let shown = [view, second_view].map(Clone::clone);
                        self.portrait_bg_binds[panel_idx] = Some((shown, bind));
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };
            let has_effect = !panel.effect.draws.is_empty();
            let effects = ctx.effects.as_ref().filter(|_| has_effect);
            let effect_pool = &mut self.effect_pools[panel_idx];
            // What plays on the bodies looks for how much of it they hide.
            let kept = if effects.is_some() {
                wgpu::StoreOp::Store
            } else {
                wgpu::StoreOp::Discard
            };
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("offscreen-scene-panel"),
                    color_attachments: &[
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.targets.hdr,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(clear),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.targets.selection,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: kept,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.targets.bloom,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: kept,
                            },
                        }),
                    ],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.targets.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: kept,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_viewport(0.0, 0.0, rw as f32, rh as f32, 0.0, 1.0);
                pass.set_scissor_rect(0, 0, rw, rh);
                pipeline::mark_units(&mut pass, 1.0);
                if has_bg && let Some((_, bg_bind)) = &self.portrait_bg_binds[panel_idx] {
                    let portrait_bg_pipeline = self.render_device.portrait_bg_pipeline();
                    pass.set_pipeline(&portrait_bg_pipeline);
                    pass.set_bind_group(0, bg_bind, &[]);
                    pass.draw(0..3, 0..1);
                    calls += 1;
                }
                calls += crate::renderer::draw_bucket_list(
                    &mut pass,
                    ctx.resident,
                    &ctx.surface.variants,
                    Some(crate::renderer::BucketGroups {
                        scene: &self.portrait_scenes[panel_idx],
                        lighting: Some(ctx.offscreen_lighting),
                        terrain_scene: &self.portrait_terrain_scenes[panel_idx],
                        terrain_lighting: Some(ctx.offscreen_terrain_lighting),
                    }),
                    &self.portrait_visible,
                    self.draws_scratch[draw_range.clone()].iter().map(
                        |&(bucket_idx, vis_off, inst_count)| crate::renderer::BucketCall {
                            bucket_idx,
                            variant: ctx.surface.per_draw[bucket_idx],
                            visible_offset: vis_off,
                            mode: crate::renderer::BucketDrawMode::Direct(inst_count),
                        },
                    ),
                );
            }
            if let Some(effects) = effects {
                let seen = (&self.portrait_frames[panel_idx], Some(&self.targets.depth));
                cost.stage(effect_pool, seen, Some(&panel.effect), encoder, effects)?;
                let mut pass = self.targets.over_bodies(encoder);
                pass.set_viewport(0.0, 0.0, rw as f32, rh as f32, 0.0, 1.0);
                pass.set_scissor_rect(0, 0, rw, rh);
                calls += effect_pool.draw(effects.pipelines, &mut pass);
            } else {
                effect_pool.rest();
            }
            calls += self.blit_region_slot(
                encoder,
                &self.targets.atlas,
                &self.targets.blit_bind,
                RegionBlit {
                    label: "offscreen-portrait-blit",
                    slot: (SCENE_BLIT_BASE + slot_i) as u32,
                    atlas_rect,
                    clear_first: slot_i == 0,
                },
            );
        }
        Ok((calls, cost))
    }

    pub fn execute_particle_scenes(
        &mut self,
        encoder: &mut CommandEncoder,
        scenes: &[OffscreenParticleScene],
        batches: &[OffscreenParticleBatch],
        ctx: &ParticleSceneContext<'_>,
    ) -> Result<(u32, EffectCost), Error> {
        let [atlas_w, atlas_h] = SCENE_PANEL_ATLAS_SIZE;
        let [scratch_w, scratch_h] = self.targets.scratch_size;
        let mut scheduled: Vec<(usize, [u32; 4])> =
            Vec::with_capacity(scenes.len().min(MAX_PARTICLE_SCENES));
        let mut blit_params: Vec<GpuBlurParams> =
            Vec::with_capacity(scenes.len().min(MAX_PARTICLE_SCENES));
        let mut cost = EffectCost::default();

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
            let mut frame = cull::view_uniform(scene.view, [rw, rh])?;
            frame.time[0] = ctx.time_secs;
            ctx.queue
                .write_buffer(&self.particle_frames[idx], 0, bytemuck::bytes_of(&frame));
            cost.uploaded += size_of::<GpuFrame>() as u64;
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
            return Ok((0, cost));
        }

        let blit_bytes = bytemuck::cast_slice(&blit_params);
        ctx.queue.write_buffer(
            &self.params_table,
            (PARTICLE_BLIT_BASE * size_of::<GpuBlurParams>()) as u64,
            blit_bytes,
        );
        cost.uploaded += blit_bytes.len() as u64;

        let mut calls = 0u32;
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
            let frame = &self.particle_frames[scene_idx];
            cost.stage(pool, (frame, None), batches.get(scene_idx), encoder, ctx)?;
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("offscreen-particle-scene"),
                    color_attachments: &[
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.targets.hdr,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(clear),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.targets.selection,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Discard,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: &self.targets.bloom,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Discard,
                            },
                        }),
                    ],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.targets.depth,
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
                &self.targets.blit_bind,
                RegionBlit {
                    label: "offscreen-particle-blit",
                    slot: (PARTICLE_BLIT_BASE + slot_i) as u32,
                    atlas_rect,
                    clear_first: slot_i == 0,
                },
            );
        }
        Ok((calls, cost))
    }

    pub(crate) fn max_storage_binding_bytes(&self) -> u64 {
        self.particle_pools
            .iter()
            .map(SpritePool::max_storage_binding_bytes)
            .fold(self.portrait_visible.size(), u64::max)
    }
}

struct RegionBlit {
    label: &'static str,
    slot: u32,
    atlas_rect: [u32; 4],
    clear_first: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tints_of_a_backdrop_go_from_the_bottom_left_corner_on_clockwise_in_linear_light() {
        let background = OffscreenPortraitBg {
            layer: OffscreenBackdropLayer {
                page: PageId::new(0),
                ycocg: true,
                scale: [1.0; 2],
                offset: [0.0; 2],
            },
            second: None,
            tints: [[1.0, 0.0, 0.0], [0.0, 0.5, 0.0], [0.0, 0.0, 1.0], [1.0; 3]],
            intensity: 1.0,
        };
        let uniform = background.uniform([[0.5, 1.0]; 2], 2.0);
        assert_eq!(uniform.tint_bl, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(uniform.tint_tl, [0.0, linear(0.5), 0.0, 1.0]);
        assert_eq!(uniform.tint_tr, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(uniform.tint_br, [1.0; 4]);
        assert_eq!(uniform.flags, [1.0, 0.5, 1.0, 2.0]);
        assert!((0.21..0.22).contains(&linear(0.5)));
    }
}
