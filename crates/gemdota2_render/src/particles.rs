//! GPU rendering of birth-ordered particle-lane records. The caller owns
//! emission, authored forces and CP history. Only approved rows reach the GPU.
use crate::{
    Blend, Epoch, Error, GameTime, PageId, ParticleRow, Renderer,
    device::{Limits, RenderDevice},
    gpu::*,
    pipeline, texture,
};
pub use gemdota2_draw::{SpriteDraw, SpriteOrientation};
pub use gemdota2_particles::{
    Action as ParticleAction, ControlPoints as ParticleControlPoints, EffectId as ParticleEffectId,
    GameTime as ParticleGameTime, Start as ParticleStart,
    bridge::SystemDefinition as ParticleSystemDefinition, gpu::Particle,
};
use gemdota2_particles::{
    EffectId,
    gpu::compute::{Evaluator, Launch},
};
use std::sync::Arc;
use wgpu::{BufferUsages as U, util::DeviceExt};

const _: () = {
    assert!(size_of::<GpuParticle>() == size_of::<Particle>());
    assert!(
        std::mem::offset_of!(Particle, position)
            == std::mem::offset_of!(GpuParticle, position_radius)
    );
    assert!(
        std::mem::offset_of!(Particle, previous)
            == std::mem::offset_of!(GpuParticle, previous_length)
    );
    assert!(
        std::mem::offset_of!(Particle, color) == std::mem::offset_of!(GpuParticle, color_alpha)
    );
    assert!(
        std::mem::offset_of!(Particle, alpha2)
            == std::mem::offset_of!(GpuParticle, normal_alpha2) + 12
    );
    assert!(std::mem::offset_of!(Particle, rotation) == std::mem::offset_of!(GpuParticle, angles));
};

/// One authorized and gated renderer run. The count must agree with
/// the evaluator's current occurrence and preorder system span.
#[derive(Clone, Copy, Debug)]
pub struct LiveSprite {
    pub effect: EffectId,
    pub system: u32,
    pub draw: SpriteDraw,
}

/// Borrowed through command submission, so dispatch cannot swap output
/// buffers between validating the spans and copying their data.
pub struct LiveParticles<'a> {
    pub epoch: Epoch,
    pub evaluator: &'a Evaluator,
    pub sprites: &'a [LiveSprite],
}

/// Pre-resolved sprite texture page, blend mode, orientation, sheet UV, and literal scale overrides.
#[derive(Clone, Copy, Debug)]
pub struct LiveSystemSprite {
    pub page: PageId,
    pub blend: Blend,
    pub orientation: SpriteOrientation,
    pub uv: [f32; 4],
    pub overbright: f32,
    pub radius_scale: f32,
    pub alpha_scale: f32,
    pub ignore_fow: bool,
}

/// Host description of one active live GPU particle effect synchronized each frame.
pub struct LiveEffectInput<'a> {
    pub start: ParticleStart,
    pub definition: Arc<ParticleSystemDefinition>,
    pub points: &'a ParticleControlPoints,
    pub sprites: &'a [Option<LiveSystemSprite>],
}

/// Outcome of one `LiveParticleEngine::dispatch` frame, isolating per-effect failures cleanly.
#[derive(Debug, Default)]
pub struct LiveDispatchOutcome {
    pub has_drawable: bool,
    pub finished: Vec<ParticleEffectId>,
    pub spawn_failures: u64,
    pub dropped_spans: u64,
    pub global_wipes: u64,
}

/// Persistent GPU compute evaluator wrapper managing dynamic spell/projectile lifetimes
/// without recompiling `evaluate.wgsl` or discarding active effects between frames.
#[derive(Default)]
pub struct LiveParticleEngine {
    evaluator: Option<Evaluator>,
    last_time: Option<i64>,
    sprites: Vec<LiveSprite>,
}

impl LiveParticleEngine {
    #[must_use]
    pub fn storage_bytes(&self) -> u64 {
        self.evaluator.as_ref().map_or(0, Evaluator::storage_bytes)
    }

    #[must_use]
    pub fn max_buffer_bytes(&self) -> u64 {
        self.evaluator
            .as_ref()
            .map_or(0, Evaluator::max_buffer_bytes)
    }

    /// Reset all active live effects while preserving the compiled compute pipeline and buffers.
    pub fn reset(&mut self) {
        if let Some(eval) = &mut self.evaluator {
            eval.clear();
        }
        self.last_time = None;
        self.sprites.clear();
    }

    /// Synchronize active effects, dispatch GPU particle evaluation at `time` within `max_bytes`,
    /// and collect drawable `LiveSprite` spans for `Renderer::draw_evaluated`.
    pub fn dispatch(
        &mut self,
        rd: &RenderDevice,
        time: GameTime,
        effects: &[LiveEffectInput<'_>],
        actions: &[(ParticleEffectId, ParticleAction)],
        max_bytes: u64,
    ) -> Result<LiveDispatchOutcome, Error> {
        self.sprites.clear();
        let mut outcome = LiveDispatchOutcome::default();
        if effects.is_empty() {
            if let Some(eval) = &mut self.evaluator
                && !eval.is_empty()
            {
                eval.clear();
            }
            self.last_time = None;
            return Ok(outcome);
        }
        let now = time.micros();
        if self.last_time.is_some_and(|prev| now < prev)
            && let Some(eval) = &mut self.evaluator
        {
            eval.clear();
        }
        let eval = match &mut self.evaluator {
            Some(eval) => eval,
            slot @ None => {
                let initial = Evaluator::initial_empty_bytes(rd.device())
                    .map_err(|_| Error::Limit("GPU particle evaluator"))?;
                if initial > max_bytes {
                    return Err(Error::Limit("GPU particle storage"));
                }
                let created = Evaluator::empty_with_pipeline(
                    rd.device(),
                    rd.queue(),
                    rd.particle_eval_pipeline(),
                )
                .map_err(|_| Error::Limit("GPU particle evaluator"))?;
                slot.insert(created)
            }
        };

        // 1. Retire effects no longer present in `effects`.
        let stale: Vec<ParticleEffectId> = eval
            .effect_ids()
            .filter(|id| !effects.iter().any(|e| e.start.id == *id))
            .collect();
        for id in stale {
            eval.retire(id);
        }

        // 2. Spawn newly arrived effects; report and retire spawn failures immediately.
        for item in effects {
            if !eval.effect_ids().any(|id| id == item.start.id)
                && eval
                    .spawn(
                        Launch {
                            definition: Arc::clone(&item.definition),
                            start: item.start,
                            points: item.points,
                        },
                        max_bytes,
                    )
                    .is_err()
            {
                outcome.spawn_failures = outcome.spawn_failures.saturating_add(1);
                if !outcome.finished.contains(&item.start.id) {
                    outcome.finished.push(item.start.id);
                }
            }
        }

        // 3. Dispatch with per-effect isolation on `Reversed(id)`, `IntervalTooLong(id)`,
        //    and command-buffer budget `Capacity` (retire newest effect, never wipe older live FX).
        let max_attempts = effects.len().max(1);
        let mut dispatched = false;
        for _ in 0..=max_attempts {
            let mut ordered_points: Vec<ParticleControlPoints> = Vec::new();
            let mut valid_ids: Vec<ParticleEffectId> = Vec::new();
            for id in eval.effect_ids() {
                if let Some(item) = effects.iter().find(|e| e.start.id == id) {
                    ordered_points.push(item.points.clone());
                    valid_ids.push(id);
                }
            }
            if valid_ids.is_empty() {
                dispatched = true;
                break;
            }
            let filtered_actions: Vec<(ParticleEffectId, ParticleAction)> = actions
                .iter()
                .copied()
                .filter(|(id, _)| valid_ids.contains(id))
                .collect();
            match eval.dispatch_bounded(
                ParticleGameTime::from_micros(now),
                &ordered_points,
                &filtered_actions,
                None,
                max_bytes,
                |_| {},
            ) {
                Ok(_) => {
                    dispatched = true;
                    break;
                }
                Err(
                    gemdota2_particles::gpu::compute::Error::Reversed(bad_id)
                    | gemdota2_particles::gpu::compute::Error::IntervalTooLong(bad_id),
                ) => {
                    eval.retire(bad_id);
                    if !outcome.finished.contains(&bad_id) {
                        outcome.finished.push(bad_id);
                    }
                }
                Err(gemdota2_particles::gpu::compute::Error::Capacity) => {
                    if let Some(&newest) = valid_ids.last() {
                        eval.retire(newest);
                        outcome.spawn_failures = outcome.spawn_failures.saturating_add(1);
                        if !outcome.finished.contains(&newest) {
                            outcome.finished.push(newest);
                        }
                    } else {
                        break;
                    }
                }
                Err(_) => {
                    eval.clear();
                    self.last_time = None;
                    outcome.global_wipes = outcome.global_wipes.saturating_add(1);
                    for id in valid_ids {
                        if !outcome.finished.contains(&id) {
                            outcome.finished.push(id);
                        }
                    }
                    return Ok(outcome);
                }
            }
        }
        if !dispatched {
            let leftover: Vec<ParticleEffectId> = eval.effect_ids().collect();
            eval.clear();
            self.last_time = None;
            outcome.global_wipes = outcome.global_wipes.saturating_add(1);
            for id in leftover {
                if !outcome.finished.contains(&id) {
                    outcome.finished.push(id);
                }
            }
            return Ok(outcome);
        }
        self.last_time = Some(now);

        for span in eval.spans() {
            if !span.drawable || span.count == 0 {
                continue;
            }
            if self.sprites.len() >= gemdota2_draw::MAX_PARTICLE_DRAWS {
                outcome.dropped_spans = outcome.dropped_spans.saturating_add(1);
                continue;
            }
            let Some(item) = effects.iter().find(|e| e.start.id == span.effect) else {
                continue;
            };
            let Some(Some(sprite)) = item.sprites.get(span.system as usize) else {
                continue;
            };
            self.sprites.push(LiveSprite {
                effect: span.effect,
                system: span.system,
                draw: SpriteDraw {
                    page: sprite.page,
                    count: span.count,
                    blend: sprite.blend,
                    orientation: sprite.orientation,
                    uv: sprite.uv,
                    overbright: sprite.overbright,
                    radius_scale: sprite.radius_scale,
                    alpha_scale: sprite.alpha_scale,
                    ignore_fow: sprite.ignore_fow,
                },
            });
        }
        for id in eval.finished_effects() {
            eval.retire(id);
            if !outcome.finished.contains(&id) {
                outcome.finished.push(id);
            }
        }
        outcome.has_drawable = !self.sprites.is_empty();
        Ok(outcome)
    }

    /// Borrow the latest dispatched GPU evaluator & sprite spans for `Renderer::draw_evaluated`.
    #[must_use]
    pub fn live_frame(&self, epoch: Epoch) -> Option<LiveParticles<'_>> {
        let evaluator = self.evaluator.as_ref()?;
        (!self.sprites.is_empty()).then_some(LiveParticles {
            epoch,
            evaluator,
            sprites: &self.sprites,
        })
    }
}

fn sprite_style(draw: &SpriteDraw, first: u32, seq_count: u32) -> GpuSpriteStyle {
    GpuSpriteStyle {
        rect: draw.uv,
        scales: [draw.overbright, draw.radius_scale, draw.alpha_scale, 0.0],
        flags: [
            draw.orientation as u32,
            u32::from(draw.blend == Blend::Additive) | (u32::from(draw.ignore_fow) << 1),
            first,
            draw.count,
        ],
        sheet: [seq_count, u32::from(draw.uv[0] > draw.uv[2]), 0, 0],
    }
}

struct PooledSpriteSlot {
    style: wgpu::Buffer,
    last_style: GpuSpriteStyle,
    cached_page: Option<(PageId, u32, wgpu::BindGroup)>,
}

/// Reusable per-panel GPU buffers and bind groups for offscreen `<DOTAParticleScenePanel>` passes,
/// avoiding per-frame buffer and bind-group allocations while strictly clamping to `storage_cap()`.
#[derive(Default)]
pub(crate) struct OffscreenParticlePool {
    capacity: u32,
    input: Option<wgpu::Buffer>,
    sampled: Option<wgpu::Buffer>,
    motion_bind: Option<wgpu::BindGroup>,
    draw_bind: Option<wgpu::BindGroup>,
    slots: Vec<PooledSpriteSlot>,
    active_draws: Vec<SpriteDraw>,
    active_count: u32,
}

impl OffscreenParticlePool {
    pub(crate) fn storage_bytes(&self) -> u64 {
        let input_bytes = self.input.as_ref().map_or(0, wgpu::Buffer::size);
        let sampled_bytes = self.sampled.as_ref().map_or(0, wgpu::Buffer::size);
        let slot_bytes = (self.slots.len() * size_of::<GpuSpriteStyle>()) as u64;
        input_bytes + sampled_bytes + slot_bytes
    }

    pub(crate) fn max_storage_binding_bytes(&self) -> u64 {
        let input_bytes = self.input.as_ref().map_or(0, wgpu::Buffer::size);
        let sampled_bytes = self.sampled.as_ref().map_or(0, wgpu::Buffer::size);
        input_bytes.max(sampled_bytes)
    }

    pub(crate) fn clear_active(&mut self) {
        self.active_draws.clear();
        self.active_count = 0;
    }

    pub(crate) fn dispatch(
        &self,
        pipelines: &ParticlePipelines,
        encoder: &mut wgpu::CommandEncoder,
    ) -> bool {
        let Some(motion_bind) = &self.motion_bind else {
            return false;
        };
        if self.active_count == 0 {
            return false;
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("offscreen particle motion"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipelines.motion);
        pass.set_bind_group(0, motion_bind, &[]);
        pass.dispatch_workgroups(self.active_count.div_ceil(64), 1, 1);
        true
    }

    pub(crate) fn draw(
        &self,
        pipelines: &ParticlePipelines,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> u32 {
        let Some(draw_bind) = &self.draw_bind else {
            return 0;
        };
        if self.active_draws.is_empty() {
            return 0;
        }
        pass.set_bind_group(0, draw_bind, &[]);
        let mut first = 0u32;
        let mut calls = 0u32;
        for (draw, slot) in self.active_draws.iter().zip(&self.slots) {
            let Some((_, _, bind)) = &slot.cached_page else {
                first += draw.count;
                continue;
            };
            pass.set_pipeline(if draw.blend == Blend::Alpha {
                &pipelines.alpha
            } else {
                &pipelines.additive
            });
            pass.set_bind_group(1, bind, &[]);
            pass.draw(0..6, first..first + draw.count);
            first += draw.count;
            calls += 1;
        }
        calls
    }
}

/// Particle compute & sprite render pipelines compiled ONCE at `Renderer` init.
pub(crate) struct ParticlePipelines {
    motion_layout: wgpu::BindGroupLayout,
    motion: wgpu::ComputePipeline,
    scene_layout: wgpu::BindGroupLayout,
    sheet_layout: wgpu::BindGroupLayout,
    clamp_sampler: wgpu::Sampler,
    alpha: wgpu::RenderPipeline,
    additive: wgpu::RenderPipeline,
    compiles: u64,
}

impl ParticlePipelines {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let motion_layout = Motion0::layout(device);
        let motion = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("particle motion"),
            layout: Some(&pipeline::layout(device, &[Some(&motion_layout)])),
            module: &pipeline::shader(
                device,
                "particle motion",
                include_str!(concat!(env!("OUT_DIR"), "/motion.wgsl")),
            ),
            entry_point: Some("motion"),
            compilation_options: Default::default(),
            cache: None,
        });
        let scene_layout = Sprite0::layout(device);
        let sheet_layout = Sprite1::layout(device);
        let clamp_sampler = pipeline::sampler(device, false, false);
        let layout = pipeline::layout(device, &[Some(&scene_layout), Some(&sheet_layout)]);
        let module = pipeline::shader(
            device,
            "sprites",
            include_str!(concat!(env!("OUT_DIR"), "/sprite.wgsl")),
        );
        let variant = |blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("billboard"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("billboard"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("paint"),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(pipeline::color(texture::HDR, blend)),
                        Some(pipeline::mask(false)),
                        Some(wgpu::ColorTargetState {
                            format: texture::HDR,
                            blend: None,
                            write_mask: wgpu::ColorWrites::empty(),
                        }),
                    ],
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: texture::DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            motion_layout,
            motion,
            scene_layout,
            sheet_layout,
            clamp_sampler,
            alpha: variant(Blend::Alpha),
            additive: variant(Blend::Additive),
            compiles: 3,
        }
    }

    pub(crate) fn compiles(&self) -> u64 {
        self.compiles
    }
}

pub(crate) struct OffscreenParticleTarget<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub frame: &'a wgpu::Buffer,
    pub fog: &'a wgpu::TextureView,
    pub resident: &'a crate::resident::Resident,
}

impl ParticlePipelines {
    /// Upload offscreen `<DOTAParticleScenePanel>` particle rows into a persistent per-panel
    /// buffer/bind-group pool, growing only when capacity increases and clamping to `storage_cap()`.
    pub(crate) fn prepare_offscreen_pooled(
        &self,
        pool: &mut OffscreenParticlePool,
        target: OffscreenParticleTarget<'_>,
        rows: &[ParticleRow],
        draws: &[SpriteDraw],
        max_additional_bytes: u64,
    ) -> Result<(u64, u64), Error> {
        let OffscreenParticleTarget {
            device,
            queue,
            frame,
            fog,
            resident,
        } = target;
        let page_views = &resident.page_views;
        pool.active_draws.clear();
        pool.active_count = 0;
        if rows.is_empty() || draws.is_empty() {
            return Ok((0, 0));
        }
        let count = validate_sprite_groups(draws, page_views.len(), Some(rows.len()))?;
        let limits = Limits::portable();
        let max_by_input =
            (limits.storage_cap() / size_of::<Particle>() as u64).min(u64::from(u32::MAX)) as u32;
        let max_by_output =
            (limits.storage_cap() / size_of::<GpuSprite>() as u64).min(u64::from(u32::MAX)) as u32;
        let max_by_workgroups = limits.max_workgroups_per_dim().saturating_mul(64);
        let max_cap = max_by_input.min(max_by_output).min(max_by_workgroups);
        if count > max_cap {
            return Err(Error::Limit("GPU particle storage"));
        }
        let converted: Vec<Particle> = rows.iter().map(particle_from_row).collect();
        validate(&converted)?;

        let old_pool_bytes = pool.storage_bytes();
        let grow_buffers = count > pool.capacity || pool.input.is_none();
        let next_cap = if grow_buffers {
            count.next_power_of_two().max(64).min(max_cap).max(count)
        } else {
            pool.capacity
        };
        let next_slots = pool.slots.len().max(draws.len());
        let projected_pool_bytes = u64::from(next_cap)
            * (size_of::<Particle>() + size_of::<GpuSprite>()) as u64
            + (next_slots * size_of::<GpuSpriteStyle>()) as u64;
        let added_bytes = projected_pool_bytes.saturating_sub(old_pool_bytes);
        if added_bytes > max_additional_bytes {
            return Err(Error::Limit("GPU particle storage"));
        }

        if grow_buffers {
            let new_cap = next_cap;
            let input_bytes = u64::from(new_cap) * size_of::<Particle>() as u64;
            let output_bytes = u64::from(new_cap) * size_of::<GpuSprite>() as u64;
            let input = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("offscreen particle rows"),
                size: input_bytes,
                mapped_at_creation: false,
                usage: U::STORAGE | U::COPY_DST,
            });
            let sampled = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("offscreen particle sprites"),
                size: output_bytes,
                mapped_at_creation: false,
                usage: U::STORAGE,
            });
            pool.motion_bind = Some(
                Motion0 {
                    frame,
                    rows: &input,
                    sampled: &sampled,
                }
                .bind(device, &self.motion_layout),
            );
            pool.draw_bind = Some(
                Sprite0 {
                    frame,
                    rows: &input,
                    sampled: &sampled,
                    clamp_sampler: &self.clamp_sampler,
                    sight: fog,
                }
                .bind(device, &self.scene_layout),
            );
            pool.input = Some(input);
            pool.sampled = Some(sampled);
            pool.capacity = new_cap;
        }
        let row_bytes = bytemuck::cast_slice(&converted);
        queue.write_buffer(
            pool.input.as_ref().expect("pooled particle input"),
            0,
            row_bytes,
        );
        let mut uploaded = row_bytes.len() as u64;

        if pool.slots.len() < draws.len() {
            for _ in pool.slots.len()..draws.len() {
                let style = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("offscreen sprite style"),
                    size: size_of::<GpuSpriteStyle>() as u64,
                    mapped_at_creation: false,
                    usage: U::UNIFORM | U::COPY_DST,
                });
                pool.slots.push(PooledSpriteSlot {
                    style,
                    last_style: GpuSpriteStyle {
                        rect: [f32::NAN; 4],
                        scales: [f32::NAN; 4],
                        flags: [u32::MAX; 4],
                        sheet: [u32::MAX; 4],
                    },
                    cached_page: None,
                });
            }
        }
        let mut first = 0u32;
        for (draw, slot) in draws.iter().zip(&mut pool.slots) {
            let (sheet_rects, seq_count) = resident.page_sheet(draw.page);
            let next_style = sprite_style(draw, first, seq_count);
            first += draw.count;
            if slot.last_style != next_style {
                queue.write_buffer(&slot.style, 0, bytemuck::bytes_of(&next_style));
                slot.last_style = next_style;
                uploaded += size_of::<GpuSpriteStyle>() as u64;
            }
            let page_matches = slot
                .cached_page
                .as_ref()
                .is_some_and(|(page, count, _)| *page == draw.page && *count == seq_count);
            if !page_matches {
                let bind = Sprite1 {
                    image: &page_views[draw.page.get() as usize],
                    style: &slot.style,
                    sheet_rects,
                }
                .bind(device, &self.sheet_layout);
                slot.cached_page = Some((draw.page, seq_count, bind));
            }
        }
        pool.active_draws.extend_from_slice(draws);
        pool.active_count = count;
        Ok((
            uploaded,
            pool.storage_bytes().saturating_sub(old_pool_bytes),
        ))
    }
}

pub(crate) struct Particles {
    motion_bind: wgpu::BindGroup,
    draw_bind: wgpu::BindGroup,
    groups: Vec<(SpriteDraw, u32, wgpu::BindGroup)>,
    pub input: wgpu::Buffer,
    pub live: bool,
    #[cfg(feature = "snapshot")]
    pub sampled: wgpu::Buffer,
    pub bytes: u64,
    count: u32,
    pub dirty: bool,
}

impl Particles {
    pub(crate) fn max_storage_binding_bytes(&self) -> u64 {
        let sampled_bytes = u64::from(self.count) * size_of::<GpuSprite>() as u64;
        self.input.size().max(sampled_bytes)
    }
}

fn particle_from_row(r: &ParticleRow) -> Particle {
    Particle {
        id: r.id,
        parent: r.parent,
        position: r.position,
        radius: r.radius,
        previous: r.previous,
        trail_length: r.trail_length,
        velocity: r.velocity,
        age: r.age,
        color: r.color,
        alpha: r.alpha,
        normal: r.normal,
        alpha2: r.alpha2,
        rotation: r.rotation,
        roll_speed: r.roll_speed,
        yaw: r.yaw,
        pitch: r.pitch,
        sequence: r.sequence,
        second_sequence: r.second_sequence,
        lifetime: r.lifetime,
        specular: r.specular,
    }
}

fn validate_sprite_groups(
    groups: &[SpriteDraw],
    page_count: usize,
    row_len: Option<usize>,
) -> Result<u32, Error> {
    if groups.len() > gemdota2_draw::MAX_PARTICLE_DRAWS {
        return Err(Error::DrawBudget("particle draws"));
    }
    let count = groups.iter().try_fold(0_u32, |count, g| {
        if g.count == 0
            || g.blend == Blend::Opaque
            || g.page.get() as usize >= page_count
            || !g.uv.iter().all(|x| (0.0..=1.0).contains(x))
            || !g.overbright.is_finite()
            || g.overbright < 0.0
            || !g.radius_scale.is_finite()
            || g.radius_scale < 0.0
            || !g.alpha_scale.is_finite()
            || g.alpha_scale < 0.0
        {
            return Err(Error::Invalid("sprite group"));
        }
        count
            .checked_add(g.count)
            .ok_or(Error::Limit("sprite count"))
    })?;
    if row_len.is_some_and(|n| count as usize != n) || count == 0 {
        return Err(Error::Invalid("sprite ranges"));
    }
    Ok(count)
}

fn validate(rows: &[Particle]) -> Result<(), Error> {
    let fits = |x: &f32| (-32768.0..32768.0).contains(x);
    for p in rows {
        if !p
            .position
            .iter()
            .chain(&p.previous)
            .chain([&p.radius])
            .all(fits)
            || p.radius < 0.
            || p.color
                .iter()
                .chain([&p.rotation, &p.alpha, &p.alpha2])
                .any(|x| !x.is_finite())
        {
            return Err(Error::Invalid("particle row"));
        }
    }
    Ok(())
}

impl Renderer {
    /// Release any resident main-pass particle buffers once live effects finish.
    pub fn clear_particles(&mut self, epoch: Epoch) -> Result<(), Error> {
        self.state.check_epoch(epoch)?;
        if let Some(old) = self.particles.take() {
            self.resident_bytes -= old.bytes;
        }
        Ok(())
    }

    /// Direct row upload used solely by renderer unit tests and offline scene fixtures.
    #[cfg(any(test, feature = "snapshot", feature = "fixture"))]
    pub fn set_particles(
        &mut self,
        epoch: Epoch,
        rows: &[Particle],
        groups: &[SpriteDraw],
    ) -> Result<(), Error> {
        self.state.check_epoch(epoch)?;
        if rows.is_empty() && groups.is_empty() {
            return self.clear_particles(epoch);
        }
        validate(rows)?;
        self.install_particles(groups, Some(rows))
    }

    fn install_particles(
        &mut self,
        groups: &[SpriteDraw],
        rows: Option<&[Particle]>,
    ) -> Result<(), Error> {
        let old = self.particles.as_ref().map_or(0, |p| p.bytes);
        if groups.is_empty() {
            self.particles = None;
            self.resident_bytes -= old;
            return Ok(());
        }
        let count = validate_sprite_groups(
            groups,
            self.resident.page_views.len(),
            rows.map(<[Particle]>::len),
        )?;
        let input_bytes = u64::from(count) * size_of::<Particle>() as u64;
        let output_bytes = u64::from(count) * size_of::<GpuSprite>() as u64;
        let bytes =
            input_bytes + output_bytes + size_of::<GpuSpriteStyle>() as u64 * groups.len() as u64;
        let limits = Limits::portable();
        if count.div_ceil(64) > limits.max_workgroups_per_dim()
            || input_bytes > limits.storage_cap()
            || output_bytes > limits.storage_cap()
            || self.resident_bytes - old + bytes > self.config.max_bytes
        {
            return Err(Error::Limit("GPU particle storage"));
        }
        let device = &self.device;
        let pipelines = self.render_device.particle_pipelines();
        let build_groups = |groups: &[SpriteDraw]| -> Vec<(SpriteDraw, u32, wgpu::BindGroup)> {
            let mut first = 0u32;
            groups
                .iter()
                .map(|&draw| {
                    let (sheet_rects, seq_count) = self.resident.page_sheet(draw.page);
                    let style = sprite_style(&draw, first, seq_count);
                    first += draw.count;
                    let bind = Sprite1 {
                        image: &self.resident.page_views[draw.page.get() as usize],
                        style: &device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("sprite style"),
                            contents: bytemuck::bytes_of(&style),
                            usage: U::UNIFORM,
                        }),
                        sheet_rects,
                    }
                    .bind(device, &pipelines.sheet_layout);
                    (draw, seq_count, bind)
                })
                .collect()
        };
        if let Some(existing) = &mut self.particles
            && existing.count == count
        {
            if let Some(rows) = rows {
                self.queue
                    .write_buffer(&existing.input, 0, bytemuck::cast_slice(rows));
            }
            if !existing.groups.iter().map(|&(d, s, _)| (d, s)).eq(groups
                .iter()
                .map(|&d| (d, self.resident.page_sheet(d.page).1)))
            {
                existing.groups = build_groups(groups);
            }
            existing.bytes = bytes;
            existing.live = rows.is_none();
            existing.dirty = true;
            self.resident_bytes = self.resident_bytes - old + bytes;
            return Ok(());
        }
        let usage = U::STORAGE | U::COPY_DST | super::renderer::readback();
        let input = if let Some(rows) = rows {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("particle lane rows"),
                contents: bytemuck::cast_slice(rows),
                usage,
            })
        } else {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("drawable particle spans"),
                size: input_bytes,
                usage,
                mapped_at_creation: false,
            })
        };
        let sampled = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("interpolated particles"),
            size: output_bytes,
            mapped_at_creation: false,
            usage: U::STORAGE | super::renderer::readback(),
        });
        let motion_bind = Motion0 {
            frame: &self.buffers.frame,
            rows: &input,
            sampled: &sampled,
        }
        .bind(device, &pipelines.motion_layout);
        let draw_bind = Sprite0 {
            frame: &self.buffers.frame,
            rows: &input,
            sampled: &sampled,
            clamp_sampler: &pipelines.clamp_sampler,
            sight: &self.state.fog.create_view(&Default::default()),
        }
        .bind(device, &pipelines.scene_layout);
        let groups = build_groups(groups);
        self.particles = Some(Particles {
            motion_bind,
            draw_bind,
            groups,
            input,
            count,
            bytes,
            live: rows.is_none(),
            dirty: true,
            #[cfg(feature = "snapshot")]
            sampled,
        });
        self.resident_bytes = self.resident_bytes - old + bytes;
        Ok(())
    }

    pub(crate) fn copy_live(
        &mut self,
        frame: LiveParticles<'_>,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<(), Error> {
        self.state.check_epoch(frame.epoch)?;
        if frame.sprites.len() > gemdota2_draw::MAX_PARTICLE_DRAWS {
            return Err(Error::DrawBudget("particle draws"));
        }
        let mut offsets = [0u32; gemdota2_draw::MAX_PARTICLE_DRAWS];
        for (dst, sprite) in offsets.iter_mut().zip(frame.sprites) {
            let span = frame
                .evaluator
                .spans()
                .iter()
                .find(|span| span.effect == sprite.effect && span.system == sprite.system)
                .filter(|span| span.drawable && span.count == sprite.draw.count && span.count > 0)
                .ok_or(Error::Invalid("particle span unavailable or changed"))?;
            *dst = span.first;
        }
        let reusable = self.particles.as_ref().is_some_and(|p| {
            p.groups.iter().map(|&(d, s, _)| (d, s)).eq(frame
                .sprites
                .iter()
                .map(|s| (s.draw, self.resident.page_sheet(s.draw.page).1)))
        });
        if !reusable {
            let groups: Vec<_> = frame.sprites.iter().map(|s| s.draw).collect();
            self.install_particles(&groups, None)?;
        }
        let Some(p) = &mut self.particles else {
            return Ok(());
        };
        let stride = size_of::<Particle>() as u64;
        let mut destination = 0;
        for (first, sprite) in offsets.iter().zip(frame.sprites) {
            let bytes = u64::from(sprite.draw.count) * stride;
            encoder.copy_buffer_to_buffer(
                frame.evaluator.output(),
                u64::from(*first) * stride,
                &p.input,
                destination,
                bytes,
            );
            destination += bytes;
        }
        p.dirty = true;
        p.live = true;
        Ok(())
    }
}

impl Particles {
    pub fn dispatch(
        &mut self,
        pipelines: &ParticlePipelines,
        encoder: &mut wgpu::CommandEncoder,
        changed: bool,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> bool {
        if !self.dirty && !changed {
            return false;
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("particle motion"),
            timestamp_writes,
        });
        pass.set_pipeline(&pipelines.motion);
        pass.set_bind_group(0, &self.motion_bind, &[]);
        pass.dispatch_workgroups(self.count.div_ceil(64), 1, 1);
        self.dirty = false;
        true
    }

    pub fn draw(&self, pipelines: &ParticlePipelines, pass: &mut wgpu::RenderPass<'_>) -> u32 {
        pass.set_bind_group(0, &self.draw_bind, &[]);
        let mut first = 0;
        for (group, _, bind) in &self.groups {
            pass.set_pipeline(if group.blend == Blend::Alpha {
                &pipelines.alpha
            } else {
                &pipelines.additive
            });
            pass.set_bind_group(1, bind, &[]);
            pass.draw(0..6, first..first + group.count);
            first += group.count;
        }
        self.groups.len() as u32
    }
}
